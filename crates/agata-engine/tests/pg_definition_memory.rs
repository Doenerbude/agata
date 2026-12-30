//! The memory for reading the file of a process definition against what the allocator hands
//! out (NFR-15, #120). In a file of its own, because the allocator counts for the whole
//! program.

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/models.rs"]
mod models;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use agata_engine::services::Caller;
use agata_engine::{Engine, EngineConfig};
use database::with_schema;
use models::{deployment, document, file};
use sqlx::AssertSqlSafe;

struct Counting;

thread_local! {
    /// Bytes in use by this thread, and the most since the last look. A test and
    /// its connections have one thread.
    static USED: Cell<isize> = const { Cell::new(0) };
    static MOST: Cell<isize> = const { Cell::new(0) };
}

/// What a block takes with the bookkeeping of a common 64-bit allocator.
fn block(size: usize) -> isize {
    let size = (size + 8).next_multiple_of(16).max(32);
    isize::try_from(size).expect("a small block")
}

fn count(change: isize) {
    // Nothing is counted while the thread ends.
    let _ = USED.try_with(|used| {
        used.set(used.get() + change);
        let _ = MOST.try_with(|most| most.set(most.get().max(used.get())));
    });
}

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(block(layout.size()));
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count(-block(layout.size()));
        // SAFETY: the pointer comes from `System` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// There is room for the most that reading takes, before it begins. The content cannot be
/// compressed, or only very well.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn reading_a_file_takes_at_most_the_memory_that_is_known_before() {
    with_schema(async |config| {
        let engine = Engine::start(EngineConfig {
            database_url: config.database_url.clone(),
            schema: config.schema.clone(),
            ..EngineConfig::default()
        });
        let engine = engine.await.expect("an engine");
        let services = engine.services();
        let caller = Caller::ANONYMOUS;
        let model = document(&[("P", r#"<bpmn:startEvent id="S"/>"#)]);
        let model = deployment(vec![file("p.bpmn", model)]);
        let deployed = services
            .deploy(caller, model, None, ())
            .await
            .expect("deployed");
        let id = deployed.definitions[0].id;
        let mut wrong = Vec::new();
        for length in [0, 100, 10_000, 1 << 20, 10 << 20, (16 << 20) + 1] {
            for content in [
                "repeat('x', $1)",
                "(SELECT coalesce(substr(string_agg(sha256(n::text::bytea), ''), 1, $1), '')
                  FROM generate_series(0, $1 / 32) n)",
            ] {
                let content = content.replace("$1", &length.to_string());
                let set = format!("UPDATE resource SET content = {content}::bytea");
                sqlx::raw_sql(AssertSqlSafe(set))
                    .execute(engine.pool())
                    .await
                    .expect("changed");
                let before = USED.get();
                MOST.set(before);
                let read = services.definition_file(caller, id, ()).await;
                let (file, ()) = read.expect("a file");
                let content = services.definition_content(&file, ()).await;
                let (content, ()) = content.expect("its content");
                let most = usize::try_from(MOST.get() - before).expect("more than before");
                let known = file.memory();
                println!("{length}: known {known}, most {most}");
                assert_eq!(content.len(), length);
                if most > known {
                    wrong.push(length);
                }
            }
        }
        engine.shutdown().await;
        engine.pool().close().await;
        assert_eq!(wrong, [0; 0]);
    })
    .await;
}
