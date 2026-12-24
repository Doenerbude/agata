//! The memory of commands that wait for room (ADR-0064 point 6). In a file
//! of its own, because the allocator counts for the whole program.

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/models.rs"]
mod models;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use agata_engine::core::Start;
use agata_engine::runtime::{
    CommandOptions, Commands, ComputingSlots, Definitions, DeploymentOptions, Deployments,
    MAX_CACHED_MEMORY,
};
use agata_engine::{Clock, SystemClock, expr::ExprOptions};
use agata_store_pg::{connect, migrate};
use database::{plain_connection, with_schema};
use jiff::Timestamp;
use models::{deployment, document, file};
use sqlx::{AssertSqlSafe, Connection};

struct Counting;

static USED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        USED.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the pointer comes from `System` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const PATIENT: Duration = Duration::from_secs(60);

/// The text that each start makes, so that nothing of it comes from the caller.
const TEXT: usize = 400_000;

/// Counts how often the core has run.
#[derive(Default)]
struct Runs(AtomicUsize);

impl Clock for Runs {
    fn now(&self) -> Timestamp {
        self.0.fetch_add(1, Ordering::Relaxed);
        Timestamp::now()
    }
}

/// Twelve starts at once, of which one writes. The others have run, too, but what
/// they have made is dropped until there is room.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn results_without_room_are_not_kept() {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        let slots = ComputingSlots::new(2);
        let clock = Arc::new(SystemClock);
        let runs = Arc::new(Runs::default());
        let definitions = Definitions::new(pool.clone(), ExprOptions::default(), MAX_CACHED_MEMORY)
            .with_slots(slots.clone());
        let options = CommandOptions {
            database_slots: Some(12),
            memory: 4 * 1024 * 1024,
            max_wait: PATIENT * 5,
            max_store: PATIENT * 5,
            ..CommandOptions::default()
        };
        let config_of_node = agata_store_pg::StoreConfig {
            max_connections: 16,
            ..config.clone()
        };
        let pool_of_node = connect(&config_of_node).await.expect("a pool");
        let commands = Commands::new(
            pool_of_node.clone(),
            definitions,
            runs.clone(),
            slots.clone(),
            options,
        )
        .expect("valid options");

        // `y` is made by the core, and only from a number.
        let model = format!(
            r#"<bpmn:startEvent id="S"/>
            <bpmn:userTask id="A"><bpmn:extensionElements><camunda:inputOutput>
                <camunda:inputParameter name="y">=string join(for i in 1..{} return "0123456789")</camunda:inputParameter>
            </camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>
            <bpmn:sequenceFlow id="f" sourceRef="S" targetRef="A"/>"#,
            TEXT / 10
        );
        let options = DeploymentOptions {
            max_wait: PATIENT,
            ..DeploymentOptions::default()
        };
        let deployments = Deployments::new(pool.clone(), clock, options);
        let new = deployment(vec![file("p.bpmn", document(&[("P", &model)]))]);
        let deployed = deployments.deploy(new).await.expect("deployed");
        let id = deployed.definitions[0].id;
        let first = commands.start(id, Start::default()).await.expect("started");
        let once = runs.0.load(Ordering::Relaxed);
        commands.cancel(first.instance).await.expect("canceled");

        let mut holder = plain_connection().await;
        let schema = &config.schema;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "BEGIN; SELECT FROM {schema}.process_definition WHERE id = '{id}' FOR UPDATE"
        )))
        .execute(&mut holder)
        .await
        .expect("locked");
        let before = USED.load(Ordering::Relaxed);
        runs.0.store(0, Ordering::Relaxed);
        let starts: Vec<_> = (0..12)
            .map(|_| {
                let commands = commands.clone();
                tokio::spawn(async move { commands.start(id, Start::default()).await })
            })
            .collect();
        // The writer has its result and buffers, about seven times the text.
        let begin = Instant::now();
        loop {
            let used = USED.load(Ordering::Relaxed).saturating_sub(before);
            let all_have_run = runs.0.load(Ordering::Relaxed) >= 12 * once;
            if all_have_run && used < 10 * TEXT {
                assert!(starts.iter().all(|start| !start.is_finished()));
                break;
            }
            assert!(begin.elapsed() < PATIENT, "{all_have_run}, {used} bytes");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        holder.close().await.expect("free");
        for start in starts {
            start.await.expect("no panic").expect("started");
        }
        pool_of_node.close().await;
        pool.close().await;
    })
    .await;
}
