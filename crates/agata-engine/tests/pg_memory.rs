//! `LockedInstance::loading_memory` and `writing_memory` against what the allocator
//! hands out (ADR-0064 point 6). In a file of its own, because the allocator counts for the
//! whole program.

mod common;
#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;

use agata_engine::core::{Command, Definition, InstanceState, Outcome, Start};
use agata_engine::runtime::{keep_stored, load, lock, store, writing_memory};
use agata_engine::variable::{Variable, VariableValue as V};
use agata_store_pg::{Pool, StoreConfig, connect, migrate};
use common::{INSTANCE, definition, run};
use database::with_schema;
use sqlx::Connection;
use uuid::Uuid;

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

fn text(text: &str, times: usize) -> V {
    V::String(text.repeat(times).into())
}

fn one(value: V) -> Vec<V> {
    vec![value]
}

/// Variables of about a MiB, each time of another shape.
fn shapes() -> Vec<(&'static str, Vec<V>)> {
    const MANY: usize = 10_000;
    const LARGE: usize = 1 << 20;
    let list = |value: V| one(V::List(vec![value; MANY]));
    let object = |value: V| {
        let entry = |i: usize| (format!("{i}"), value.clone());
        one(V::Object((0..MANY).map(entry).collect()))
    };
    let decimal = || V::Decimal("0.1234567890123456789012345678901234".into());
    vec![
        ("text", one(text("x", LARGE))),
        ("control characters", one(text("\u{1}", LARGE))),
        ("quotes", one(text("\"", LARGE))),
        ("texts", vec![text("x", LARGE / 4); 4]),
        (
            "texts with control characters",
            vec![text("\u{1}", LARGE / 4); 4],
        ),
        ("small texts", vec![text("x", 10); MANY]),
        // As long as a text can be without counting more than the least.
        ("short texts", vec![text("x", 48); MANY]),
        ("short texts with quotes", vec![text("\"", 48); MANY]),
        ("small variables", vec![V::Null; MANY]),
        ("numbers", vec![V::Integer(1); MANY]),
        ("decimals", vec![decimal(); MANY]),
        ("list of null", list(V::Null)),
        ("list of numbers", list(V::Integer(i64::MAX))),
        ("list of doubles", list(V::Double(1.5))),
        ("list of long doubles", list(V::Double(1e300))),
        ("list of decimals", list(decimal())),
        ("list of texts", list(text("x", 1))),
        ("list of dates", list(V::Date("2026-12-23".into()))),
        (
            "list of dates and times",
            list(V::DateTime("2026-07-01T10:00:00+02:00".into())),
        ),
        ("list of lists", list(V::List(vec![V::Null]))),
        ("list of empty lists", list(V::List(vec![]))),
        ("object", object(V::Null)),
        ("object of texts", object(text("x", 1))),
        (
            "list of objects",
            list(V::Object(vec![("k".into(), V::Integer(1))])),
        ),
    ]
}

/// The tables with one definition, and a pool with one connection.
async fn with_definition(config: StoreConfig) -> (Pool, Uuid) {
    migrate(&config).await.expect("the tables");
    let config = StoreConfig {
        max_connections: 1,
        ..config
    };
    let pool = connect(&config).await.expect("a pool");
    sqlx::raw_sql(
        "INSERT INTO deployment (id, name) VALUES (gen_random_uuid(), 'd');
         INSERT INTO resource (id, deployment_id, name, content, sha256)
         SELECT gen_random_uuid(), id, 'r', '', '' FROM deployment;
         INSERT INTO process_definition
             (id, key, version, deployment_id, resource_id, compiled, compiled_format)
         SELECT gen_random_uuid(), 'P', 1, deployment_id, id, '', 1 FROM resource;",
    )
    .execute(&pool)
    .await
    .expect("a definition");
    let id: Uuid = sqlx::query_scalar("SELECT id FROM process_definition")
        .fetch_one(&pool)
        .await
        .expect("its ID");
    (pool, id)
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn loading_and_writing_take_at_most_the_memory_that_is_known_before() {
    with_schema(async |config| {
        let (pool, id) = with_definition(config).await;
        let definition = definition(
            r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/><bpmn:sequenceFlow id="f" sourceRef="S" targetRef="A"/>"#,
        );
        let mut wrong = Vec::new();
        for (name, values) in shapes() {
            let unused = USED.get();
            let limits = agata_feel::Limits::default();
            let variables: BTreeMap<String, Variable> = (0..)
                .map(|i| format!("v{i}"))
                .zip(values)
                .map(|(name, value)| (name, Variable::new(value, &limits).expect("valid")))
                .collect();
            let start = Command::Start(Start {
                variables,
                ..Start::default()
            });
            let outcome = run(&definition, InstanceState::new(INSTANCE), start).expect("it starts");
            let size = outcome.state.variables_size();
            let mut transaction = pool.begin().await.expect("a transaction");
            MOST.set(USED.get());
            store(&mut transaction, id, &definition, &outcome)
                .await
                .expect("stored");
            let most = usize::try_from(MOST.get() - unused).expect("more than before");
            let known = writing_memory(&definition, &outcome);
            println!("writing {name}: known {known}, most {most} ({} %)", most * 100 / known);
            if most > known {
                wrong.push(name);
            }
            transaction.commit().await.expect("a commit");
            drop(outcome);

            // The only one, so its buffers are small again.
            let mut connection = pool.acquire().await.expect("a connection");
            let mut transaction = connection.begin().await.expect("a transaction");
            let instance = lock(&mut transaction, INSTANCE)
                .await
                .expect("no error")
                .expect("an instance");
            let known = instance.loading_memory().expect("known");
            let before = USED.get();
            MOST.set(before);
            let state = load(&mut transaction, &instance, &definition)
                .await
                .expect("loaded");
            let most = usize::try_from(MOST.get() - before).expect("more than before");
            let kept = USED.get() - before;
            println!(
                "{name}: counts {size}, known {known}, most {most} ({} %), kept {kept} ({:.2} times)",
                most * 100 / known,
                kept as f64 / size as f64,
            );
            if most > known {
                wrong.push(name);
            }
            drop(state);
            transaction.rollback().await.expect("a rollback");
            sqlx::query("DELETE FROM process_instance")
                .execute(&mut *connection)
                .await
                .expect("deleted");
        }
        pool.close().await;
        assert_eq!(wrong, [""; 0]);
    })
    .await;
}

/// Processes whose history is most of what a command writes: 3,000 elements, and
/// as many warnings as are kept, with a long expression.
fn histories() -> Vec<(&'static str, String)> {
    let chain = |count: usize, element: &dyn Fn(usize) -> String, end: &str| {
        let elements: String = (0..count).map(element).collect();
        let flow = |n: usize| {
            format!(
                r#"<bpmn:sequenceFlow id="f{n}" sourceRef="T{n}" targetRef="T{}"/>"#,
                n + 1
            )
        };
        let flows: String = (1..count).map(flow).collect();
        format!(
            r#"<bpmn:startEvent id="S"/>{elements}{end}{flows}
            <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="T1"/>"#
        )
    };
    let task = |n: usize| format!(r#"<bpmn:task id="T{}"/>"#, n + 1);
    let long = |text: String| text.replace("\"T", &format!("\"{}", "T".repeat(250)));
    let failing = format!("1 / 0 = {}", "1".repeat(30));
    let failing = vec![failing; 40].join(" or ");
    let gateway = |n: usize| {
        format!(
            r#"<bpmn:exclusiveGateway id="T{0}" default="f{0}"/>
            <bpmn:sequenceFlow id="g{0}" sourceRef="T{0}" targetRef="E">
            <bpmn:conditionExpression>={1}</bpmn:conditionExpression></bpmn:sequenceFlow>"#,
            n + 1,
            failing
        )
    };
    let wait = |n: usize| {
        format!(
            r#"<bpmn:userTask id="U"/><bpmn:sequenceFlow id="f{n}" sourceRef="T{n}" targetRef="U"/>"#
        )
    };
    let end = |n: usize| {
        format!(
            r#"<bpmn:endEvent id="E"/><bpmn:sequenceFlow id="f{n}" sourceRef="T{n}" targetRef="E"/>"#
        )
    };
    vec![
        ("elements", chain(3_000, &task, &wait(3_000))),
        ("elements, ended", chain(3_000, &task, &end(3_000))),
        ("long names", long(chain(3_000, &task, &wait(3_000)))),
        ("warnings", chain(300, &gateway, &end(300))),
    ]
}

/// The history of a command counts, and so do final variables. A `Cancel` needs no
/// memory for either.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn writing_the_history_takes_at_most_the_memory_that_is_known_before() {
    with_schema(async |config| {
        let (pool, id) = with_definition(config).await;
        let mut wrong = Vec::new();
        let mut store_one = async |name: &str, definition: &Definition, outcome: Outcome| {
            // The caller of `store` has the steps, too.
            let known = writing_memory(definition, &outcome);
            let mut transaction = pool.begin().await.expect("a transaction");
            let before = USED.get();
            MOST.set(before);
            store(&mut transaction, id, definition, &outcome)
                .await
                .expect("stored");
            let steps = size_of_val(outcome.history.as_slice());
            let most = usize::try_from(MOST.get() - before).expect("more than before") + steps;
            println!("history of {name}: known {known}, most {most}");
            if most > known {
                wrong.push(name.to_owned());
            }
            transaction.commit().await.expect("a commit");
            outcome.state
        };
        for (name, body) in histories() {
            let definition = definition(&body);
            let start = Command::Start(Start::default());
            let started = run(&definition, InstanceState::new(INSTANCE), start);
            let mut outcome = started.expect("it starts");
            keep_stored(&mut outcome);
            assert!(outcome.history.len() > 600, "{name}");
            store_one(name, &definition, outcome).await;
            sqlx::query("DELETE FROM process_instance")
                .execute(&pool)
                .await
                .expect("deleted");
        }
        let through = definition(
            r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/><bpmn:sequenceFlow id="f" sourceRef="S" targetRef="E"/>"#,
        );
        for (name, values) in shapes() {
            let limits = agata_feel::Limits::default();
            let variables = (0..).map(|i| format!("v{i}")).zip(values);
            let variables = variables
                .map(|(name, value)| (name, Variable::new(value, &limits).expect("valid")))
                .collect();
            let start = Command::Start(Start {
                variables,
                ..Start::default()
            });
            let outcome = run(&through, InstanceState::new(INSTANCE), start).expect("it starts");
            store_one(&format!("final {name}"), &through, outcome).await;
        }
        pool.close().await;
        assert_eq!(wrong, [""; 0]);
    })
    .await;
}

/// The buffers of a connection grow with the largest value and would keep that
/// size for as long as the connection lives.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_connection_gives_its_buffers_back_with_itself() {
    with_schema(async |config| {
        let config = StoreConfig {
            max_connections: 1,
            ..config
        };
        let pool = connect(&config).await.expect("a pool");
        let large = "x".repeat(4 << 20);
        // The first time also fills the caches of the connection.
        for _ in 0..2 {
            let before = USED.get();
            for (sent, wanted) in [(large.as_str(), 1), ("x", 4 << 20)] {
                let mut connection = pool.acquire().await.expect("a connection");
                let received: String = sqlx::query_scalar("SELECT repeat(left($1, 1), $2)")
                    .bind(sent)
                    .bind(wanted)
                    .fetch_one(&mut *connection)
                    .await
                    .expect("a text");
                assert_eq!(received.len(), usize::try_from(wanted).expect("a length"));
                drop((received, connection));
                // It is the only one, so this waits until it is back.
                drop(pool.acquire().await.expect("a connection"));
                let kept = USED.get() - before;
                assert!(kept < 256 * 1024, "{kept} bytes are kept");
            }
        }
        pool.close().await;
    })
    .await;
}
