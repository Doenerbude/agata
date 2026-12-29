//! Reading variables while they change, and damaged ones (ADR-0065, #114). The tests
//! over HTTP are in `agata-server/tests/pg_http.rs`.

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/models.rs"]
mod models;

use std::cell::Cell;
use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex};

use agata_engine::core::Start;
use agata_engine::services::{Caller, NewInstance, ServiceError, VariableQuery, Which};
use agata_engine::variable::{Numbers, Variable, VariableValue};
use agata_engine::{Engine, EngineConfig};
use agata_store_pg::{Pool, connect};
use database::with_schema;
use models::{deployment, document, file};
use serde_json::{Value, json};
use uuid::Uuid;

const TASK: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>"#;

struct Test {
    engine: Engine,
    /// For changing rows behind the back of the engine.
    pool: Pool,
    instance: Uuid,
}

/// An instance that waits, with the variable `v`.
async fn with_instance(test: impl AsyncFnOnce(&Test)) {
    with_schema(async |config| {
        let engine = Engine::start(EngineConfig {
            database_url: config.database_url.clone(),
            schema: config.schema.clone(),
            ..EngineConfig::default()
        });
        let engine = engine.await.expect("an engine");
        let services = engine.services();
        let caller = Caller::ANONYMOUS;
        let model = deployment(vec![file("p.bpmn", document(&[("P", TASK)]))]);
        services
            .deploy(caller, model, None, ())
            .await
            .expect("deployed");
        let value = VariableValue::String("x".into());
        let limits = agata_feel::Limits::default();
        let value = Variable::new(value, &limits).expect("a variable");
        let new = NewInstance {
            definition: Which::Latest("P".into()),
            start: Start {
                variables: [("v".to_owned(), value)].into(),
                ..Start::default()
            },
        };
        let started = services
            .start(caller, new, None, ())
            .await
            .expect("started");
        let pool = connect(&config).await.expect("a pool");
        let instance = started.completed.instance;
        let all = Test {
            engine,
            pool,
            instance,
        };
        test(&all).await;
        all.pool.close().await;
        all.engine.pool().close().await;
    })
    .await;
}

impl Test {
    /// Makes the variable a text of this length.
    async fn set(&self, length: usize) {
        let size = i64::try_from(length).expect("a size");
        sqlx::query("UPDATE variable SET value = $1, size = $2, json_size = $2 + 2")
            .bind(json!("x".repeat(length)))
            .bind(size)
            .execute(&self.pool)
            .await
            .expect("changed");
    }

    /// Reads the variables. `meanwhile` happens each time when there is room.
    async fn read(&self, meanwhile: impl AsyncFn()) -> Result<Value, ServiceError> {
        let query = VariableQuery {
            with_values: true,
            numbers: Numbers::Json,
            after: None,
            limit: 100,
            max_len: 1024 * 1024,
            max_memory: 10 * 1024 * 1024,
        };
        let room = async |_| {
            meanwhile().await;
            Some(())
        };
        let services = self.engine.services();
        let read = services.variables(Caller::ANONYMOUS, self.instance, query, room);
        let (page, ()) = read.await?;
        Ok(serde_json::from_slice(&page.json).expect("JSON"))
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_variable_that_grows_while_it_is_read_is_not_damaged() {
    with_instance(async |test| {
        // More room is needed once, and then it fits.
        let asked = Cell::new(0);
        let grow_once = async || {
            asked.set(asked.get() + 1);
            test.set(1_000).await;
        };
        let read = test.read(grow_once).await.expect("read");
        assert_eq!(read["v"]["value"], "x".repeat(1_000));
        assert_eq!(asked.get(), 2);

        // A smaller one fits at once.
        let read = test.read(async || test.set(10).await).await.expect("read");
        assert_eq!(read["v"]["value"], "x".repeat(10));

        let length = Cell::new(1_000);
        let grow_always = async || {
            length.set(length.get() * 2);
            test.set(length.get()).await;
        };
        let read = test.read(grow_always).await;
        assert!(matches!(read, Err(ServiceError::Busy)), "{read:?}");
    })
    .await;
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the log").extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_damaged_variable_is_in_the_log_once() {
    // See `Log::new` in `pg_commands.rs`.
    static SECOND: LazyLock<tracing::Dispatch> =
        LazyLock::new(|| tracing::Dispatch::new(tracing_subscriber::registry()));
    LazyLock::force(&SECOND);
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt().with_ansi(false);
    let subscriber = subscriber.with_writer(move || writer.clone()).finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    with_instance(async |test| {
        sqlx::query("UPDATE variable SET type = 'number'")
            .execute(&test.pool)
            .await
            .expect("changed");
        for _ in 0..3 {
            let read = test.read(async || ()).await.expect("read");
            assert_eq!(read["v"]["omitted"], "unreadable");
        }
        let text = String::from_utf8(log.0.lock().expect("the log").clone()).expect("text");
        let found = text.matches("a stored variable cannot be read").count();
        assert_eq!(found, 1, "{text}");
    })
    .await;
}
