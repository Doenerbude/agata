//! Running commands against the database: slots, memory, waiting and lost
//! connections (ENG-1, NFR-3, ADR-0064).

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/models.rs"]
mod models;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::str::FromStr;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use agata_engine::core::{CommandLimits, Start};
use agata_engine::expr::ExprOptions;
use agata_engine::runtime::{
    CommandError, CommandOptions, Commands, Completed, ComputingSlots, Definitions, DeployError,
    DeploymentOptions, Deployments, LoadError, MAX_CACHED_MEMORY, RuntimeError,
};
use agata_engine::variable::{Variable, VariableValue};
use agata_engine::{Clock, Engine, EngineConfig, SystemClock};
use agata_store_pg::{Pool, StoreConfig, StoreError, connect, migrate};
use database::{database_url, plain_connection, with_schema};
use jiff::Timestamp;
use models::{deployment, document, file};
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// For what has to happen at some time, also on a busy machine. Only a mistake
/// takes this long.
const PATIENT: Duration = Duration::from_secs(60);

/// Who has locked every external task.
const WORKER: &str = "w";

type Variables = BTreeMap<String, Variable>;
type Result<T> = std::result::Result<T, CommandError>;

/// Two user tasks at once, a join, and a third task. `B` computes with `x`.
const PARALLEL: &str = r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="G"/>
    <bpmn:userTask id="A"/>
    <bpmn:userTask id="B"><bpmn:extensionElements><camunda:inputOutput>
        <camunda:outputParameter name="y">${x + 1}</camunda:outputParameter>
    </camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>
    <bpmn:parallelGateway id="J"/><bpmn:userTask id="C"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="G"/>
    <bpmn:sequenceFlow id="f2" sourceRef="G" targetRef="A"/>
    <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="B"/>
    <bpmn:sequenceFlow id="f4" sourceRef="A" targetRef="J"/>
    <bpmn:sequenceFlow id="f5" sourceRef="B" targetRef="J"/>
    <bpmn:sequenceFlow id="f6" sourceRef="J" targetRef="C"/>
    <bpmn:sequenceFlow id="f7" sourceRef="C" targetRef="E"/>"#;

/// An external task, and then a user task.
const TWO_KINDS: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:serviceTask id="X" camunda:type="external" camunda:topic="t"/>
    <bpmn:userTask id="U"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="X"/>
    <bpmn:sequenceFlow id="f2" sourceRef="X" targetRef="U"/>"#;

/// Its external task makes a text of 90,000 bytes, which nobody knows before.
const GROWS: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:serviceTask id="X" camunda:type="external" camunda:topic="t"><bpmn:extensionElements>
        <camunda:inputOutput><camunda:outputParameter name="y">=string join(for i in 1..9000 return "0123456789")</camunda:outputParameter></camunda:inputOutput>
    </bpmn:extensionElements></bpmn:serviceTask>
    <bpmn:userTask id="U"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="X"/>
    <bpmn:sequenceFlow id="f2" sourceRef="X" targetRef="U"/>"#;

/// A clock that can hold a command while it computes, or make it panic.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    closed: bool,
    panics: bool,
    inside: usize,
}

impl Gate {
    fn set(&self, closed: bool) {
        self.state.lock().expect("the gate").closed = closed;
        self.changed.notify_all();
    }

    /// Waits until this many commands are held.
    async fn until_inside(&self, count: usize) {
        until("commands compute", async || {
            self.state.lock().expect("the gate").inside == count
        })
        .await;
    }
}

impl Clock for Gate {
    fn now(&self) -> Timestamp {
        let mut state = self.state.lock().expect("the gate");
        if state.panics {
            drop(state);
            panic!("on purpose");
        }
        state.inside += 1;
        let mut state = self
            .changed
            .wait_while(state, |s| s.closed)
            .expect("the gate");
        state.inside -= 1;
        Timestamp::now()
    }
}

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let start = Instant::now();
    while !done().await {
        assert!(start.elapsed() < PATIENT, "never: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A test with its tables.
struct Test {
    config: StoreConfig,
    /// For looking at the tables. No command uses it.
    pool: Pool,
}

/// One node with a pool of its own.
struct TestNode {
    pool: Pool,
    /// The budget for loaded variables.
    memory: usize,
    commands: Commands,
    gate: Arc<Gate>,
    slots: ComputingSlots,
    /// How many commands can compute at once, at most 2.
    at_once: u32,
}

fn patient() -> CommandOptions {
    CommandOptions {
        max_wait: PATIENT,
        ..CommandOptions::default()
    }
}

fn patient_deployment() -> DeploymentOptions {
    DeploymentOptions {
        max_wait: PATIENT,
        ..DeploymentOptions::default()
    }
}

/// For commands that have to give up. Others on the same node must be done within
/// this time, so it is long enough for a busy machine.
fn impatient() -> CommandOptions {
    CommandOptions {
        max_wait: Duration::from_secs(5),
        ..CommandOptions::default()
    }
}

async fn with_test(test: impl AsyncFnOnce(Test)) {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let pool = connect(&config).await.expect("a pool");
        // As if this worker had fetched each task at once.
        sqlx::raw_sql(AssertSqlSafe(format!(
            "ALTER TABLE external_task ALTER COLUMN worker_id SET DEFAULT '{WORKER}'"
        )))
        .execute(&pool)
        .await
        .expect("a worker");
        let own = pool.clone();
        test(Test { config, pool }).await;
        own.close().await;
    })
    .await;
}

impl Test {
    /// A node with 4 connections and 2 computing slots.
    async fn node(&self, options: CommandOptions) -> TestNode {
        self.node_with(self.config.clone(), ExprOptions::default(), options)
            .await
    }

    /// As small as it can be, with one computing slot.
    async fn smallest_node(&self, connections: u32, slots: u32) -> TestNode {
        let config = StoreConfig {
            max_connections: connections,
            ..self.config.clone()
        };
        let options = CommandOptions {
            database_slots: Some(slots),
            memory: 256 * 1024,
            ..patient()
        };
        let slots = ComputingSlots::new(1);
        let node = self.node_on(config, ExprOptions::default(), options, slots);
        let mut node = node.await;
        node.at_once = 1;
        node
    }

    async fn node_with(
        &self,
        config: StoreConfig,
        expressions: ExprOptions,
        options: CommandOptions,
    ) -> TestNode {
        self.node_on(config, expressions, options, ComputingSlots::new(2))
            .await
    }

    async fn node_on(
        &self,
        config: StoreConfig,
        expressions: ExprOptions,
        options: CommandOptions,
        slots: ComputingSlots,
    ) -> TestNode {
        let pool = connect(&config).await.expect("a pool");
        let gate = Arc::new(Gate::default());
        let memory = options.memory;
        let definitions = Definitions::new(pool.clone(), expressions, MAX_CACHED_MEMORY)
            .with_slots(slots.clone());
        let commands = Commands::new(
            pool.clone(),
            definitions,
            gate.clone(),
            slots.clone(),
            options,
        )
        .expect("valid options");
        TestNode {
            pool,
            memory,
            commands,
            gate,
            slots,
            at_once: config.max_connections.min(2),
        }
    }

    async fn deploy(&self, body: &str) -> Uuid {
        let clock = Arc::new(SystemClock);
        let deployments = Deployments::new(self.pool.clone(), clock, patient_deployment());
        let new = deployment(vec![file("f.bpmn", document(&[("P", body)]))]);
        deployments.deploy(new).await.expect("deployed").definitions[0].id
    }

    /// The tasks of an instance by the ID of their element.
    async fn tasks(&self, instance: Uuid) -> BTreeMap<String, Uuid> {
        let rows: Vec<(String, Uuid)> = sqlx::query_as(
            "SELECT element_id, id FROM user_task WHERE process_instance_id = $1
             UNION ALL SELECT element_id, id FROM external_task WHERE process_instance_id = $1",
        )
        .bind(instance)
        .fetch_all(&self.pool)
        .await
        .expect("the tasks");
        rows.into_iter().collect()
    }

    async fn variable(&self, instance: Uuid, name: &str) -> Option<String> {
        sqlx::query_scalar(
            "SELECT value::text FROM variable WHERE process_instance_id = $1 AND name = $2",
        )
        .bind(instance)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .expect("a value")
    }

    /// The history of an instance: its state, its elements and its variables.
    async fn history(&self, instance: Uuid) -> String {
        sqlx::query_scalar(
            "SELECT concat_ws(' ',
                 (SELECT state || CASE WHEN ended_at IS NOT NULL THEN ':' ELSE '' END
                  FROM hist_process_instance WHERE id = $1),
                 (SELECT string_agg(element_id || '=' || state, ' ' ORDER BY element_id, id)
                  FROM hist_element_instance WHERE process_instance_id = $1),
                 (SELECT string_agg(name || '=' || left(value::text, 9), ' ' ORDER BY name)
                  FROM hist_variable WHERE process_instance_id = $1))",
        )
        .bind(instance)
        .fetch_one(&self.pool)
        .await
        .expect("the history")
    }

    /// How many rows the history has.
    async fn history_rows(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM hist_process_instance)
                 + (SELECT count(*) FROM hist_element_instance)
                 + (SELECT count(*) FROM hist_variable) + (SELECT count(*) FROM hist_warning)",
        )
        .fetch_one(&self.pool)
        .await
        .expect("a count")
    }

    async fn instances(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM process_instance")
            .fetch_one(&self.pool)
            .await
            .expect("a number")
    }

    /// A transaction that has locked the instance.
    async fn hold(&self, instance: Uuid) -> PgConnection {
        let mut holder = plain_connection().await;
        let schema = &self.config.schema;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "BEGIN; SELECT FROM {schema}.process_instance WHERE id = '{instance}' FOR UPDATE"
        )))
        .execute(&mut holder)
        .await
        .expect("locked");
        holder
    }

    /// Whether the instance is there and no transaction has locked it.
    async fn is_free(&self, instance: Uuid) -> bool {
        let row: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM process_instance WHERE id = $1 FOR UPDATE SKIP LOCKED",
        )
        .bind(instance)
        .fetch_optional(&self.pool)
        .await
        .expect("a look");
        row.is_some()
    }

    /// How many commands wait for a lock while they write.
    async fn writers(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(DISTINCT pid) FROM pg_locks JOIN pg_stat_activity USING (pid)
             WHERE relation = 'process_instance'::regclass AND mode = 'RowExclusiveLock'
                 AND wait_event_type = 'Lock'",
        )
        .fetch_one(&self.pool)
        .await
        .expect("a number")
    }

    /// While the transaction is open, no instance of the definition can be inserted.
    async fn hold_definition(&self, definition: Uuid) -> PgConnection {
        let mut holder = plain_connection().await;
        let schema = &self.config.schema;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "BEGIN; SELECT FROM {schema}.process_definition WHERE id = '{definition}' FOR UPDATE"
        )))
        .execute(&mut holder)
        .await
        .expect("locked");
        holder
    }

    async fn until_free(&self, instance: Uuid) {
        until("the instance is free", async || {
            self.is_free(instance).await
        })
        .await;
    }
}

/// A test that fails must not wait forever for what it has held.
impl Drop for TestNode {
    fn drop(&mut self) {
        if let Ok(mut state) = self.gate.state.lock() {
            state.closed = false;
        }
        self.gate.changed.notify_all();
    }
}

impl TestNode {
    async fn start(&self, definition: Uuid, variables: Variables) -> Result<Completed> {
        let start = Start {
            variables,
            ..Start::default()
        };
        self.commands.start(definition, start).await
    }

    async fn started(&self, definition: Uuid, variables: Variables) -> Uuid {
        let started = self.start(definition, variables).await.expect("started");
        assert!(!started.ended);
        started.instance
    }

    fn complete(&self, task: Uuid, variables: Variables) -> JoinHandle<Result<Completed>> {
        let commands = self.commands.clone();
        tokio::spawn(async move { commands.complete_user_task(task, variables).await })
    }

    fn complete_external(&self, task: Uuid, variables: Variables) -> JoinHandle<Result<Completed>> {
        let commands = self.commands.clone();
        tokio::spawn(async move {
            commands
                .complete_external_task(task, WORKER.into(), variables, none())
                .await
        })
    }

    fn cancel(&self, instance: Uuid) -> JoinHandle<Result<Completed>> {
        let commands = self.commands.clone();
        tokio::spawn(async move { commands.cancel(instance).await })
    }

    fn start_with(&self, definition: Uuid, variables: Variables) -> JoinHandle<Result<Completed>> {
        let commands = self.commands.clone();
        let start = Start {
            variables,
            ..Start::default()
        };
        tokio::spawn(async move { commands.start(definition, start).await })
    }

    /// Whether a deployment finds no computing slot for a while.
    async fn is_computing(&self) -> bool {
        let options = DeploymentOptions {
            max_wait: impatient().max_wait,
            ..DeploymentOptions::default()
        };
        let clock = Arc::new(SystemClock);
        let deployments = Deployments::new(self.pool.clone(), clock, options);
        let new = deployment(vec![file("q.bpmn", document(&[("Q", TWO_KINDS)]))]);
        match deployments.with_slots(self.slots.clone()).deploy(new).await {
            Ok(_) => false,
            Err(DeployError::Busy) => true,
            Err(error) => panic!("{error}"),
        }
    }

    /// Nothing is lost: all slots, the whole budget and all connections are there.
    async fn check_free(&self, definition: Uuid) {
        self.gate.state.lock().expect("the gate").panics = false;
        self.gate.set(true);
        let count = self.at_once;
        let both: Vec<_> = (0..count)
            .map(|_| {
                let commands = self.commands.clone();
                tokio::spawn(async move { commands.start(definition, Start::default()).await })
            })
            .collect();
        self.gate.until_inside(both.len()).await;
        self.gate.set(false);
        for start in both {
            start.await.expect("no panic").expect("started");
        }
        // Loading takes ten times the text, so this needs almost everything.
        let large = text("x", self.memory / 11);
        let instance = self.started(definition, large.clone()).await;
        let mut connection = self.pool.acquire().await.expect("a connection");
        let task = "SELECT id FROM external_task WHERE process_instance_id = $1";
        let task = sqlx::query_scalar(task).bind(instance);
        let task: Uuid = task.fetch_one(&mut *connection).await.expect("a task");
        drop(connection);
        let done = self
            .commands
            .complete_external_task(task, WORKER.into(), large, none());
        done.await.expect("completed");
        self.commands.cancel(instance).await.expect("canceled");
        let mut all = Vec::new();
        for _ in 0..self.pool.options().get_max_connections() {
            all.push(self.pool.acquire().await.expect("a connection"));
        }
    }
}

fn number(name: &str, value: i64) -> Variables {
    one(name, VariableValue::Integer(value))
}

fn text(name: &str, length: usize) -> Variables {
    one(name, VariableValue::String("x".repeat(length).into()))
}

fn one(name: &str, value: VariableValue) -> Variables {
    let limits = agata_feel::Limits::default();
    let variable = Variable::new(value, &limits).expect("valid");
    [(name.to_owned(), variable)].into()
}

fn none() -> Variables {
    Variables::new()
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

impl Log {
    /// Everything that this thread logs from now on. A test has only one thread
    /// besides those that compute.
    fn new() -> (Self, tracing::subscriber::DefaultGuard) {
        // With only one subscriber, a message that another thread logs first, without
        // a subscriber, would be off for good, also on this one.
        static SECOND: LazyLock<tracing::Dispatch> =
            LazyLock::new(|| tracing::Dispatch::new(tracing_subscriber::registry()));
        LazyLock::force(&SECOND);
        let log = Self::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        (log, guard)
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("the log").clone()).expect("text")
    }

    async fn until(&self, text: &str) {
        until(text, async || self.text().contains(text)).await;
    }
}

const LOCKED: &str = "the process instance is locked";
const NO_ROOM: &str = "no room for the variables";
const FAILED: &str = "a command has failed";

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_starts_goes_on_and_ends() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, number("x", 1)).await;
        let external = test.tasks(instance).await["X"];

        let wrong = node.commands.complete_user_task(external, none()).await;
        assert!(matches!(wrong, Err(CommandError::NoSuchTask(id)) if id == external));
        let done = node
            .commands
            .complete_external_task(external, WORKER.into(), number("x", 2), none())
            .await
            .expect("completed");
        assert_eq!(
            (done.instance, done.ended, done.stuck),
            (instance, false, false)
        );
        assert_eq!(test.variable(instance, "x").await.as_deref(), Some("2"));

        let user = test.tasks(instance).await["U"];
        let done = node.commands.complete_user_task(user, none()).await;
        assert!(done.expect("completed").ended);
        assert_eq!(test.instances().await, 0);

        let canceled = node.started(definition, none()).await;
        assert!(
            node.commands
                .cancel(canceled)
                .await
                .expect("canceled")
                .ended
        );
        assert_eq!(test.instances().await, 0);

        for gone in [instance, canceled, Uuid::from_u128(1)] {
            let again = node.commands.cancel(gone).await;
            assert!(matches!(again, Err(CommandError::NoSuchInstance(id)) if id == gone));
        }
        for gone in [external, user] {
            let again = node
                .commands
                .complete_external_task(gone, WORKER.into(), none(), none())
                .await;
            assert!(matches!(again, Err(CommandError::NoSuchTask(id)) if id == gone));
        }
        let unknown = node.start(Uuid::from_u128(1), none()).await;
        assert!(matches!(
            unknown,
            Err(CommandError::Definition(LoadError::NotFound(_)))
        ));
    })
    .await;
}

/// Also after the lock has expired, until another worker has the task (ADR-0067).
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_the_worker_with_the_lock_completes_a_task() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        let complete = |worker: &str| {
            let done =
                node.commands
                    .complete_external_task(task, worker.into(), number("x", 1), none());
            tokio::time::timeout(PATIENT, done)
        };
        for lock in [
            "worker_id = NULL, lock_expires_at = NULL",
            "worker_id = 'other', lock_expires_at = now() + interval '1 hour'",
            "worker_id = 'other', lock_expires_at = now() - interval '1 hour'",
        ] {
            let lock = AssertSqlSafe(format!("UPDATE external_task SET {lock}"));
            sqlx::raw_sql(lock).execute(&test.pool).await.expect("SQL");
            let refused = complete(WORKER).await.expect("an answer");
            assert!(matches!(refused, Err(CommandError::NotLocked(id)) if id == task));
        }
        assert_eq!(test.variable(instance, "x").await, None);
        assert!(test.is_free(instance).await);

        // Somebody fetches the task right now. This waits without holding the instance.
        let mut fetching = plain_connection().await;
        let schema = &test.config.schema;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "BEGIN; SELECT FROM {schema}.external_task FOR UPDATE"
        )))
        .execute(&mut fetching)
        .await
        .expect("locked");
        let commands = node.commands.clone();
        let waiting = tokio::spawn(async move {
            let done = commands.complete_external_task(task, "other".into(), none(), none());
            done.await
        });
        // Each attempt waits for a slot. So the first ones have ended, although the task
        // is still locked.
        let mut attempts = BTreeSet::from([node.commands.waited().database_slots]);
        until("three attempts", async || {
            attempts.insert(node.commands.waited().database_slots);
            attempts.len() > 3
        })
        .await;
        test.until_free(instance).await;
        assert!(!waiting.is_finished());
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut fetching)
            .await
            .expect("free");
        assert!(
            waiting.await.expect("no panic").is_ok(),
            "the lock has expired"
        );
    })
    .await;
}

/// It has only a history, and an error of the model changes nothing.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_without_a_wait_state_and_an_error_leave_no_rows() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let short = test
            .deploy(r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/><bpmn:sequenceFlow id="f" sourceRef="S" targetRef="E"/>"#)
            .await;
        let start = Start {
            variables: number("x", 1),
            business_key: Some("order".into()),
            start_user: Some("ann".into()),
        };
        let done = node.commands.start(short, start).await.expect("started");
        assert!(done.ended);
        assert_eq!(test.instances().await, 0);
        let history = test.history(done.instance).await;
        assert_eq!(history, "completed: E=completed S=completed x=1");
        let row: (Uuid, String, i32, String, String, String, bool) = sqlx::query_as(
            "SELECT definition_id, definition_key, definition_version, business_key, start_user,
                 end_element_id, started_at = ended_at AND removal_time IS NULL
             FROM hist_process_instance WHERE id = $1",
        )
        .bind(done.instance)
        .fetch_one(&test.pool)
        .await
        .expect("the instance");
        let key: String = sqlx::query_scalar("SELECT key FROM process_definition WHERE id = $1")
            .bind(short)
            .fetch_one(&test.pool)
            .await
            .expect("the definition");
        let [business_key, user, element] = ["order", "ann", "E"].map(String::from);
        assert_eq!(row, (short, key, 1, business_key, user, element, true));

        let definition = test.deploy(PARALLEL).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["B"];
        let failed = node.commands.complete_user_task(task, none()).await;
        let Err(CommandError::Execution(error)) = failed else {
            panic!("{failed:?}");
        };
        assert_eq!(error.element.as_deref(), Some("B"));
        assert_eq!(test.tasks(instance).await["B"], task);
        let history = test.history(instance).await;
        assert_eq!(history, "active A=active B=active G=completed S=completed");
        node.commands
            .complete_user_task(task, number("x", 1))
            .await
            .expect("completed");
    })
    .await;
}

/// Two user tasks behind a gateway without a condition. `T` ends all.
const TERMINATES: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/>
    <bpmn:userTask id="B"/>
    <bpmn:endEvent id="T"><bpmn:terminateEventDefinition/></bpmn:endEvent>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
    <bpmn:sequenceFlow id="f2" sourceRef="S" targetRef="B"/>
    <bpmn:sequenceFlow id="f3" sourceRef="A" targetRef="T"/>"#;

/// Only `Cancel` makes it `terminated`. The variables of a task are not among the
/// final ones, and those that nobody has changed are.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_history_says_how_an_instance_has_ended() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TERMINATES).await;
        let variables = || {
            let mut variables = number("x", 1);
            variables.extend(number("y", 1));
            variables
        };
        let instance = node.started(definition, variables()).await;
        let task = test.tasks(instance).await["A"];
        let mut new = number("y", 2);
        new.extend(number("z", 3));
        let done = node.commands.complete_user_task(task, new).await;
        assert!(done.expect("completed").ended);
        assert_eq!(
            test.history(instance).await,
            "completed: A=completed B=canceled S=completed T=completed x=1 y=2 z=3"
        );

        let instance = node.started(definition, variables()).await;
        node.commands.cancel(instance).await.expect("canceled");
        assert_eq!(
            test.history(instance).await,
            "terminated: A=canceled B=canceled S=completed x=1 y=1"
        );

        let local = test
            .deploy(
                r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"><bpmn:extensionElements>
                <camunda:inputOutput><camunda:inputParameter name="own">1</camunda:inputParameter>
                </camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>
                <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>"#,
            )
            .await;
        for cancel in [true, false] {
            let instance = node.started(local, number("x", 1)).await;
            assert_eq!(
                test.variable(instance, "own").await.as_deref(),
                Some("\"1\"")
            );
            let expected = if cancel {
                node.commands.cancel(instance).await.expect("canceled");
                "terminated: A=canceled S=completed x=1"
            } else {
                let task = test.tasks(instance).await["A"];
                let done = node.commands.complete_user_task(task, none()).await;
                assert!(done.expect("completed").ended);
                "completed: A=completed S=completed x=1"
            };
            assert_eq!(test.history(instance).await, expected);
        }
    })
    .await;
}

/// Of an input, a field, fields without a value, an output and a condition. They
/// stay when the task and the instance have ended.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_history_keeps_warnings_and_fields_that_were_not_set() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test
            .deploy(
                r#"<bpmn:startEvent id="S"/>
                <bpmn:userTask id="A" camunda:assignee="${x}" camunda:candidateUsers="=[if nobody = null then &quot;ann&quot; else &quot;bob&quot;]" camunda:candidateGroups="${groups},${groups}">
                <bpmn:extensionElements><camunda:inputOutput>
                    <camunda:inputParameter name="in">=1 / 0</camunda:inputParameter>
                    <camunda:outputParameter name="out">=missing</camunda:outputParameter>
                </camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>
                <bpmn:exclusiveGateway id="G" default="f4"/>
                <bpmn:endEvent id="E"/><bpmn:endEvent id="F"/>
                <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
                <bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="G"/>
                <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="E">
                    <bpmn:conditionExpression>=1 / 0 = 1</bpmn:conditionExpression></bpmn:sequenceFlow>
                <bpmn:sequenceFlow id="f4" sourceRef="G" targetRef="F"/>"#,
            )
            .await;
        let mut variables = one("x", VariableValue::Null);
        variables.extend(one("groups", VariableValue::List(Vec::new())));
        let instance = node.started(definition, variables).await;
        let warnings = async || -> Vec<(String, String, String, Option<String>, bool)> {
            sqlx::query_as(
                "SELECT w.element_id, source, name, expression, message IS NOT NULL
                 FROM hist_warning w JOIN hist_element_instance e
                     ON e.id = w.element_instance_id AND e.element_id = w.element_id
                 WHERE w.process_instance_id = $1 ORDER BY w.id",
            )
            .bind(instance)
            .fetch_all(&test.pool)
            .await
            .expect("the warnings")
        };
        let row = |element: &str, source: &str, name: &str, expression: &str, message| {
            let expression = Some(expression.to_owned()).filter(|text| !text.is_empty());
            (element.to_owned(), source.to_owned(), name.to_owned(), expression, message)
        };
        let mut expected = vec![
            row("A", "input", "in", "1 / 0", true),
            row("A", "field_not_set", "assignee", "${x}", false),
            row(
                "A",
                "field",
                "candidate_users",
                r#"[if nobody = null then "ann" else "bob"]"#,
                true,
            ),
            // It has two expressions, so none of them is named.
            row("A", "field_not_set", "candidate_groups", "", false),
        ];
        assert_eq!(warnings().await, expected);
        let task = test.tasks(instance).await["A"];
        let done = node.commands.complete_user_task(task, none()).await;
        assert!(done.expect("completed").ended);
        expected.push(row("A", "output", "out", "missing", true));
        expected.push(row("G", "condition", "f3", "1 / 0 = 1", true));
        assert_eq!(warnings().await, expected);
        assert_eq!(
            test.history(instance).await,
            "completed: A=completed F=completed G=completed S=completed groups=[] out=null x=null"
        );
    })
    .await;
}

/// An element that the same command starts and cancels has no row that tells how it
/// ended.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_element_that_starts_and_is_canceled_in_one_command_is_not_active() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let terminate = r#"<bpmn:endEvent id="T"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#;
        let at_once = test
            .deploy(&format!(
                r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/>{terminate}
                <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
                <bpmn:sequenceFlow id="f2" sourceRef="S" targetRef="T"/>"#
            ))
            .await;
        let done = node.start(at_once, none()).await.expect("started");
        assert!(done.ended);
        assert_eq!(
            test.history(done.instance).await,
            "completed: A=canceled S=completed T=completed"
        );

        let later = test
            .deploy(&format!(
                r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/><bpmn:userTask id="B"/>
                <bpmn:userTask id="C"/>{terminate}
                <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
                <bpmn:sequenceFlow id="f2" sourceRef="S" targetRef="C"/>
                <bpmn:sequenceFlow id="f3" sourceRef="A" targetRef="B"/>
                <bpmn:sequenceFlow id="f4" sourceRef="A" targetRef="T"/>"#
            ))
            .await;
        let instance = node.started(later, none()).await;
        let task = test.tasks(instance).await["A"];
        let done = node.commands.complete_user_task(task, none()).await;
        assert!(done.expect("completed").ended);
        assert_eq!(
            test.history(instance).await,
            "completed: A=completed B=canceled C=canceled S=completed T=completed"
        );
    })
    .await;
}

/// Exclusive gateways one after another, each with a condition that has ten
/// warnings.
fn warning_gateways(count: usize) -> String {
    let condition = ["1 / 0 = 1"; 10].join(" or ");
    let gateways: String = (1..=count)
        .map(|n| {
            let next = if n == count { "E".to_owned() } else { format!("G{}", n + 1) };
            format!(
                r#"<bpmn:exclusiveGateway id="G{n}" default="f{n}"/>
                <bpmn:sequenceFlow id="f{n}" sourceRef="G{n}" targetRef="{next}"/>
                <bpmn:sequenceFlow id="g{n}" sourceRef="G{n}" targetRef="E">
                <bpmn:conditionExpression>={condition}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
            )
        })
        .collect();
    format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{gateways}
        <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="G1"/>"#
    )
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_command_stores_a_limited_number_of_warnings() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        // Exactly the limit, and one gateway more.
        for (gateways, more) in [(100, 0), (101, 1), (150, 1)] {
            let definition = test.deploy(&warning_gateways(gateways)).await;
            let done = node.start(definition, none()).await.expect("started");
            assert!(done.ended);
            let rows: Vec<(String, String, String, Option<String>, String)> = sqlx::query_as(
                "SELECT element_id, source, name, expression, message
                 FROM hist_warning WHERE process_instance_id = $1 ORDER BY id",
            )
            .bind(done.instance)
            .fetch_all(&test.pool)
            .await
            .expect("the warnings");
            assert_eq!(rows.len(), 1_000 + more, "{gateways} gateways");
            assert!(rows[..1_000].iter().all(|row| row.1 == "condition"));
            // The first one that was dropped says so.
            if let Some(row) = rows.get(1_000) {
                let [element, source, name, message] =
                    ["G101", "more", "g101", "there are more warnings"].map(String::from);
                assert_eq!(*row, (element, source, name, None, message));
            }
        }
    })
    .await;
}

/// Its commands have warnings when it starts, when `A` ends and when `B` ends it.
const WARNS: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:userTask id="A"><bpmn:extensionElements><camunda:inputOutput>
        <camunda:inputParameter name="in">=1 / 0</camunda:inputParameter>
        <camunda:outputParameter name="out">=1 / 0</camunda:outputParameter>
    </camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>
    <bpmn:userTask id="B"><bpmn:extensionElements><camunda:inputOutput>
        <camunda:outputParameter name="last">=1 / 0</camunda:outputParameter>
    </camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
    <bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="B"/>"#;

/// They are written by a statement of their own, after everything else.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_command_whose_warnings_cannot_be_written_changes_nothing() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(WARNS).await;
        let run = async |sql: &'static str| {
            sqlx::raw_sql(sql).execute(&test.pool).await.expect("done");
        };
        run(
            "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN RAISE EXCEPTION 'refused'; END $$;",
        )
        .await;
        let refuse = "CREATE TRIGGER refuse BEFORE INSERT ON hist_warning
             FOR EACH STATEMENT EXECUTE FUNCTION refuse()";
        let allow = "DROP TRIGGER refuse ON hist_warning";
        let failed = |result: Result<Completed>| {
            assert!(
                matches!(result, Err(CommandError::Runtime(_))),
                "{result:?}"
            );
        };

        run(refuse).await;
        failed(node.start(definition, number("x", 1)).await);
        assert_eq!((test.instances().await, test.history_rows().await), (0, 0));
        run(allow).await;
        let instance = node.started(definition, number("x", 1)).await;

        for element in ["A", "B"] {
            let state = async || {
                (
                    test.tasks(instance).await,
                    test.history(instance).await,
                    test.history_rows().await,
                    test.variable(instance, "x").await,
                )
            };
            let before = state().await;
            let task = before.0[element];
            run(refuse).await;
            failed(node.commands.complete_user_task(task, number("x", 2)).await);
            assert_eq!(state().await, before, "{element}");
            run(allow).await;
            let done = node.commands.complete_user_task(task, number("x", 2)).await;
            assert_eq!(done.expect("completed").ended, element == "B");
        }
        assert_eq!(
            test.history(instance).await,
            "completed: A=completed B=completed S=completed last=null out=null x=2"
        );
    })
    .await;
}

/// Both statements together take longer than the limit, and each alone does not. If the
/// database is busy with other work, it tries again with more time for both.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_time_to_store_is_limited_for_each_statement() {
    with_test(async |test| {
        let options = |max_store| CommandOptions {
            max_store,
            ..patient()
        };
        let definition = test.deploy(WARNS).await;
        let slow = |seconds: u64| {
            format!(
                "CREATE OR REPLACE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS
                     $$ BEGIN PERFORM pg_sleep({seconds}); RETURN NULL; END $$;
                 CREATE OR REPLACE TRIGGER slow AFTER INSERT OR UPDATE ON process_instance
                     FOR EACH STATEMENT EXECUTE FUNCTION slow();
                 CREATE OR REPLACE TRIGGER slow AFTER INSERT ON hist_warning
                     FOR EACH STATEMENT EXECUTE FUNCTION slow();"
            )
        };
        let mut seconds = 3;
        let instance = loop {
            sqlx::raw_sql(AssertSqlSafe(slow(seconds)))
                .execute(&test.pool)
                .await
                .expect("slow");
            // Less than both sleep.
            let limit = Duration::from_secs(2 * seconds) - Duration::from_millis(100);
            let node = test.node(options(limit)).await;
            let stored = async {
                let started = node.start(definition, none()).await?;
                let task = test.tasks(started.instance).await["A"];
                let done = node.commands.complete_user_task(task, none()).await?;
                assert!(!started.ended && !done.ended);
                Ok(started.instance)
            };
            match stored.await {
                Ok(instance) => break instance,
                Err(CommandError::Timeout) if seconds < 24 => seconds *= 2,
                Err(error) => panic!("with {seconds} s: {error:?}"),
            }
        };
        let instances = test.instances().await;

        // The second statement has a limit, too.
        sqlx::raw_sql("DROP TRIGGER slow ON process_instance")
            .execute(&test.pool)
            .await
            .expect("dropped");
        let limit = Duration::from_secs(seconds) - Duration::from_millis(100);
        let node = test.node(options(limit)).await;
        let late = node.start(definition, none()).await;
        assert!(matches!(late, Err(CommandError::Timeout)), "{late:?}");
        let task = test.tasks(instance).await["B"];
        let late = node.commands.complete_user_task(task, none()).await;
        assert!(matches!(late, Err(CommandError::Timeout)), "{late:?}");
        assert_eq!(test.instances().await, instances);
        node.check_free(test.deploy(TWO_KINDS).await).await;
    })
    .await;
}

/// The node still has it in its cache. No error has a value of the start.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_start_of_a_definition_that_is_gone_is_an_error_without_values() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let short = test.deploy(&warning_gateways(1)).await;
        let waits = test.deploy(TWO_KINDS).await;
        node.start(short, none()).await.expect("started");
        let instance = node.started(waits, none()).await;
        node.commands.cancel(instance).await.expect("canceled");
        sqlx::query("DELETE FROM process_definition")
            .execute(&test.pool)
            .await
            .expect("deleted");
        let before = test.history_rows().await;
        let start = || Start {
            variables: none(),
            business_key: Some("private".into()),
            start_user: Some("private".into()),
        };
        let gone = node.commands.start(short, start()).await;
        assert!(
            matches!(
                gone,
                Err(CommandError::Runtime(RuntimeError::Store(
                    StoreError::RowsMissing(_)
                )))
            ),
            "{gone:?}"
        );
        // The foreign key of the instance is checked first.
        let gone = node.commands.start(waits, start()).await;
        let Err(CommandError::Runtime(RuntimeError::Store(StoreError::Db(error)))) = &gone else {
            panic!("{gone:?}");
        };
        assert!(!format!("{error:?}").contains("private"), "{error:?}");
        assert_eq!(test.instances().await, 0);
        assert_eq!(test.history_rows().await, before);
    })
    .await;
}

/// The second command finds the instance locked, and then sees what the first one
/// has written: `y` is 21 and not 11.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_command_that_waited_sees_the_variables_of_the_other_one() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let (first, second) = (test.node(patient()).await, test.node(patient()).await);
        let definition = test.deploy(PARALLEL).await;
        let instance = first.started(definition, number("x", 10)).await;
        let tasks = test.tasks(instance).await;

        first.gate.set(true);
        let a = first.complete(tasks["A"], number("x", 20));
        first.gate.until_inside(1).await;
        let b = second.complete(tasks["B"], none());
        log.until(LOCKED).await;
        first.gate.set(false);
        a.await.expect("no panic").expect("A is done");
        b.await.expect("no panic").expect("B is done");

        assert_eq!(test.variable(instance, "y").await.as_deref(), Some("21"));
        let names: Vec<_> = test.tasks(instance).await.into_keys().collect();
        assert_eq!(names, ["C"], "the join has continued once");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_tasks_at_once_both_count_and_one_task_counts_once() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(PARALLEL).await;
        for _ in 0..10 {
            let instance = node.started(definition, number("x", 1)).await;
            let tasks = test.tasks(instance).await;
            let both = [
                node.complete(tasks["A"], none()),
                node.complete(tasks["B"], none()),
            ];
            for done in both {
                assert!(!done.await.expect("no panic").expect("completed").ended);
            }
            let tasks = test.tasks(instance).await;
            assert_eq!(tasks.keys().collect::<Vec<_>>(), ["C"]);

            let twice = [
                node.complete(tasks["C"], none()),
                node.complete(tasks["C"], none()),
            ];
            let mut ended = 0;
            for done in twice {
                match done.await.expect("no panic") {
                    Ok(done) => ended += usize::from(done.ended),
                    Err(CommandError::NoSuchTask(id)) => assert_eq!(id, tasks["C"]),
                    Err(error) => panic!("{error}"),
                }
            }
            assert_eq!(ended, 1);
        }
        assert_eq!(test.instances().await, 0);
    })
    .await;
}

/// The node has a single connection.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_locked_instance_stops_nobody_else() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let config = StoreConfig {
            max_connections: 1,
            ..test.config.clone()
        };
        let node = test
            .node_with(config.clone(), ExprOptions::default(), patient())
            .await;
        let definition = test.deploy(TWO_KINDS).await;
        let locked = node.started(definition, none()).await;
        let holder = test.hold(locked).await;
        let commands = node.commands.clone();
        let waiting = tokio::spawn(async move { commands.cancel(locked).await });
        log.until(LOCKED).await;
        for _ in 0..20 {
            let other = node.started(definition, none()).await;
            node.commands.cancel(other).await.expect("canceled");
        }
        assert!(!waiting.is_finished());

        let busy = test
            .node_with(config, ExprOptions::default(), impatient())
            .await;
        let start = Instant::now();
        let result = busy.commands.cancel(locked).await;
        assert!(matches!(result, Err(CommandError::Busy)), "{result:?}");
        assert!(start.elapsed() >= impatient().max_wait * 8 / 10);
        busy.check_free(definition).await;

        holder.close().await.expect("free");
        waiting.await.expect("no panic").expect("canceled");
    })
    .await;
}

/// Many commands for one instance do not all ask the database again and again, and
/// a `Cancel` does not wait behind them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_command_at_a_time_tries_a_locked_instance_and_a_cancel_is_first() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        let holder = test.hold(instance).await;
        let waiting: Vec<_> = (0..10)
            .map(|_| node.complete_external(task, none()))
            .collect();
        let count = |text: &str| {
            let log = log.text();
            let lines = log.lines().filter(|line| line.contains(LOCKED));
            lines.filter(|line| line.contains(text)).count()
        };
        until("many attempts", async || count("turn=true") >= 20).await;
        assert_eq!(count("turn=false"), 10, "each has looked once");

        let cancel = node.cancel(instance);
        until("the cancel waits", async || {
            log.text()
                .lines()
                .any(|line| line.contains("Instance(") && line.contains("turn=true"))
        })
        .await;
        holder.close().await.expect("free");
        assert!(cancel.await.expect("no panic").expect("canceled").ended);
        for done in waiting {
            let done = done.await.expect("no panic");
            assert!(matches!(done, Err(CommandError::NoSuchTask(_))), "{done:?}");
        }
        node.check_free(definition).await;
    })
    .await;
}

/// While commands wait for an instance, others look for theirs before they lock it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn commands_for_other_instances_go_on_while_some_wait() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let locked = node.started(definition, none()).await;
        let other = node.started(definition, none()).await;
        let task = test.tasks(locked).await["X"];
        let holder = test.hold(locked).await;
        let first = node.complete_external(task, none());
        // With its turn, it is in the queue until it is done.
        log.until("turn=true").await;

        let unknown = node.complete(Uuid::nil(), none()).await;
        let unknown = unknown.expect("no panic");
        assert!(
            matches!(unknown, Err(CommandError::NoSuchTask(_))),
            "{unknown:?}"
        );
        let task = test.tasks(other).await["X"];
        let done = node.complete_external(task, none()).await;
        let done = done.expect("no panic").expect("completed");
        assert_eq!(done.instance, other);
        node.commands.cancel(other).await.expect("canceled");
        assert!(!first.is_finished());

        holder.close().await.expect("free");
        first.await.expect("no panic").expect("completed");
        node.check_free(definition).await;
    })
    .await;
}

/// The guard stands for the memory of the variables, so it lives as long as they do.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_command_keeps_its_guard_until_it_is_done() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        let run = |variables: Variables| {
            let guard = Arc::new(());
            let held = Arc::downgrade(&guard);
            let commands = node.commands.with_guard(guard);
            let run = tokio::spawn(async move {
                let done = commands.complete_external_task(task, WORKER.into(), variables, none());
                done.await
            });
            (run, held)
        };

        // It waits, so it stops with its caller.
        let holder = test.hold(instance).await;
        let (waiting, held) = run(number("a", 1));
        log.until("turn=true").await;
        assert!(held.strong_count() > 0);
        waiting.abort();
        let _ = waiting.await;
        until("nobody needs it", async || held.strong_count() == 0).await;
        holder.close().await.expect("free");
        test.until_free(instance).await;

        // It computes, so it goes on.
        node.gate.set(true);
        let (computing, held) = run(number("a", 2));
        node.gate.until_inside(1).await;
        computing.abort();
        let _ = computing.await;
        assert!(held.strong_count() > 0);
        node.gate.set(false);
        until("nobody needs it", async || held.strong_count() == 0).await;
        let stored = test.variable(instance, "a").await;
        assert_eq!(stored.as_deref(), Some("2"));
        node.check_free(definition).await;
    })
    .await;
}

/// Each command has brought variables with it, so not any number of them can wait.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn too_many_commands_are_busy_at_once_but_a_cancel_is_not() {
    with_test(async |test| {
        let options = CommandOptions {
            max_commands: 3,
            max_wait: PATIENT * 10,
            ..CommandOptions::default()
        };
        let node = test.node(options).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        node.gate.set(true);
        let slow: Vec<_> = (0..3)
            .map(|_| node.start_with(definition, none()))
            .collect();
        node.gate.until_inside(2).await;
        let start = tokio::time::timeout(PATIENT, node.start(definition, none())).await;
        let start = start.expect("at once");
        assert!(matches!(start, Err(CommandError::Busy)), "{start:?}");
        let done = tokio::time::timeout(PATIENT, node.complete_external(task, none())).await;
        let done = done.expect("at once");
        let done = done.expect("no panic");
        assert!(matches!(done, Err(CommandError::Busy)), "{done:?}");
        let cancel = node.cancel(instance);
        node.gate.until_inside(3).await;
        node.gate.set(false);
        assert!(cancel.await.expect("no panic").expect("canceled").ended);
        for start in slow {
            start.await.expect("no panic").expect("started");
        }
        node.check_free(definition).await;
    })
    .await;
}

/// The plans of the first commands are made for empty tables. They must not be
/// bad ones for large tables, also when rows are deleted by a foreign key.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn no_command_reads_a_whole_table() {
    with_test(async |test| {
        let config = StoreConfig {
            max_connections: 1,
            ..test.config.clone()
        };
        let node = test
            .node_with(config, ExprOptions::default(), patient())
            .await;
        let definition = test.deploy(PARALLEL).await;
        let external = test.deploy(TWO_KINDS).await;
        sqlx::raw_sql(
            "VACUUM ANALYZE process_instance, element_instance, variable, external_task, user_task,
             hist_process_instance, hist_element_instance, hist_variable",
        )
        .execute(&test.pool)
        .await
        .expect("statistics");
        let run = async || {
            let instance = node.started(definition, number("x", 1)).await;
            let tasks = test.tasks(instance).await;
            let done = node.complete(tasks["A"], number("z", 1)).await;
            done.expect("no panic").expect("completed");
            let done = node.complete(tasks["B"], number("x", 2)).await;
            done.expect("no panic").expect("completed");
            node.commands.cancel(instance).await.expect("canceled");
            let instance = node.started(external, number("x", 1)).await;
            let task = test.tasks(instance).await["X"];
            let done = node.complete_external(task, none()).await;
            done.expect("no panic").expect("completed");
            node.commands.cancel(instance).await.expect("canceled");
        };
        // Tests look at the tables with other connections, so only this one
        // counts.
        let scans = async || {
            let mut connection = node.pool.acquire().await.expect("a connection");
            sqlx::query("SELECT pg_stat_force_next_flush()")
                .execute(&mut *connection)
                .await
                .expect("flushed");
            sqlx::query_scalar::<_, i64>(
                "SELECT sum(seq_scan)::bigint FROM pg_stat_user_tables
                 WHERE relid = ANY(ARRAY['process_instance', 'element_instance', 'variable',
                     'external_task', 'user_task', 'hist_process_instance_open',
                     'hist_element_instance_open', 'hist_variable_open']::regclass[])",
            )
            .fetch_one(&mut *connection)
            .await
            .expect("a number")
        };
        // Enough for PostgreSQL to choose its plans.
        for _ in 0..10 {
            run().await;
        }
        let instance = node.started(definition, number("x", 1)).await;
        let tasks = test.tasks(instance).await;
        // The other connections report what they have done.
        let mut others = Vec::new();
        while test.pool.num_idle() > 0 {
            let mut other = test.pool.acquire().await.expect("a connection");
            sqlx::query("SELECT pg_stat_force_next_flush()")
                .execute(&mut *other)
                .await
                .expect("flushed");
            others.push(other);
        }
        // Without the pool of the test, whose looks would count.
        let mut looker = plain_connection().await;
        let schema = &test.config.schema;
        let sql = format!("SET enable_seqscan = off; SET search_path = {schema}");
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut looker)
            .await
            .expect("set");
        let mut task_of = async |instance: Uuid| {
            let task = "SELECT id FROM external_task WHERE process_instance_id = $1";
            let task = sqlx::query_scalar::<_, Uuid>(task).bind(instance);
            task.fetch_one(&mut looker).await.expect("a task")
        };
        let before = scans().await;
        let done = node.complete(tasks["A"], number("z", 1)).await;
        done.expect("no panic").expect("completed");
        let done = node.complete(tasks["B"], number("x", 2)).await;
        done.expect("no panic").expect("completed");
        node.commands.cancel(instance).await.expect("canceled");
        let last = node.started(external, number("x", 1)).await;
        let task = task_of(last).await;
        let done = node.complete_external(task, none()).await;
        done.expect("no panic").expect("completed");
        node.commands.cancel(last).await.expect("canceled");
        assert_eq!(scans().await, before);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn slow_commands_in_all_computing_slots_do_not_stop_reads() {
    with_test(async |test| {
        let node = test.node(impatient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let mut tasks = Vec::new();
        let mut instances = Vec::new();
        for _ in 0..3 {
            let instance = node.started(definition, none()).await;
            tasks.push(test.tasks(instance).await["X"]);
            instances.push(instance);
        }
        node.gate.set(true);
        let slow = [
            node.complete_external(tasks[0], none()),
            node.complete_external(tasks[1], none()),
        ];
        node.gate.until_inside(2).await;
        let third = node.complete_external(tasks[2], none()).await;
        let third = third.expect("no panic");
        assert!(matches!(third, Err(CommandError::Busy)), "{third:?}");
        let start = node.start(definition, none()).await;
        assert!(matches!(start, Err(CommandError::Busy)), "{start:?}");
        // As a health check does.
        sqlx::query("SELECT 1")
            .execute(&node.pool)
            .await
            .expect("an answer");
        // There is always a slot to cancel something.
        let cancel = node.cancel(instances[2]);
        node.gate.until_inside(3).await;
        node.gate.set(false);
        assert!(cancel.await.expect("no panic").expect("canceled").ended);
        for done in slow {
            done.await
                .expect("no panic")
                .expect("computing is not waiting");
        }
        node.check_free(definition).await;
    })
    .await;
}

/// Also if its definition has to be loaded first, while all others wait for that.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_cancel_does_not_wait_for_the_computing_slots_of_others() {
    with_test(async |test| {
        let (other, node) = (test.node(patient()).await, test.node(patient()).await);
        let definition = test.deploy(TWO_KINDS).await;
        let unknown = test.deploy(PARALLEL).await;
        let instance = other.started(unknown, none()).await;
        node.started(definition, none()).await;
        // More than can load a definition at once.
        let mut loads = Vec::new();
        for _ in 0..6 {
            loads.push(test.deploy(TWO_KINDS).await);
        }
        node.gate.set(true);
        let slow = [
            node.start_with(definition, none()),
            node.start_with(definition, none()),
        ];
        node.gate.until_inside(2).await;
        let loads = loads.into_iter().map(|id| node.start_with(id, none()));
        let loads: Vec<_> = loads.collect();
        assert!(node.is_computing().await);
        let cancel = node.cancel(instance);
        node.gate.until_inside(3).await;
        node.gate.set(false);
        assert!(cancel.await.expect("no panic").expect("canceled").ended);
        for start in slow.into_iter().chain(loads) {
            start.await.expect("no panic").expect("started");
        }
        node.check_free(definition).await;
    })
    .await;
}

/// Many requests to cancel one instance leave places for others.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_some_can_wait_to_cancel_the_same_instance() {
    with_test(async |test| {
        let options = CommandOptions {
            max_wait: PATIENT * 10,
            ..CommandOptions::default()
        };
        let node = test.node(options).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let other = node.started(definition, none()).await;
        let holder = test.hold(instance).await;
        let mut cancels: Vec<_> = (0..10).map(|_| node.cancel(instance)).collect();
        until("most have given up", async || {
            cancels.iter().filter(|cancel| cancel.is_finished()).count() == 7
        })
        .await;
        node.commands.cancel(other).await.expect("canceled");
        for done in cancels.extract_if(.., |cancel| cancel.is_finished()) {
            let done = done.await.expect("no panic");
            assert!(matches!(done, Err(CommandError::Busy)), "{done:?}");
        }
        assert_eq!(cancels.len(), 3);
        holder.close().await.expect("free");
        let mut ended = 0;
        for cancel in cancels {
            match cancel.await.expect("no panic") {
                Ok(done) => ended += usize::from(done.ended),
                Err(error) => assert!(matches!(error, CommandError::NoSuchInstance(_))),
            }
        }
        assert_eq!(ended, 1);
        node.check_free(definition).await;
    })
    .await;
}

/// Nothing waits for itself, whatever a command needs.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_command_runs_with_the_smallest_settings() {
    with_test(async |test| {
        let definitions = [test.deploy(TWO_KINDS).await, test.deploy(PARALLEL).await];
        for (connections, slots) in [(1, 1), (2, 1), (2, 2)] {
            let node = test.smallest_node(connections, slots).await;
            let other = test.node(patient()).await;
            let mut commands = Vec::new();
            for n in 0..24 {
                // Up to the most that an instance can have here.
                let variables = text("x", [10, 20_000, 26_000][n % 3]);
                commands.push(node.start_with(definitions[n % 2], variables.clone()));
                if n % 4 == 0 {
                    let instance = other.started(definitions[0], none()).await;
                    let task = test.tasks(instance).await["X"];
                    commands.push(node.complete_external(task, variables.clone()));
                    commands.push(node.complete_external(task, variables));
                    let instance = other.started(definitions[1], none()).await;
                    commands.push(node.cancel(instance));
                    commands.push(node.cancel(instance));
                }
            }
            let mut done = 0;
            for command in commands {
                match command.await.expect("no panic") {
                    Ok(_) => done += 1,
                    Err(CommandError::NoSuchTask(_) | CommandError::NoSuchInstance(_)) => {}
                    Err(error) => panic!("{connections} {slots}: {error}"),
                }
            }
            assert_eq!(done, 24 + 2 * 6);
            node.check_free(definitions[0]).await;
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn deployments_and_the_loading_of_definitions_use_the_computing_slots() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        node.gate.set(true);
        let slow: Vec<_> = (0..2)
            .map(|_| {
                let commands = node.commands.clone();
                tokio::spawn(async move { commands.start(definition, Start::default()).await })
            })
            .collect();
        node.gate.until_inside(2).await;

        let definitions =
            Definitions::new(node.pool.clone(), ExprOptions::default(), MAX_CACHED_MEMORY)
                .with_slots(node.slots.clone());
        let load = tokio::spawn(async move { definitions.get(definition).await });
        let options = DeploymentOptions {
            max_wait: impatient().max_wait,
            ..DeploymentOptions::default()
        };
        let deployments = Deployments::new(node.pool.clone(), Arc::new(SystemClock), options)
            .with_slots(node.slots.clone());
        let new = deployment(vec![file("f.bpmn", document(&[("P", TWO_KINDS)]))]);
        let busy = deployments.deploy(new.clone()).await;
        assert!(matches!(busy, Err(DeployError::Busy)), "{busy:?}");
        assert!(!load.is_finished());

        node.gate.set(false);
        load.await.expect("no panic").expect("loaded");
        for start in slow {
            start.await.expect("no panic").expect("started");
        }
        let node = Deployments::new(
            node.pool.clone(),
            Arc::new(SystemClock),
            patient_deployment(),
        )
        .with_slots(node.slots.clone());
        node.deploy(new).await.expect("deployed");
    })
    .await;
}

fn small(max_wait: Duration) -> CommandOptions {
    CommandOptions {
        memory: 1024 * 1024,
        max_wait,
        ..CommandOptions::default()
    }
}

/// Two of the large instances need more than all large ones can have.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn large_instances_wait_for_room_but_a_cancel_does_not() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(small(PATIENT)).await;
        let definition = test.deploy(TWO_KINDS).await;
        let mut tasks = Vec::new();
        let mut instances = Vec::new();
        for _ in 0..3 {
            let instance = node.started(definition, text("x", 100_000)).await;
            tasks.push(test.tasks(instance).await["X"]);
            instances.push(instance);
        }
        let little = node.started(definition, none()).await;
        let small_task = test.tasks(little).await["X"];
        let complete = |task| node.complete_external(task, none());
        node.gate.set(true);
        let first = complete(tasks[0]);
        node.gate.until_inside(1).await;
        let second = complete(tasks[1]);
        log.until(NO_ROOM).await;
        // A small instance does not wait behind it.
        let quick = node.complete_external(small_task, none());
        node.gate.until_inside(2).await;
        // The second one has given back its computing slot and its connection.
        let commands = node.commands.clone();
        let third = instances[2];
        let cancel = tokio::spawn(async move { commands.cancel(third).await });
        node.gate.until_inside(3).await;
        sqlx::query("SELECT 1")
            .execute(&node.pool)
            .await
            .expect("an answer");
        assert!(!second.is_finished());
        node.gate.set(false);
        quick.await.expect("no panic").expect("completed");
        assert!(cancel.await.expect("no panic").expect("canceled").ended);
        let history = test.history(third).await;
        assert_eq!(history, "terminated: S=completed X=canceled x=\"xxxxxxxx");
        first.await.expect("no panic").expect("completed");
        second.await.expect("no panic").expect("completed");

        // Without room until the deadline.
        let busy = test.node(small(impatient().max_wait)).await;
        let task = test.tasks(instances[0]).await["U"];
        busy.gate.set(true);
        let first = busy.complete(task, none());
        busy.gate.until_inside(1).await;
        let task = test.tasks(instances[1]).await["U"];
        let second = busy.complete(task, none()).await.expect("no panic");
        assert!(matches!(second, Err(CommandError::Busy)), "{second:?}");
        busy.gate.set(false);
        first.await.expect("no panic").expect("completed");
        busy.check_free(definition).await;
    })
    .await;
}

/// Two such starts need more than all large ones can have. Those that wait keep no
/// slots, so everything else goes on.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn large_starts_write_one_after_another_and_stop_nobody_else() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let options = CommandOptions {
            database_slots: Some(3),
            ..small(PATIENT)
        };
        let node = test.node(options).await;
        let definition = test.deploy(TWO_KINDS).await;
        let other = test.deploy(PARALLEL).await;
        let instance = node.started(other, number("x", 1)).await;
        let task = test.tasks(instance).await["B"];
        let holder = test.hold_definition(definition).await;
        let starts: Vec<_> = (0..12)
            .map(|_| node.start_with(definition, text("x", 90_000)))
            .collect();
        until("one writes", async || test.writers().await == 1).await;
        log.until(NO_ROOM).await;
        for _ in 0..3 {
            let done = node.complete(task, none()).await.expect("no panic");
            assert!(matches!(done, Ok(_) | Err(CommandError::NoSuchTask(_))));
        }
        assert!(!test.tasks(instance).await.contains_key("B"));
        assert!(!node.is_computing().await);
        assert_eq!(test.writers().await, 1);
        holder.close().await.expect("free");
        for start in starts {
            start.await.expect("no panic").expect("started");
        }
        assert_eq!(test.instances().await, 13);
        node.check_free(definition).await;
    })
    .await;
}

/// A node on which a start has most of the room, and the results of completions are
/// too large for the rest. Only the core finds out how large they are.
struct Writing {
    node: TestNode,
    definition: Uuid,
    instance: Uuid,
    holder: PgConnection,
    start: JoinHandle<Result<Completed>>,
    waiting: Vec<JoinHandle<Result<Completed>>>,
}

impl Writing {
    async fn new(test: &Test, log: &Log, max_wait: Duration) -> Self {
        let options = CommandOptions {
            database_slots: Some(3),
            ..small(max_wait)
        };
        let node = test.node(options).await;
        let definition = test.deploy(TWO_KINDS).await;
        let grows = test.deploy(GROWS).await;
        let mut instances = Vec::new();
        for _ in 0..3 {
            instances.push(node.started(grows, none()).await);
        }
        let holder = test.hold_definition(definition).await;
        let start = node.start_with(definition, text("x", 90_000));
        until("the start writes", async || test.writers().await == 1).await;
        let mut waiting = Vec::new();
        for instance in &instances {
            let task = test.tasks(*instance).await["X"];
            waiting.push(node.complete_external(task, none()));
        }
        until("all wait", async || {
            log.text().matches(NO_ROOM).count() == 3
        })
        .await;
        Self {
            node,
            definition,
            instance: instances[0],
            holder,
            start,
            waiting,
        }
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn commands_without_room_to_write_hold_nothing_and_give_up() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let writing = Writing::new(&test, &log, Duration::from_secs(20)).await;
        let node = &writing.node;
        let connections = node.pool.size();
        assert!(!node.is_computing().await);
        assert!(test.is_free(writing.instance).await);
        assert!(writing.waiting.iter().all(|command| !command.is_finished()));
        for command in writing.waiting {
            let busy = command.await.expect("no panic");
            assert!(matches!(busy, Err(CommandError::Busy)), "{busy:?}");
        }
        assert_eq!(node.pool.size(), connections);
        assert!(test.tasks(writing.instance).await.contains_key("X"));
        writing.holder.close().await.expect("free");
        writing.start.await.expect("no panic").expect("started");
        let task = test.tasks(writing.instance).await["X"];
        let done = node.complete_external(task, none()).await;
        done.expect("no panic").expect("completed");
        node.check_free(writing.definition).await;
    })
    .await;
}

/// They have changed nothing, so they stop when their caller or the node does.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn commands_without_room_to_write_stop_with_their_caller_and_the_node() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let mut writing = Writing::new(&test, &log, PATIENT).await;
        let gone = writing.waiting.remove(0);
        gone.abort();
        assert!(gone.await.expect_err("aborted").is_cancelled());
        let commands = writing.node.commands.clone();
        let shutdown = tokio::spawn(async move { commands.shutdown().await });
        for command in writing.waiting {
            let stopped = command.await.expect("no panic");
            assert!(
                matches!(stopped, Err(CommandError::ShuttingDown)),
                "{stopped:?}"
            );
        }
        assert!(!shutdown.is_finished(), "the start is running");
        writing.holder.close().await.expect("free");
        shutdown.await.expect("no panic");
        writing.start.await.expect("no panic").expect("started");
        assert!(test.tasks(writing.instance).await.contains_key("X"));
    })
    .await;
}

/// 300 user tasks at once, each with `x` as its assignee.
fn many_tasks() -> String {
    let task = |n| {
        format!(
            r#"<bpmn:userTask id="T{n}" camunda:assignee="${{x}}"/>
            <bpmn:sequenceFlow id="f{n}" sourceRef="S" targetRef="T{n}"/>"#
        )
    };
    let tasks: String = (0..300).map(task).collect();
    format!(r#"<bpmn:startEvent id="S"/>{tasks}"#)
}

/// What a node stores, it can load. If its budget has become smaller, an instance
/// still goes on as long as it does not grow.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_cannot_grow_above_the_budget() {
    with_test(async |test| {
        let (large, node) = (test.node(patient()).await, test.node(small(PATIENT)).await);
        let definition = test.deploy(TWO_KINDS).await;
        let refused = node.start(definition, text("x", 200_000)).await;
        assert!(matches!(
            refused,
            Err(CommandError::TooLarge { max: 1_048_576 })
        ));
        assert_eq!(test.instances().await, 0);

        let instance = node.started(definition, text("x", 50_000)).await;
        let task = test.tasks(instance).await["X"];
        let commands = node.commands.clone();
        let grown =
            commands.complete_external_task(task, WORKER.into(), text("y", 100_000), none());
        assert!(matches!(grown.await, Err(CommandError::TooLarge { .. })));
        assert_eq!(test.tasks(instance).await["X"], task);

        // Most of what it writes are texts of tasks.
        let assigned = test.deploy(&many_tasks()).await;
        let refused = node.start(assigned, text("x", 1_000)).await;
        assert!(
            matches!(refused, Err(CommandError::TooLarge { .. })),
            "{refused:?}"
        );
        let instance = large.started(assigned, text("x", 1_000)).await;
        commands.cancel(instance).await.expect("canceled");

        // More than twice the budget is not even loaded.
        let instance = large.started(definition, text("x", 300_000)).await;
        let task = test.tasks(instance).await["X"];
        let huge = commands.complete_external_task(task, WORKER.into(), text("x", 1), none());
        let error = huge.await.expect_err("too large").to_string();
        assert!(error.contains("this node"), "{error}");
        commands.cancel(instance).await.expect("canceled");

        for shrinks in [true, false] {
            let instance = large.started(definition, text("x", 190_000)).await;
            let task = test.tasks(instance).await["X"];
            let more =
                commands.complete_external_task(task, WORKER.into(), text("y", 1_000), none());
            assert!(matches!(more.await, Err(CommandError::TooLarge { .. })));
            if shrinks {
                let less = commands.complete_external_task(
                    task,
                    WORKER.into(),
                    text("x", 180_000),
                    none(),
                );
                less.await.expect("smaller than before");
            }
            commands.cancel(instance).await.expect("canceled");
        }

        // The end sends only what the command has set, so an instance that is too
        // large can end, but not with a result that is.
        let instance = large.started(definition, text("x", 190_000)).await;
        let task = test.tasks(instance).await["X"];
        let done = large.complete_external(task, none()).await;
        done.expect("no panic").expect("completed");
        let task = test.tasks(instance).await["U"];
        let huge = commands.complete_user_task(task, text("y", 300_000)).await;
        assert!(
            matches!(huge, Err(CommandError::TooLarge { .. })),
            "{huge:?}"
        );
        let done = commands.complete_user_task(task, number("y", 1)).await;
        assert!(done.expect("completed").ended);
        let history = test.history(instance).await;
        assert!(history.ends_with("x=\"xxxxxxxx y=1"), "{history}");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_damaged_instance_can_be_canceled() {
    with_test(async |test| {
        let node = test.node(small(PATIENT)).await;
        for damage in [
            "UPDATE element_instance SET kind = '?'",
            "UPDATE element_instance SET element_id = '?'",
            "DELETE FROM element_instance",
            "UPDATE process_instance SET variables_size = 9223372036854775807",
            "UPDATE process_definition SET compiled = '{'",
            "UPDATE variable SET type = '?', value = NULL",
            "DELETE FROM hist_process_instance",
        ] {
            let definition = test.deploy(TWO_KINDS).await;
            let instance = node.started(definition, number("x", 1)).await;
            sqlx::query(damage)
                .execute(&test.pool)
                .await
                .expect("damaged");
            // Another node has not cached the definition.
            let other = test.node(small(PATIENT)).await;
            let done = other.commands.cancel(instance).await;
            assert!(done.expect(damage).ended);
            assert_eq!(test.instances().await, 0, "{damage}");
            // What is still there is in the history, also without the definition.
            let expected = match damage {
                "DELETE FROM element_instance" => "terminated: S=completed X=active x=1",
                "UPDATE variable SET type = '?', value = NULL" => {
                    "terminated: S=completed X=canceled"
                }
                "DELETE FROM hist_process_instance" => "S=completed X=canceled x=1",
                _ => "terminated: S=completed X=canceled x=1",
            };
            assert_eq!(test.history(instance).await, expected, "{damage}");
        }
    })
    .await;
}

/// ADR-0084 point 3: a node that does not know the format of an instance or of its
/// definition changes nothing, also when it is asked to cancel. A later version can have
/// rows that only a node of that version cancels completely.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_of_a_later_version_is_left_alone_also_by_a_cancel() {
    with_test(async |test| {
        let node = test.node(small(PATIENT)).await;
        for (later, now) in [
            (
                "UPDATE process_definition SET compiled_format = 1000",
                "UPDATE process_definition SET compiled_format = 5",
            ),
            (
                "UPDATE process_instance SET required_format = 1000",
                "UPDATE process_instance SET required_format = NULL",
            ),
            // Also if it is damaged for this node.
            (
                "UPDATE process_definition SET compiled = '{', compiled_format = 1000",
                "UPDATE process_definition SET compiled_format = 5",
            ),
        ] {
            let definition = test.deploy(TWO_KINDS).await;
            let instance = node.started(definition, number("x", 1)).await;
            let task = test.tasks(instance).await["X"];
            let change = async |statement| {
                let done = sqlx::query(statement).execute(&test.pool).await;
                done.expect(statement);
            };
            change(later).await;
            let before = (test.history(instance).await, test.history_rows().await);
            // One node has cached the definition, the other one has not.
            let other = test.node(small(PATIENT)).await;
            for commands in [&node.commands, &other.commands] {
                for refused in [
                    commands.cancel(instance).await,
                    commands
                        .complete_external_task(task, WORKER.into(), none(), none())
                        .await,
                ] {
                    assert!(
                        matches!(
                            refused,
                            Err(CommandError::Definition(LoadError::Unusable { .. }))
                        ),
                        "{later}: {refused:?}"
                    );
                }
            }
            assert_eq!(test.instances().await, 1, "{later}");
            let after = (test.history(instance).await, test.history_rows().await);
            assert_eq!(after, before, "{later}");
            change(now).await;
            let done = other.commands.cancel(instance).await;
            assert!(done.expect(now).ended);
            assert_eq!(test.instances().await, 0);
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_caller_that_gives_up_loses_nothing() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];

        // It waits, so it stops.
        let holder = test.hold(instance).await;
        let commands = node.commands.clone();
        let waiting = tokio::spawn(async move { commands.cancel(instance).await });
        log.until(LOCKED).await;
        waiting.abort();
        assert!(waiting.await.expect_err("aborted").is_cancelled());
        holder.close().await.expect("free");

        // It computes, so it is finished.
        node.gate.set(true);
        let commands = node.commands.clone();
        let computing = tokio::spawn(async move {
            commands
                .complete_external_task(task, WORKER.into(), none(), none())
                .await
        });
        node.gate.until_inside(1).await;
        computing.abort();
        assert!(computing.await.expect_err("aborted").is_cancelled());
        node.gate.set(false);
        until("the task is done", async || {
            test.tasks(instance).await.contains_key("U")
        })
        .await;
        test.until_free(instance).await;
        node.check_free(definition).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_panic_in_the_core_loses_nothing() {
    with_test(async |test| {
        let node = test.node(small(PATIENT)).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, text("x", 90_000)).await;
        let task = test.tasks(instance).await["X"];
        node.gate.state.lock().expect("the gate").panics = true;
        for _ in 0..5 {
            let lost = node
                .commands
                .complete_external_task(task, WORKER.into(), none(), none())
                .await;
            assert!(matches!(lost, Err(CommandError::Lost)), "{lost:?}");
            let lost = node.start(definition, none()).await;
            assert!(matches!(lost, Err(CommandError::Lost)), "{lost:?}");
        }
        node.check_free(definition).await;
        assert!(test.is_free(instance).await, "the lock is gone, too");
        node.commands
            .complete_external_task(task, WORKER.into(), none(), none())
            .await
            .expect("completed");
    })
    .await;
}

/// What a proxy does with the next message that has a text.
#[derive(Clone, Copy)]
struct Cut {
    text: &'static str,
    /// Whether the server still gets the message. Then only its answer is lost.
    passes: bool,
}

/// Passes connections on to the test database until it cuts one.
async fn cutting(listener: TcpListener, cut: Arc<Mutex<Option<Cut>>>) {
    let target = PgConnectOptions::from_str(&database_url()).expect("a database URL");
    while let Ok((mut client, _)) = listener.accept().await {
        let mut server = TcpStream::connect((target.get_host(), target.get_port()))
            .await
            .expect("the test database");
        let cut = cut.clone();
        tokio::spawn(async move {
            let (mut sent, mut answer) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
            loop {
                tokio::select! {
                    Ok(length @ 1..) = client.read(&mut sent) => {
                        let bytes = &sent[..length];
                        let found = {
                            let mut cut = cut.lock().expect("the cut");
                            cut.take_if(|cut| {
                                let text = cut.text.as_bytes();
                                bytes.windows(text.len()).any(|part| part == text)
                            })
                        };
                        if found.is_some_and(|cut| !cut.passes) {
                            return;
                        }
                        if server.write_all(bytes).await.is_err() {
                            return;
                        }
                        if found.is_some() {
                            // The answer is there, so the server is done.
                            let _ = server.read(&mut answer).await;
                            return;
                        }
                    }
                    Ok(length @ 1..) = server.read(&mut answer) => {
                        if client.write_all(&answer[..length]).await.is_err() {
                            return;
                        }
                    }
                    else => return,
                }
            }
        });
    }
}

/// The configuration of a node whose connections can be cut.
async fn through_proxy(test: &Test) -> (StoreConfig, Arc<Mutex<Option<Cut>>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let cut = Arc::new(Mutex::new(None));
    let proxy = tokio::spawn(cutting(listener, cut.clone()));
    let target = PgConnectOptions::from_str(&database_url()).expect("a database URL");
    let direct = format!("{}:{}", target.get_host(), target.get_port());
    let config = StoreConfig {
        database_url: database_url().replace(&direct, &format!("127.0.0.1:{port}")),
        ..test.config.clone()
    };
    assert_ne!(config.database_url, database_url(), "the URL needs a port");
    (config, cut, proxy)
}

/// The statement with the final variables and the one with the warnings are in the
/// same transaction, also for an instance that starts and ends at once.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_lost_commit_stores_all_of_the_end_or_nothing() {
    with_test(async |test| {
        let (config, cut, proxy) = through_proxy(&test).await;
        let short = test.deploy(&warning_gateways(1)).await;
        let waits = test.deploy(WARNS).await;
        let starter = test.node(patient()).await;
        for (text, passes, unknown, stored) in [
            ("INSERT INTO hist_warning", false, false, false),
            ("INSERT INTO hist_warning", true, false, false),
            ("COMMIT", false, true, false),
            ("COMMIT", true, true, true),
        ] {
            let instance = starter.started(waits, number("x", 1)).await;
            let task = test.tasks(instance).await["A"];
            let done = starter.commands.complete_user_task(task, none()).await;
            done.expect("completed");
            let task = test.tasks(instance).await["B"];
            for is_start in [true, false] {
                let case = format!("{text} {passes}, start: {is_start}");
                // The texts of statements are only sent on a new connection.
                let node = test
                    .node_with(config.clone(), ExprOptions::default(), patient())
                    .await;
                let before = test.history_rows().await;
                *cut.lock().expect("the cut") = Some(Cut { text, passes });
                let result = if is_start {
                    node.start(short, number("x", 1)).await
                } else {
                    node.commands.complete_user_task(task, none()).await
                };
                assert!(cut.lock().expect("the cut").is_none(), "{case}: no cut");
                assert_eq!(
                    matches!(result, Err(CommandError::UnknownResult)),
                    unknown,
                    "{case}: {result:?}"
                );
                assert!(result.is_err(), "{case}");
                if !is_start && !stored {
                    test.until_free(instance).await;
                }
                // The instance, three elements, a variable and ten warnings, or three
                // variables and one warning.
                let rows = if is_start { 15 } else { 4 };
                let written = test.history_rows().await - before;
                assert_eq!(written, rows * i64::from(stored), "{case}");
                node.pool.close().await;
            }
            let state = if stored { "completed:" } else { "active" };
            let history = test.history(instance).await;
            assert!(history.starts_with(state), "{text} {passes}: {history}");
        }
        proxy.abort();
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_lost_connection_loses_nothing_else() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let (config, cut, proxy) = through_proxy(&test).await;
        let definition = test.deploy(TWO_KINDS).await;
        let starter = test.node(patient()).await;

        for (text, passes, unknown, stored) in [
            ("FOR UPDATE SKIP LOCKED", false, false, false),
            ("WITH instance AS", false, false, false),
            ("WITH instance AS", true, false, false),
            ("COMMIT", false, true, false),
            ("COMMIT", true, true, true),
        ] {
            let case = format!("{text} {passes}");
            // The texts of statements are only sent on a new connection.
            let node = test
                .node_with(config.clone(), ExprOptions::default(), patient())
                .await;
            let instance = starter.started(definition, none()).await;
            let task = test.tasks(instance).await["X"];
            let written = test.history_rows().await;
            *cut.lock().expect("the cut") = Some(Cut { text, passes });
            let commands = &node.commands;
            let result = commands
                .complete_external_task(task, WORKER.into(), none(), none())
                .await;
            assert!(cut.lock().expect("the cut").is_none(), "{case}: no cut");
            match result {
                Err(CommandError::UnknownResult) => assert!(unknown, "{case}"),
                Err(CommandError::Runtime(_)) => assert!(!unknown, "{case}"),
                other => panic!("{case}: {other:?}"),
            }
            test.until_free(instance).await;
            assert_eq!(
                test.tasks(instance).await.contains_key("U"),
                stored,
                "{case}"
            );
            // The task that starts.
            let written = test.history_rows().await - written;
            assert_eq!(written, i64::from(stored), "{case}: history");
            node.check_free(definition).await;

            // Also a start.
            let before = test.instances().await;
            if text != "FOR UPDATE SKIP LOCKED" {
                let node = test
                    .node_with(config.clone(), ExprOptions::default(), patient())
                    .await;
                let written = test.history_rows().await;
                *cut.lock().expect("the cut") = Some(Cut { text, passes });
                let result = node.start(definition, none()).await;
                assert_eq!(
                    matches!(result, Err(CommandError::UnknownResult)),
                    unknown,
                    "{case}"
                );
                assert_eq!(test.instances().await - before, i64::from(stored), "{case}");
                // The instance, the start event and the task.
                let written = test.history_rows().await - written;
                assert_eq!(written, 3 * i64::from(stored), "{case}: history");
            }
            node.pool.close().await;
        }

        // After the commit, the connections are idle, and the server ends all.
        let node = test
            .node_with(config.clone(), ExprOptions::default(), patient())
            .await;
        let end_all = async || {
            sqlx::query(
                "SELECT pg_terminate_backend(pid, 10000) FROM unnest($1) AS all_pids (pid)",
            )
            .bind(pids(&node.pool).await)
            .execute(&test.pool)
            .await
            .expect("ended");
        };
        end_all().await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        end_all().await;
        let done = node.complete_external(task, none()).await;
        done.expect("no panic").expect("completed");
        node.check_free(definition).await;
        proxy.abort();
        assert!(
            log.text().contains("a command has failed"),
            "{}",
            log.text()
        );
    })
    .await;
}

/// The server processes of all connections of a pool.
async fn pids(pool: &Pool) -> Vec<i32> {
    let mut all = Vec::new();
    let mut pids = Vec::new();
    for _ in 0..pool.options().get_max_connections() {
        let mut connection = pool.acquire().await.expect("a connection");
        let pid = sqlx::query_scalar("SELECT pg_backend_pid()");
        pids.push(pid.fetch_one(&mut *connection).await.expect("a number"));
        all.push(connection);
    }
    pids
}

/// The first errors are serialization errors, as a trigger can count them: a
/// sequence is not rolled back.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_error_that_changed_nothing_is_repeated_three_times() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        sqlx::raw_sql(
            "CREATE SEQUENCE failures;
             CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF nextval('failures') < 0 THEN
                     RAISE EXCEPTION 'on purpose' USING ERRCODE = '40001', DETAIL = 'sec' || 'ret';
                 END IF;
                 RETURN NEW;
             END $$;
             ALTER SEQUENCE failures MINVALUE -100;",
        )
        .execute(&test.pool)
        .await
        .expect("a function");
        let fail = async |times: i64| {
            sqlx::query("SELECT setval('failures', $1, false)")
                .bind(-times)
                .execute(&test.pool)
                .await
                .expect("set");
        };
        // The second one fails at the `COMMIT`.
        for trigger in [
            "CREATE TRIGGER fail BEFORE INSERT OR UPDATE ON process_instance
             FOR EACH ROW EXECUTE FUNCTION fail()",
            "DROP TRIGGER fail ON process_instance;
             CREATE CONSTRAINT TRIGGER fail AFTER INSERT OR UPDATE ON process_instance
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fail()",
        ] {
            sqlx::raw_sql(trigger)
                .execute(&test.pool)
                .await
                .expect("a trigger");
            fail(3).await;
            let instance = node.started(definition, none()).await;
            let task = test.tasks(instance).await["X"];
            let complete = || {
                node.commands
                    .complete_external_task(task, WORKER.into(), none(), none())
            };

            fail(4).await;
            let failed = complete().await;
            let Err(CommandError::Runtime(error)) = &failed else {
                panic!("{failed:?}");
            };
            assert!(error.to_string().contains("on purpose"), "{error}");
            assert_eq!(test.tasks(instance).await["X"], task);
            assert!(log.text().contains("40001"), "{}", log.text());
            assert!(!log.text().contains("secret"));
            fail(4).await;
            assert!(node.start(definition, none()).await.is_err());
            assert_eq!(test.instances().await, 1);
            fail(3).await;
            complete().await.expect("completed");
            node.commands.cancel(instance).await.expect("canceled");
        }
        node.check_free(definition).await;
    })
    .await;
}

/// Everybody who looks for the cause finds it, but many requests do not fill the
/// log.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_error_is_in_the_log_once_also_without_a_caller() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        sqlx::raw_sql(
            "CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN RAISE EXCEPTION 'on purpose'; END $$;
             CREATE TRIGGER fail BEFORE UPDATE ON process_instance
             FOR EACH ROW EXECUTE FUNCTION fail()",
        )
        .execute(&test.pool)
        .await
        .expect("a trigger");
        node.gate.set(true);
        let gone = node.complete_external(task, none());
        node.gate.until_inside(1).await;
        gone.abort();
        assert!(gone.await.expect_err("aborted").is_cancelled());
        assert!(!log.text().contains(FAILED));
        node.gate.set(false);
        log.until(FAILED).await;
        for _ in 0..3 {
            let failed = node.complete_external(task, none()).await;
            let failed = failed.expect("no panic");
            assert!(
                matches!(failed, Err(CommandError::Runtime(_))),
                "{failed:?}"
            );
        }
        // Another instance has the same problem with the database.
        let other = node.started(definition, none()).await;
        let task = test.tasks(other).await["X"];
        let failed = node.complete_external(task, none()).await;
        assert!(failed.expect("no panic").is_err());
        assert_eq!(log.text().matches(FAILED).count(), 1, "{}", log.text());
    })
    .await;
}

/// Another node could run it, so this is no error of the model.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_expression_that_this_node_cannot_compile_has_its_own_error() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let definition = test.deploy(PARALLEL).await;
        let instance = test
            .node(patient())
            .await
            .started(definition, number("x", 1))
            .await;
        let expressions = ExprOptions {
            limits: agata_feel::Limits {
                max_source_len: 1,
                ..agata_feel::Limits::default()
            },
            ..ExprOptions::default()
        };
        let node = test
            .node_with(test.config.clone(), expressions, patient())
            .await;
        let task = test.tasks(instance).await["B"];
        for _ in 0..2 {
            let failed = node.commands.complete_user_task(task, none()).await;
            let Err(CommandError::NotCompiled(error)) = failed else {
                panic!("{failed:?}");
            };
            assert_eq!(error.element.as_deref(), Some("B"));
        }
        assert!(test.tasks(instance).await.contains_key("B"));
        let log = log.text();
        let line = log
            .lines()
            .find(|line| line.contains("this node cannot run"));
        let line = line.unwrap_or_else(|| panic!("{log}"));
        assert_eq!(log.matches("this node cannot run").count(), 1);
        assert!(
            line.contains(&definition.to_string()) && line.contains('B'),
            "{line}"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_shutdown_ends_waiting_commands_and_finishes_the_others() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
        let node = test.node(patient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        let instance = node.started(definition, none()).await;
        let holder = test.hold(instance).await;
        let commands = node.commands.clone();
        let waiting = tokio::spawn(async move { commands.cancel(instance).await });
        log.until(LOCKED).await;
        node.gate.set(true);
        let mut computing = Vec::new();
        for _ in 0..2 {
            let commands = node.commands.clone();
            computing.push(tokio::spawn(async move {
                commands.start(definition, Start::default()).await
            }));
        }
        node.gate.until_inside(2).await;

        let commands = node.commands.clone();
        let shutdown = tokio::spawn(async move { commands.shutdown().await });
        let stopped = waiting.await.expect("no panic");
        assert!(
            matches!(stopped, Err(CommandError::ShuttingDown)),
            "{stopped:?}"
        );
        let late = node.start(definition, none()).await;
        assert!(matches!(late, Err(CommandError::ShuttingDown)), "{late:?}");
        assert!(!shutdown.is_finished());
        node.gate.set(false);
        for start in computing {
            start.await.expect("no panic").expect("started");
        }
        shutdown.await.expect("no panic");
        node.commands.shutdown().await;
        drop(holder);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn wrong_settings_are_errors_at_the_start() {
    with_schema(async |config| {
        let engine = |commands, max_connections| {
            Engine::start(EngineConfig {
                database_url: config.database_url.clone(),
                schema: config.schema.clone(),
                max_connections,
                commands,
                ..EngineConfig::default()
            })
        };
        let slots = |slots| CommandOptions {
            database_slots: Some(slots),
            ..CommandOptions::default()
        };
        for (options, error) in [
            (slots(5), "5 database slots"),
            (slots(0), "at least one database slot"),
            (
                CommandOptions {
                    memory: 1000,
                    ..CommandOptions::default()
                },
                "bytes of memory",
            ),
        ] {
            let started = engine(options, 4).await.map(|_| ());
            let message = started.expect_err(error).to_string();
            assert!(message.contains(error), "{message}");
        }

        let engine = Engine::start(EngineConfig {
            database_url: config.database_url.clone(),
            schema: config.schema.clone(),
            max_connections: 1,
            computing_slots: Some(1),
            max_cached_memory: 0,
            commands: slots(1),
            ..EngineConfig::default()
        });
        let engine = engine.await.expect("one connection is enough");
        let new = deployment(vec![file("f.bpmn", document(&[("P", TWO_KINDS)]))]);
        let deployed = engine.deployments().deploy(new).await.expect("deployed");
        let definition = deployed.definitions[0].id;
        let commands = engine.commands();
        let started = commands.start(definition, Start::default()).await;
        let instance = started.expect("started").instance;
        commands.cancel(instance).await.expect("canceled");
        engine.shutdown().await;
        let late = commands.cancel(instance).await;
        assert!(matches!(late, Err(CommandError::ShuttingDown)));
        engine.pool().close().await;
    })
    .await;
}

/// The core has its limits, too, and a command that breaks one changes nothing.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_limits_of_the_core_apply() {
    with_test(async |test| {
        let options = CommandOptions {
            limits: CommandLimits {
                max_instance_variables: 1_000,
                ..CommandLimits::default()
            },
            ..patient()
        };
        let node = test.node(options).await;
        let definition = test.deploy(TWO_KINDS).await;
        let refused = node.start(definition, text("x", 2_000)).await;
        assert!(matches!(refused, Err(CommandError::Execution(_))));
        assert_eq!(test.instances().await, 0);
    })
    .await;
}
