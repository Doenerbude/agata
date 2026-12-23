//! Running commands against the database: slots, memory, waiting and lost
//! connections (ENG-1, NFR-3, ADR-0064).

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/models.rs"]
mod models;

use std::collections::BTreeMap;
use std::io::Write;
use std::str::FromStr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use agata_engine::core::{CommandLimits, Start};
use agata_engine::expr::ExprOptions;
use agata_engine::runtime::{
    CommandError, CommandOptions, Commands, Completed, ComputingSlots, Definitions, DeployError,
    DeploymentOptions, Deployments, LoadError, MAX_CACHED_MEMORY,
};
use agata_engine::variable::{Variable, VariableValue};
use agata_engine::{Clock, Engine, EngineConfig, SystemClock};
use agata_store_pg::{Pool, StoreConfig, connect, migrate};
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
    commands: Commands,
    gate: Arc<Gate>,
    slots: ComputingSlots,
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

    async fn node_with(
        &self,
        config: StoreConfig,
        expressions: ExprOptions,
        options: CommandOptions,
    ) -> TestNode {
        let pool = connect(&config).await.expect("a pool");
        let gate = Arc::new(Gate::default());
        let slots = ComputingSlots::new(2);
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
            commands,
            gate,
            slots,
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

    /// Nothing is lost: all slots, the whole budget and all connections are there.
    async fn check_free(&self, definition: Uuid) {
        self.gate.state.lock().expect("the gate").panics = false;
        self.gate.set(true);
        // With one connection, there is one database slot.
        let count = self.pool.options().get_max_connections().min(2);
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
            .complete_external_task(external, number("x", 2), none())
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
                .complete_external_task(gone, none(), none())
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

/// It writes nothing, and an error of the model changes nothing.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_without_a_wait_state_and_an_error_leave_nothing() {
    with_test(async |test| {
        let node = test.node(patient()).await;
        let short = test
            .deploy(r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/><bpmn:sequenceFlow id="f" sourceRef="S" targetRef="E"/>"#)
            .await;
        assert!(node.start(short, none()).await.expect("started").ended);
        assert_eq!(test.instances().await, 0);

        let definition = test.deploy(PARALLEL).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["B"];
        let failed = node.commands.complete_user_task(task, none()).await;
        let Err(CommandError::Execution(error)) = failed else {
            panic!("{failed:?}");
        };
        assert_eq!(error.element.as_deref(), Some("B"));
        assert_eq!(test.tasks(instance).await["B"], task);
        node.commands
            .complete_user_task(task, number("x", 1))
            .await
            .expect("completed");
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
        assert!(start.elapsed() >= impatient().max_wait);
        busy.check_free(definition).await;

        holder.close().await.expect("free");
        waiting.await.expect("no panic").expect("canceled");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn slow_commands_in_all_computing_slots_do_not_stop_reads() {
    with_test(async |test| {
        let node = test.node(impatient()).await;
        let definition = test.deploy(TWO_KINDS).await;
        node.started(definition, none()).await;
        node.gate.set(true);
        let slow: Vec<_> = (0..2)
            .map(|_| {
                let commands = node.commands.clone();
                tokio::spawn(async move { commands.start(definition, Start::default()).await })
            })
            .collect();
        node.gate.until_inside(2).await;
        let third = node.start(definition, none()).await;
        assert!(matches!(third, Err(CommandError::Busy)), "{third:?}");
        // As a health check does.
        sqlx::query("SELECT 1")
            .execute(&node.pool)
            .await
            .expect("an answer");
        node.gate.set(false);
        for start in slow {
            start
                .await
                .expect("no panic")
                .expect("computing is not waiting");
        }
        node.check_free(definition).await;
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

/// Each instance needs almost the whole budget.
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
            let instance = node.started(definition, text("x", 90_000)).await;
            tasks.push(test.tasks(instance).await["X"]);
            instances.push(instance);
        }
        let complete = |task| {
            let commands = node.commands.clone();
            tokio::spawn(async move { commands.complete_external_task(task, none(), none()).await })
        };
        node.gate.set(true);
        let first = complete(tasks[0]);
        node.gate.until_inside(1).await;
        let second = complete(tasks[1]);
        log.until(NO_ROOM).await;
        // It has given back its computing slot and its connection.
        let commands = node.commands.clone();
        let third = instances[2];
        let cancel = tokio::spawn(async move { commands.cancel(third).await });
        node.gate.until_inside(2).await;
        sqlx::query("SELECT 1")
            .execute(&node.pool)
            .await
            .expect("an answer");
        assert!(!second.is_finished());
        node.gate.set(false);
        assert!(cancel.await.expect("no panic").expect("canceled").ended);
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

/// Each start needs more than half of the budget for writing.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_large_starts_write_one_after_another() {
    with_test(async |test| {
        let node = test.node(small(PATIENT)).await;
        let definition = test.deploy(TWO_KINDS).await;
        let starts: Vec<_> = (0..12)
            .map(|_| {
                let commands = node.commands.clone();
                let start = Start {
                    variables: text("x", 60_000),
                    ..Start::default()
                };
                tokio::spawn(async move { commands.start(definition, start).await })
            })
            .collect();
        for start in starts {
            start.await.expect("no panic").expect("started");
        }
        assert_eq!(test.instances().await, 12);
        node.check_free(definition).await;
    })
    .await;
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
        let grown = commands.complete_external_task(task, text("y", 100_000), none());
        assert!(matches!(grown.await, Err(CommandError::TooLarge { .. })));
        assert_eq!(test.tasks(instance).await["X"], task);

        for shrinks in [true, false] {
            let instance = large.started(definition, text("x", 300_000)).await;
            let task = test.tasks(instance).await["X"];
            let more = commands.complete_external_task(task, text("y", 1_000), none());
            assert!(matches!(more.await, Err(CommandError::TooLarge { .. })));
            if shrinks {
                let less = commands.complete_external_task(task, text("x", 200_000), none());
                less.await.expect("smaller than before");
            }
            commands.cancel(instance).await.expect("canceled");
        }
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
            "UPDATE process_definition SET compiled_format = 1000",
        ] {
            let definition = test.deploy(TWO_KINDS).await;
            let instance = node.started(definition, none()).await;
            sqlx::query(damage)
                .execute(&test.pool)
                .await
                .expect("damaged");
            // Another node has not cached the definition.
            let other = test.node(small(PATIENT)).await;
            let done = other.commands.cancel(instance).await;
            assert!(done.expect(damage).ended);
            assert_eq!(test.instances().await, 0, "{damage}");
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
        let computing =
            tokio::spawn(
                async move { commands.complete_external_task(task, none(), none()).await },
            );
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
                .complete_external_task(task, none(), none())
                .await;
            assert!(matches!(lost, Err(CommandError::Lost)), "{lost:?}");
            let lost = node.start(definition, none()).await;
            assert!(matches!(lost, Err(CommandError::Lost)), "{lost:?}");
        }
        node.check_free(definition).await;
        assert!(test.is_free(instance).await, "the lock is gone, too");
        node.commands
            .complete_external_task(task, none(), none())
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

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_lost_connection_loses_nothing_else() {
    let (log, _guard) = Log::new();
    with_test(async |test| {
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
        let definition = test.deploy(TWO_KINDS).await;
        let starter = test.node(patient()).await;

        for (text, passes, unknown, stored) in [
            ("FOR UPDATE SKIP LOCKED", false, false, false),
            ("WITH new_instance", false, false, false),
            ("WITH new_instance", true, false, false),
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
            *cut.lock().expect("the cut") = Some(Cut { text, passes });
            let commands = &node.commands;
            let result = commands.complete_external_task(task, none(), none()).await;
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
            node.check_free(definition).await;

            // Also a start.
            let before = test.instances().await;
            if text != "FOR UPDATE SKIP LOCKED" {
                let node = test
                    .node_with(config.clone(), ExprOptions::default(), patient())
                    .await;
                *cut.lock().expect("the cut") = Some(Cut { text, passes });
                let result = node.start(definition, none()).await;
                assert_eq!(
                    matches!(result, Err(CommandError::UnknownResult)),
                    unknown,
                    "{case}"
                );
                assert_eq!(test.instances().await - before, i64::from(stored), "{case}");
            }
            node.pool.close().await;
        }

        // After the commit, the connection is idle.
        let node = test
            .node_with(config.clone(), ExprOptions::default(), patient())
            .await;
        node.started(definition, none()).await;
        sqlx::query(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE query LIKE '%FROM process_definition%' AND pid = ANY($1)",
        )
        .bind(pids(&node.pool).await)
        .execute(&test.pool)
        .await
        .expect("ended");
        node.started(definition, none()).await;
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
        let pid = sqlx::query_scalar("SELECT pg_backend_pid() -- FROM process_definition");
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
             CREATE TRIGGER fail BEFORE INSERT OR UPDATE ON process_instance
             FOR EACH ROW EXECUTE FUNCTION fail();
             ALTER SEQUENCE failures MINVALUE -100;",
        )
        .execute(&test.pool)
        .await
        .expect("a trigger");
        let fail = async |times: i64| {
            sqlx::query("SELECT setval('failures', $1, false)")
                .bind(-times)
                .execute(&test.pool)
                .await
                .expect("set");
        };
        fail(3).await;
        let instance = node.started(definition, none()).await;
        let task = test.tasks(instance).await["X"];
        let complete = || node.commands.complete_external_task(task, none(), none());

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
        let failed = node.commands.complete_user_task(task, none()).await;
        let Err(CommandError::NotCompiled(error)) = failed else {
            panic!("{failed:?}");
        };
        assert_eq!(error.element.as_deref(), Some("B"));
        assert!(test.tasks(instance).await.contains_key("B"));
        let log = log.text();
        let line = log
            .lines()
            .find(|line| line.contains("this node cannot run"));
        let line = line.unwrap_or_else(|| panic!("{log}"));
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

        let engine = engine(slots(1), 1).await.expect("one connection is enough");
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
