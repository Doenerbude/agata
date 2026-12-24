//! The memory of commands that wait for room to write (ADR-0064 point 6). In a file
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
    CommandOptions, Commands, ComputingSlots, Definitions, DeployError, DeploymentOptions,
    Deployments, MAX_CACHED_MEMORY,
};
use agata_engine::{SystemClock, expr::ExprOptions};
use agata_store_pg::{connect, migrate};
use database::{plain_connection, with_schema};
use models::{body, deployment, document, file};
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

/// Twelve starts at once, of which one writes, and one more for each computing slot
/// keeps its result.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_as_many_results_as_computing_slots_wait_to_be_written() {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        let slots = ComputingSlots::new(2);
        let clock = Arc::new(SystemClock);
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
            clock.clone(),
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
        let deployments = |max_wait| {
            let options = DeploymentOptions {
                max_wait,
                ..DeploymentOptions::default()
            };
            Deployments::new(pool.clone(), clock.clone(), options).with_slots(slots.clone())
        };
        let new = deployment(vec![file("p.bpmn", document(&[("P", &model)]))]);
        let deployed = deployments(PATIENT).deploy(new).await.expect("deployed");
        let id = deployed.definitions[0].id;
        let first = commands.start(id, Start::default()).await.expect("started");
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
        let starts: Vec<_> = (0..12)
            .map(|_| {
                let commands = commands.clone();
                tokio::spawn(async move { commands.start(id, Start::default()).await })
            })
            .collect();
        // Nobody finds a computing slot any more, and the first one writes.
        let begin = Instant::now();
        loop {
            assert!(begin.elapsed() < PATIENT, "the slots are free again");
            let other = document(&[("Q", &body("Q", "${user}"))]);
            let other = deployment(vec![file("q.bpmn", other)]);
            match deployments(Duration::from_secs(3)).deploy(other).await {
                Err(DeployError::Busy) => break,
                other => drop(other.expect("deployed")),
            }
        }
        let used = USED.load(Ordering::Relaxed).saturating_sub(before);
        println!("{used} bytes for twelve starts");
        // The writer has its result and buffers, the two others only their result.
        assert!(used > 3 * TEXT, "{used}");
        assert!(used < 11 * TEXT, "{used}");
        holder.close().await.expect("free");
        for start in starts {
            start.await.expect("no panic").expect("started");
        }
        pool_of_node.close().await;
        pool.close().await;
    })
    .await;
}
