//! Storing and loading process instances (ENG-1, ADR-0064).

mod common;
#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/random.rs"]
mod random;

use std::collections::BTreeMap;

use agata_engine::core::{
    Command, CommandLimits, Definition, ElementInstance, Field, HistoryEvent, InstanceState, Kind,
    Outcome, RowChange, Start,
};
use agata_engine::runtime::{LockedInstance, RuntimeError, load, load_to_cancel, lock, store};
use agata_engine::variable::{MAX_STORED_DEPTH, Variable, VariableValue};
use agata_store_pg::{Pool, StoreConfig, connect, instance::DELETE, migrate};
use common::{INSTANCE, definition, flows, run, run_with};
use database::{with_options, with_schema};
use proptest::strategy::Strategy;
use random::{Checker, Reached, assert_reached, case, reach, run_case, run_structured, structured};
use sqlx::{AssertSqlSafe, PgConnection};
use uuid::Uuid;

const DEFINITION: Uuid = Uuid::from_u128(7);

/// Every table with rows of instances that run.
const RUNTIME: [&str; 8] = [
    "process_instance",
    "element_instance",
    "variable",
    "job",
    "external_task",
    "user_task",
    "event_subscription",
    "incident",
];

/// Runs a test with all tables and the row of one definition.
async fn with_store(test: impl AsyncFnOnce(Pool)) {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        // No test looks at a crash, and waiting for the disk takes most of the time.
        let config = StoreConfig {
            database_url: with_options(&config.database_url, "options[synchronous_commit]=off"),
            ..config
        };
        let pool = connect(&config).await.expect("a pool");
        sqlx::raw_sql(
            "INSERT INTO deployment (id, name) VALUES (gen_random_uuid(), 'd');
             INSERT INTO resource (id, deployment_id, name, content, sha256)
             SELECT gen_random_uuid(), id, 'r', '', '' FROM deployment;
             INSERT INTO process_definition
                 (id, key, version, deployment_id, resource_id, compiled, compiled_format)
             SELECT '00000000-0000-0000-0000-000000000007', 'P', 1, deployment_id, id, '', 1
             FROM resource;",
        )
        .execute(&pool)
        .await
        .expect("a definition");
        test(pool.clone()).await;
        pool.close().await;
    })
    .await;
}

async fn locked(connection: &mut PgConnection) -> LockedInstance {
    let instance = lock(connection, INSTANCE).await.expect("no error");
    instance.expect("a free instance")
}

/// Stores the outcome of a command, as a command does.
async fn commit(pool: &Pool, definition: &Definition, outcome: &Outcome) {
    let mut transaction = pool.begin().await.expect("a transaction");
    store(&mut transaction, DEFINITION, definition, outcome)
        .await
        .expect("stored");
    transaction.commit().await.expect("a commit");
}

async fn try_loaded(
    connection: &mut PgConnection,
    definition: &Definition,
) -> Result<InstanceState, RuntimeError> {
    let instance = locked(connection).await;
    load(connection, &instance, definition).await
}

/// What is stored, or the state after the end if there is no row.
async fn loaded(pool: &Pool, definition: &Definition) -> InstanceState {
    let mut transaction = pool.begin().await.expect("a transaction");
    let instance = lock(&mut transaction, INSTANCE).await.expect("no error");
    let Some(instance) = instance else {
        assert_eq!(rows(&mut transaction).await, [0; 8], "rows are left");
        return InstanceState::new(INSTANCE);
    };
    assert_eq!(instance.definition(), DEFINITION);
    let state = load(&mut transaction, &instance, definition)
        .await
        .expect("loaded");
    // Dropping it would free the lock only later.
    transaction.rollback().await.expect("a rollback");
    state
}

/// How many rows each table has.
async fn rows(connection: &mut PgConnection) -> [i64; 8] {
    let count = |table| format!("(SELECT count(*) FROM {table})");
    let counts: Vec<i64> = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT ARRAY[{}]",
        RUNTIME.map(count).join(", ")
    )))
    .fetch_one(connection)
    .await
    .expect("the numbers");
    counts.try_into().expect("one for each table")
}

/// An instance in the database, with the state that it should have.
struct Stored<'a> {
    pool: &'a Pool,
    definition: Definition,
    last: Outcome,
}

impl<'a> Stored<'a> {
    async fn start(pool: &'a Pool, definition: Definition, start: Start) -> Self {
        let state = InstanceState::new(INSTANCE);
        let last = run(&definition, state, Command::Start(start)).expect("it starts");
        commit(pool, &definition, &last).await;
        let stored = Self {
            pool,
            definition,
            last,
        };
        stored.check().await;
        stored
    }

    async fn check(&self) {
        let state = loaded(self.pool, &self.definition).await;
        assert_eq!(state, self.last.state);
    }

    /// Loads the instance, runs the command and stores the result.
    async fn run(&mut self, command: Command) {
        let state = loaded(self.pool, &self.definition).await;
        self.last = run(&self.definition, state, command).expect("it goes on");
        commit(self.pool, &self.definition, &self.last).await;
        self.check().await;
    }

    /// The first element instance at `element`, by its ID.
    fn waiting(&self, element: &str) -> (Uuid, &ElementInstance) {
        let idx = self.definition.process().by_id[element];
        let mut elements = self.last.state.elements.iter();
        let (id, instance) = elements.find(|(_, e)| e.element == idx).expect("it waits");
        (*id, instance)
    }

    /// Goes on at `element`, whatever it waits for.
    async fn go_on(&mut self, element: &str) {
        let (element_instance, waiting) = self.waiting(element);
        let variables = BTreeMap::new();
        let command = match waiting.kind {
            Kind::ExternalTask => Command::CompleteExternalTask {
                element_instance,
                variables,
                local_variables: BTreeMap::new(),
            },
            Kind::UserTask => Command::CompleteUserTask {
                element_instance,
                variables,
            },
            _ => Command::ContinueAsync { element_instance },
        };
        self.run(command).await;
    }
}

fn external_task(id: &str, attributes: &str) -> String {
    format!(
        r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="t" {attributes}/>"#
    )
}

fn user_task(id: &str, attributes: &str) -> String {
    format!(r#"<bpmn:userTask id="{id}" {attributes}/>"#)
}

fn process(elements: &str, pairs: &str) -> Definition {
    let flows = flows(pairs);
    definition(&format!(
        r#"<bpmn:startEvent id="S"/>{elements}<bpmn:endEvent id="E"/>{flows}"#
    ))
}

fn variable(value: VariableValue) -> Variable {
    let limits = agata_feel::Limits {
        max_value_depth: MAX_STORED_DEPTH,
        ..Default::default()
    };
    Variable::new(value, &limits).expect("a valid value")
}

// ---- Random processes ----

/// Stores each outcome and compares what is loaded then. `cancel` also tries a
/// `Cancel` after each of them, and rolls it back.
async fn replay(pool: &Pool, checker: &Checker, cancel: bool) -> Reached {
    let definition = &checker.definition;
    let mut reached = checker.reached.clone();
    for outcome in &checker.outcomes {
        commit(pool, definition, outcome).await;
        let state = loaded(pool, definition).await;
        assert!(state == outcome.state, "{state:?}, not {:?}", outcome.state);
        if !state.is_running() {
            continue;
        }
        for change in outcome.changes.elements.values() {
            if let RowChange::Update(_) = change {
                reached.add("changed join");
            }
        }
        if state.variables.keys().any(|(scope, _)| *scope != INSTANCE) {
            reached.add("variables of a task");
        }
        if !cancel {
            continue;
        }
        let mut transaction = pool.begin().await.expect("a transaction");
        let instance = locked(&mut transaction).await;
        let to_cancel = load_to_cancel(&mut transaction, &instance, definition)
            .await
            .expect("loaded");
        let nothing = CommandLimits {
            max_elements: 0,
            max_written: 0,
            max_waiting: 0,
            max_instance_variables: 0,
        };
        let canceled_from = |state| run_with(definition, state, Command::Cancel, &nothing);
        let canceled = canceled_from(to_cancel).expect("it ends");
        assert_eq!(
            canceled.history,
            canceled_from(state).expect("it ends").history
        );
        store(&mut transaction, DEFINITION, definition, &canceled)
            .await
            .expect("stored");
        assert_eq!(rows(&mut transaction).await, [0; 8], "rows are left");
        transaction.rollback().await.expect("a rollback");
        reached.add("canceled");
    }
    assert!(loaded(pool, definition).await == InstanceState::new(INSTANCE));
    reached
}

async fn replay_all<S: Strategy>(
    pool: &Pool,
    strategy: S,
    run: fn(&S::Value) -> Checker,
    cancel: bool,
) -> Reached {
    let handle = tokio::runtime::Handle::current();
    tokio::task::block_in_place(|| {
        reach(strategy, |case| {
            handle.block_on(replay(pool, &run(case), cancel))
        })
    })
}

/// The cases of `core_random.rs`, which cancels each instance at the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[ignore = "needs PostgreSQL"]
async fn random_instances_are_loaded_as_they_were_stored() {
    with_store(async |pool| {
        let least = [
            ("started", 500),
            ("went on", 1_500),
            ("ended by itself", 180),
            ("several rounds", 400),
            ("changed join", 70),
            ("variables of a task", 150),
            ("canceled", 1_800),
            ("boundary before the start", 70),
            ("boundary at a join", 150),
            ("stuck", 70),
            ("terminate", 120),
        ];
        assert_reached(&replay_all(&pool, case(), run_case, true).await, &least);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[ignore = "needs PostgreSQL"]
async fn structured_instances_are_loaded_as_they_were_stored() {
    with_store(async |pool| {
        let least = [
            ("ended by itself", 1_000),
            ("three wait", 1_000),
            ("join completed", 400),
        ];
        assert_reached(
            &replay_all(&pool, structured(), run_structured, false).await,
            &least,
        );
    })
    .await;
}

// ---- Rows ----

/// The rounds and the order of arrivals are in the rows as text.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn rounds_of_a_join_keep_the_order_of_their_arrivals() {
    with_store(async |pool| {
        let tasks = ["A", "B", "C"].map(|id| external_task(id, "")).concat();
        let join = r#"<bpmn:parallelGateway id="J"/><bpmn:userTask id="D"/>"#;
        // Every task delivers twice on its flow to the join: f6 to f8.
        let pairs = "S>A S>A S>B S>B S>C S>C A>J B>J C>J J>D D>E";
        let definition = process(&format!("{tasks}{join}"), pairs);
        let mut instance = Stored::start(&pool, definition, Start::default()).await;
        let arrivals = async || -> Vec<Vec<String>> {
            sqlx::query_scalar(
                "SELECT join_arrivals FROM element_instance WHERE kind = 'join'
                 ORDER BY cardinality(join_arrivals) DESC, id",
            )
            .fetch_all(&pool)
            .await
            .expect("the arrivals")
        };
        for (task, expected) in [
            ("C", vec![vec!["f8"]]),
            ("A", vec![vec!["f8", "f6"]]),
            ("A", vec![vec!["f8", "f6"], vec!["f6"]]),
            ("C", vec![vec!["f8", "f6"], vec!["f6", "f8"]]),
            ("B", vec![vec!["f6", "f8"]]),
            ("B", vec![]),
        ] {
            instance.go_on(task).await;
            assert_eq!(arrivals().await, expected, "after {task}");
        }
        instance.go_on("D").await;
        instance.go_on("D").await;
        assert!(!instance.last.state.is_running());
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn boundaries_keep_their_flow() {
    with_store(async |pool| {
        let elements = format!(
            r#"<bpmn:startEvent id="S" camunda:asyncBefore="true"/>{}<bpmn:task id="B" camunda:asyncAfter="true"/>"#,
            external_task("A", r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#),
        );
        let definition = definition(&format!("{elements}{}", flows("S>A A>B")));
        let mut instance = Stored::start(&pool, definition, Start::default()).await;
        let row = async || -> (String, String, String, Option<String>) {
            sqlx::query_as("SELECT element_id, element_type, kind, flow_id FROM element_instance")
                .fetch_one(&pool)
                .await
                .expect("one row")
        };
        let expect = |element: &str, of_type: &str, kind: &str, flow: Option<&str>| {
            (element.into(), of_type.into(), kind.into(), flow.map(str::to_owned))
        };
        assert_eq!(row().await, expect("S", "startEvent", "async_before", None));
        instance.go_on("S").await;
        assert_eq!(row().await, expect("A", "serviceTask", "async_before", Some("f0")));
        instance.go_on("A").await;
        assert_eq!(row().await, expect("A", "serviceTask", "external_task", None));
        instance.go_on("A").await;
        assert_eq!(row().await, expect("A", "serviceTask", "async_after", Some("f1")));
        instance.go_on("A").await;
        assert_eq!(row().await, expect("B", "task", "async_after", None));
        instance.go_on("B").await;
        assert!(!instance.last.state.is_running());
    })
    .await;
}

type Row = serde_json::Value;

/// All columns of the rows of a table, by element. Times are in UTC.
async fn table(pool: &Pool, table: &str) -> Vec<Row> {
    let mut connection = pool.acquire().await.expect("a connection");
    sqlx::query("SET TIME ZONE 'UTC'")
        .execute(&mut *connection)
        .await
        .expect("UTC");
    sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT to_jsonb(t) FROM {table} t ORDER BY element_id"
    )))
    .fetch_all(&mut *connection)
    .await
    .expect("the rows")
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn tasks_have_all_their_fields() {
    with_store(async |pool| {
        let elements = [
            external_task("A", r#"camunda:taskPriority="7""#),
            external_task("B", r#"camunda:taskPriority="= null""#),
            user_task(
                "C",
                r#"camunda:assignee="ann" camunda:candidateUsers="b,&#34;,a" camunda:candidateGroups="{x},y" camunda:dueDate="2026-02-03T04:05:06.123456+01:00" camunda:followUpDate="2026-02-01T00:00:00Z" camunda:priority="9" camunda:formKey="key""#,
            ),
            user_task("D", r#"camunda:formRef="form" camunda:formRefBinding="version" camunda:formRefVersion="3""#),
            user_task("E1", r#"camunda:formRef="form" camunda:formRefBinding="latest""#),
            user_task("F", r#"camunda:formRef="form" camunda:formRefBinding="deployment""#),
            user_task("G", r#"camunda:assignee="= null" camunda:candidateUsers="= []" camunda:dueDate="= null""#),
        ]
        .concat();
        let definition = process(&elements, "S>A S>B S>C S>D S>E1 S>F S>G");
        let start = Start {
            business_key: Some("order 1".into()),
            start_user: Some("ann".into()),
            variables: BTreeMap::new(),
        };
        let mut instance = Stored::start(&pool, definition, start).await;
        let changes = &instance.last.changes;
        let not_set = |id| match &changes.user_tasks[&id] {
            RowChange::Insert(task) => task.not_set.clone(),
            _ => panic!("a new task"),
        };
        assert_eq!(
            not_set(instance.waiting("G").0),
            [Field::DueDate, Field::Assignee, Field::CandidateUsers]
        );

        let (key, user): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT business_key, start_user FROM process_instance")
                .fetch_one(&pool)
                .await
                .expect("the instance");
        assert_eq!((key.as_deref(), user.as_deref()), (Some("order 1"), Some("ann")));

        let external = |element: &str, priority: i32, not_set: Row| {
            serde_json::json!({
                "id": instance.waiting(element).0, "topic": "t", "process_instance_id": INSTANCE,
                "element_id": element, "definition_id": DEFINITION, "definition_key": "P",
                "business_key": "order 1", "tenant_id": null, "priority": priority,
                "retries": null, "worker_id": null, "lock_expires_at": null, "suspended": false,
                "error_message": null, "error_details": null, "traceparent": null,
                "created_at": "2026-01-15T12:00:00+00:00", "not_set": not_set,
            })
        };
        assert_eq!(
            table(&pool, "external_task").await,
            [external("A", 7, [""; 0].into()), external("B", 0, ["priority"].into())]
        );
        let user = |element: &str, fields: Row| {
            let mut row = serde_json::json!({
                "id": instance.waiting(element).0, "process_instance_id": INSTANCE,
                "element_id": element, "definition_id": DEFINITION, "name": null,
                "description": null, "tenant_id": null, "assignee": null, "owner": null,
                "candidate_users": [], "candidate_groups": [], "delegation_state": null,
                "priority": 50, "due_at": null, "follow_up_at": null, "form_key": null,
                "form_definition_id": null, "revision": 1,
                "created_at": "2026-01-15T12:00:00+00:00", "not_set": [], "form_ref": null,
                "form_binding": null, "form_version": null, "form_version_tag": null,
            });
            for (name, value) in fields.as_object().expect("fields") {
                row[name] = value.clone();
            }
            row
        };
        assert_eq!(
            table(&pool, "user_task").await,
            [
                user("C", serde_json::json!({
                    "assignee": "ann", "candidate_users": ["b", "\"", "a"],
                    "candidate_groups": ["{x}", "y"],
                    "due_at": "2026-02-03T03:05:06.123456+00:00",
                    "follow_up_at": "2026-02-01T00:00:00+00:00", "priority": 9, "form_key": "key",
                })),
                user("D", serde_json::json!({
                    "form_ref": "form", "form_binding": "version", "form_version": 3,
                })),
                user("E1", serde_json::json!({"form_ref": "form", "form_binding": "latest"})),
                user("F", serde_json::json!({"form_ref": "form", "form_binding": "deployment"})),
                user("G", serde_json::json!({
                    "not_set": ["due_date", "assignee", "candidate_users"],
                })),
            ]
        );
        for element in ["A", "B", "C", "D", "E1", "F", "G"] {
            instance.go_on(element).await;
        }
        assert!(!instance.last.state.is_running());
    })
    .await;
}

/// The columns that the core does not read.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_instance_row_follows_its_variables() {
    with_store(async |pool| {
        let tasks = ["A", "B"].map(|id| external_task(id, "")).concat();
        let join = r#"<bpmn:parallelGateway id="J"/>"#;
        let definition = process(&format!("{tasks}{join}"), "S>A S>B A>J B>J B>J J>E");
        let text = |text: &str| variable(VariableValue::String(text.into()));
        let start = Start {
            variables: [("v".into(), text("\u{1}")), ("w".into(), text("ab"))].into(),
            ..Start::default()
        };
        let mut instance = Stored::start(&pool, definition, start).await;
        let row = async || -> (i32, bool, i64, i64) {
            sqlx::query_as(
                "SELECT revision, stuck, variables_size, variables_json_size FROM process_instance",
            )
            .fetch_one(&pool)
            .await
            .expect("the instance")
        };
        let sums = async || -> (i64, i64, i64) {
            sqlx::query_as(
                "SELECT sum(size)::bigint, sum(json_size)::bigint,
                        sum(octet_length(value::text))::bigint FROM variable",
            )
            .fetch_one(&pool)
            .await
            .expect("the sums")
        };
        assert_eq!(row().await, (1, false, 130, 12));
        assert_eq!(sums().await, (130, 12, 12));

        let element_instance = instance.waiting("A").0;
        let complete = Command::CompleteExternalTask {
            element_instance,
            variables: [("v".into(), text("abcd"))].into(),
            local_variables: BTreeMap::new(),
        };
        instance.run(complete).await;
        assert_eq!(row().await, (2, false, 130, 10));
        assert_eq!(sums().await, (130, 10, 10));
        let revisions: Vec<(String, i32)> =
            sqlx::query_as("SELECT name, revision FROM variable ORDER BY name")
                .fetch_all(&pool)
                .await
                .expect("the variables");
        assert_eq!(revisions, [("v".into(), 2), ("w".into(), 1)]);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_that_can_never_go_on_is_marked() {
    with_store(async |pool| {
        // Nothing leads to B.
        let elements = r#"<bpmn:task id="B"/><bpmn:parallelGateway id="J"/>"#;
        let definition = process(elements, "S>J B>J J>E");
        let instance = Stored::start(&pool, definition, Start::default()).await;
        assert!(instance.last.stuck.is_some());
        let stuck: bool = sqlx::query_scalar("SELECT stuck FROM process_instance")
            .fetch_one(&pool)
            .await
            .expect("the instance");
        assert!(stuck);
    })
    .await;
}

/// Also rows that only later features write. Another instance keeps its rows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_that_ends_leaves_no_row() {
    with_store(async |pool| {
        let elements = format!("{}{}", external_task("A", ""), user_task("B", ""));
        let start = || Start {
            variables: [("v".into(), variable(VariableValue::Null))].into(),
            ..Start::default()
        };
        // Everything in one command.
        let through = process(r#"<bpmn:task id="T"/>"#, "S>T T>E");
        Stored::start(&pool, through, start()).await;

        for cancel in [false, true] {
            let definition = process(&elements, "S>A S>B");
            let mut instance = Stored::start(&pool, definition, start()).await;
            sqlx::raw_sql(
                "INSERT INTO job (id, kind, process_instance_id)
                 SELECT gen_random_uuid(), 'async', id FROM process_instance;
                 INSERT INTO job (id, kind) VALUES (gen_random_uuid(), 'batch');
                 INSERT INTO event_subscription (id, kind, name, process_instance_id, element_id, definition_id)
                 SELECT gen_random_uuid(), 'message', 'm', id, 'A', definition_id FROM process_instance;
                 INSERT INTO incident (id, type, process_instance_id, root_instance_id, definition_id)
                 SELECT gen_random_uuid(), 'failed_job', id, id, definition_id FROM process_instance;",
            )
            .execute(&pool)
            .await
            .expect("other rows");
            let mut connection = pool.acquire().await.expect("a connection");
            assert_eq!(rows(&mut connection).await, [1, 2, 1, 2, 1, 1, 1, 1]);
            if cancel {
                let command = Command::Cancel;
                let state = instance.last.state.clone();
                let ended = run(&instance.definition, state, command).expect("it ends");
                commit(&pool, &instance.definition, &ended).await;
            } else {
                // The job of nothing is not a row of the instance.
                sqlx::query("DELETE FROM job WHERE process_instance_id IS NULL")
                    .execute(&pool)
                    .await
                    .expect("deleted");
                instance.go_on("A").await;
                instance.go_on("B").await;
                sqlx::query("INSERT INTO job (id, kind) VALUES (gen_random_uuid(), 'batch')")
                    .execute(&pool)
                    .await
                    .expect("a job");
            }
            assert_eq!(rows(&mut connection).await, [0, 0, 0, 1, 0, 0, 0, 0]);
            sqlx::query("DELETE FROM job").execute(&pool).await.expect("deleted");
        }
    })
    .await;
}

// ---- Locks ----

/// ADR-0064 points 2 and 3.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_locked_instance_is_not_waited_for_and_then_loaded_as_it_is() {
    with_store(async |pool| {
        let definition = process(&external_task("A", ""), "S>A");
        let start = Start {
            variables: [("v".into(), variable(VariableValue::Integer(1)))].into(),
            ..Start::default()
        };
        let instance = Stored::start(&pool, definition, start).await;
        let mut first = pool.begin().await.expect("a transaction");
        let mut second = pool.begin().await.expect("a transaction");
        locked(&mut first).await;
        assert!(
            lock(&mut second, INSTANCE)
                .await
                .expect("no error")
                .is_none()
        );
        assert!(
            lock(&mut second, DEFINITION)
                .await
                .expect("no error")
                .is_none()
        );

        sqlx::query("UPDATE variable SET value = '2'")
            .execute(&mut *first)
            .await
            .expect("changed");
        first.commit().await.expect("a commit");
        let state = try_loaded(&mut second, &instance.definition)
            .await
            .expect("loaded");
        let expected = variable(VariableValue::Integer(2));
        assert!(state.variables[&(INSTANCE, "v".into())] == expected);
    })
    .await;
}

/// Somebody has deleted rows without the lock.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_row_that_is_missing_is_an_error() {
    with_store(async |pool| {
        let definition = process(
            &format!("{}{}", external_task("A", ""), user_task("B", "")),
            "S>A S>B",
        );
        let start = Start {
            variables: [("v".into(), variable(VariableValue::Null))].into(),
            ..Start::default()
        };
        let instance = Stored::start(&pool, definition, start).await;
        let state = instance.last.state.clone();
        let complete = Command::CompleteExternalTask {
            element_instance: instance.waiting("A").0,
            variables: [("v".into(), variable(VariableValue::Bool(true)))].into(),
            local_variables: BTreeMap::new(),
        };
        let next = run(&instance.definition, state.clone(), complete).expect("it goes on");
        let canceled = run(&instance.definition, state, Command::Cancel).expect("it ends");
        for (table, outcome) in [
            ("process_instance", &next),
            ("element_instance", &next),
            ("external_task", &next),
            ("variable", &next),
            ("process_instance", &canceled),
        ] {
            let mut transaction = pool.begin().await.expect("a transaction");
            sqlx::query(AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *transaction)
                .await
                .expect("deleted");
            let result = store(&mut transaction, DEFINITION, &instance.definition, outcome).await;
            assert!(
                matches!(
                    &result,
                    Err(RuntimeError::Store(
                        agata_store_pg::StoreError::RowsMissing(INSTANCE)
                    ))
                ),
                "{table}: {result:?}"
            );
        }
    })
    .await;
}

// ---- Damaged rows ----

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn damaged_rows_are_errors_that_name_the_damage() {
    with_store(async |pool| {
        let elements = format!(
            r#"{}{}{}<bpmn:task id="W" camunda:asyncBefore="true"/><bpmn:task id="Y" camunda:asyncAfter="true"/><bpmn:parallelGateway id="J"/><bpmn:task id="T"/>"#,
            external_task("A", ""),
            user_task("B", ""),
            user_task("C", ""),
        );
        // At the join: f4 has arrived, f5 and f6 are missing.
        let pairs = "S>W S>Y S>B S>T T>J A>J B>J J>E S>A Y>E S>C";
        let start = Start {
            variables: [("v".into(), variable(VariableValue::String("secret".into())))].into(),
            ..Start::default()
        };
        let instance = Stored::start(&pool, process(&elements, pairs), start).await;
        let definition = &instance.definition;
        for (sql, expected, can_be_canceled) in [
            ("UPDATE element_instance SET element_id = E'no\\u200bne' WHERE kind = 'user_task'", "unknown element 'no\\u{200B}ne'", false),
            ("UPDATE element_instance SET kind = 'timer' WHERE kind = 'join'", "unknown kind 'timer'", false),
            ("UPDATE element_instance SET flow_id = 'f99' WHERE kind = 'async_before'", "unknown flow 'f99'", false),
            ("UPDATE element_instance SET join_arrivals = '{f5,f77}' WHERE kind = 'join'", "unknown flow 'f77'", false),
            ("UPDATE element_instance SET element_type = 'task' WHERE kind = 'join'", "'J' has the type 'task'", true),
            ("UPDATE element_instance SET flow_id = NULL WHERE kind = 'async_before'", "'W' cannot wait as 'async_before'", true),
            ("UPDATE element_instance SET flow_id = 'f1' WHERE kind = 'async_before'", "'W' cannot wait as 'async_before'", true),
            ("UPDATE element_instance SET flow_id = NULL WHERE kind = 'async_after'", "'Y' cannot wait as 'async_after'", true),
            ("UPDATE element_instance SET flow_id = 'f1' WHERE kind = 'async_after'", "'Y' cannot wait as 'async_after'", true),
            ("UPDATE element_instance SET kind = 'async_before', flow_id = 'f8' WHERE element_id = 'A'", "'A' cannot wait as 'async_before'", true),
            ("UPDATE element_instance SET kind = 'user_task' WHERE element_id = 'A'", "'A' cannot wait as 'user_task'", true),
            ("UPDATE element_instance SET kind = 'external_task' WHERE element_id = 'B'", "'B' cannot wait as 'external_task'", true),
            ("UPDATE element_instance SET join_arrivals = NULL WHERE kind = 'join'", "at the join 'J' do not fit", true),
            ("UPDATE element_instance SET join_arrivals = '{}' WHERE kind = 'join'", "at the join 'J' do not fit", true),
            ("UPDATE element_instance SET join_arrivals = '{NULL}' WHERE kind = 'join'", "at the join 'J' do not fit", true),
            ("UPDATE element_instance SET join_arrivals = '{f4,f4}' WHERE kind = 'join'", "at the join 'J' do not fit", true),
            ("UPDATE element_instance SET join_arrivals = '{f0}' WHERE kind = 'join'", "at the join 'J' do not fit", true),
            ("UPDATE element_instance SET join_arrivals = '{f4,f5,f6}' WHERE kind = 'join'", "at the join 'J' do not fit", true),
            ("UPDATE element_instance SET kind = 'join', join_arrivals = '{f4}' WHERE element_id = 'A'", "at the join 'A' do not fit", true),
            ("UPDATE element_instance SET parent_id = id WHERE element_id = 'A'", "unknown scope", true),
            ("UPDATE variable SET type = 'blob'", "variable 'v' cannot be read: the type is unknown", true),
            ("UPDATE variable SET type = 'number'", "variable 'v' cannot be read: not the stored form", true),
            ("UPDATE variable SET value = NULL", "variable 'v' cannot be read: the field 'value' is missing", true),
            ("UPDATE variable SET value = '{\"a\": 1}', type = 'json'", "variable 'v' cannot be read", true),
            ("UPDATE variable SET scope_id = gen_random_uuid()", "the variable 'v' belongs to an unknown scope", true),
            ("UPDATE process_instance SET variables_json_size = 7", "larger than recorded", true),
            ("UPDATE process_instance SET variables_size = -1", "larger than recorded", true),
            ("DELETE FROM element_instance", "nothing waits", false),
        ] {
            let mut transaction = pool.begin().await.expect("a transaction");
            sqlx::query(sql).execute(&mut *transaction).await.expect(sql);
            let error = try_loaded(&mut transaction, definition).await.expect_err(sql);
            let message = error.to_string();
            assert!(matches!(error, RuntimeError::Damaged { instance: INSTANCE, .. }), "{sql}");
            assert!(message.contains(expected), "{sql}: {message}");
            assert!(!message.contains("secret"), "{message}");

            // The connection still works, and the instance can go away.
            let locked = locked(&mut transaction).await;
            let state = load_to_cancel(&mut transaction, &locked, definition).await;
            assert_eq!(state.is_ok(), can_be_canceled, "{sql}");
            if let Ok(state) = state {
                let ended = run(definition, state, Command::Cancel).expect("it ends");
                store(&mut transaction, DEFINITION, definition, &ended).await.expect(sql);
                assert_eq!(rows(&mut transaction).await, [0; 8]);
            }
            transaction.rollback().await.expect("a rollback");
        }
        instance.check().await;
    })
    .await;
}

/// A variable that is deeper than the limit of this node can be loaded and
/// written again, and does not stop a `Cancel`.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_limit_for_depth_of_the_node_does_not_matter() {
    with_store(async |pool| {
        let deepest = (0..MAX_STORED_DEPTH).fold(VariableValue::Null, |inner, _| {
            VariableValue::List(vec![inner])
        });
        let start = Start {
            variables: [("deep".into(), variable(deepest))].into(),
            ..Start::default()
        };
        let definition = process(&external_task("A", ""), "S>A A>A");
        assert!(definition.options().limits.max_value_depth < MAX_STORED_DEPTH);
        let mut instance = Stored::start(&pool, definition, start).await;
        instance.go_on("A").await;
        assert_eq!(instance.last.state.variables.len(), 1);
        instance.run(Command::Cancel).await;
        let canceled = |e: &&HistoryEvent| matches!(e, HistoryEvent::ElementCanceled { .. });
        assert_eq!(instance.last.history.iter().filter(canceled).count(), 1);
    })
    .await;
}

// ---- Indexes ----

/// 100,000 other instances, with a row in every table, and one with 10,000
/// elements that wait.
const MANY: &str = "
    INSERT INTO process_instance
        (id, definition_id, root_instance_id, state, stuck, variables_size, variables_json_size)
    SELECT id, '00000000-0000-0000-0000-000000000007', id, 'active', false, 0, 0
    FROM (SELECT gen_random_uuid() AS id FROM generate_series(1, 100000)
          UNION ALL SELECT '00000000-0000-0001-0000-000000000000') i;
    INSERT INTO element_instance (id, process_instance_id, element_id, element_type, kind)
    SELECT gen_random_uuid(), id, 'A', 'userTask', 'user_task' FROM process_instance
    CROSS JOIN LATERAL generate_series(
        1, CASE WHEN id = '00000000-0000-0001-0000-000000000000' THEN 10000 ELSE 1 END);
    INSERT INTO user_task (id, process_instance_id, element_id, definition_id, not_set)
    SELECT id, process_instance_id, 'A', process_instance_id, '{}' FROM element_instance;
    INSERT INTO external_task
        (id, process_instance_id, element_id, definition_id, definition_key, topic, not_set)
    SELECT id, process_instance_id, 'A', process_instance_id, 'P', 't', '{}' FROM element_instance;
    INSERT INTO variable (id, process_instance_id, scope_id, name, type, size, json_size)
    SELECT id, process_instance_id, id, 'v', 'null', 65, 4 FROM element_instance;
    INSERT INTO job (id, process_instance_id, kind)
    SELECT id, process_instance_id, 'async' FROM element_instance;
    INSERT INTO event_subscription (id, process_instance_id, kind, name, element_id, definition_id)
    SELECT id, process_instance_id, 'message', 'm', 'A', process_instance_id FROM element_instance;
    INSERT INTO incident (id, process_instance_id, root_instance_id, type, definition_id)
    SELECT id, process_instance_id, process_instance_id, 'failed_job', process_instance_id
    FROM element_instance;
    ANALYZE;";

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn canceling_a_large_instance_uses_an_index_for_every_table() {
    with_store(async |pool| {
        let definition = process(&user_task("A", ""), "S>A");
        let mut connection = pool.acquire().await.expect("a connection");
        // Each table is filled by one statement, which can take longer than 30 s
        // on a slow machine.
        sqlx::raw_sql("SET statement_timeout = 0")
            .execute(&mut *connection)
            .await
            .expect("no time limit");
        sqlx::raw_sql(MANY)
            .execute(&mut *connection)
            .await
            .expect("many rows");

        // The deletes of the foreign keys are no part of this plan.
        let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!("EXPLAIN {DELETE}")))
            .bind(INSTANCE)
            .fetch_all(&mut *connection)
            .await
            .expect("a plan");
        let plan = plan.join("\n");
        assert!(
            plan.contains("Index") && !plan.contains("Seq Scan"),
            "{plan}"
        );

        let mut transaction = pool.begin().await.expect("a transaction");
        let instance = locked(&mut transaction).await;
        let state = load_to_cancel(&mut transaction, &instance, &definition)
            .await
            .expect("loaded");
        assert_eq!(state.elements.len(), 10_000);
        let ended = run(&definition, state, Command::Cancel).expect("it ends");
        let begin = std::time::Instant::now();
        store(&mut transaction, DEFINITION, &definition, &ended)
            .await
            .expect("stored");
        println!("deleted in {:?}", begin.elapsed());
        // What this transaction has done, also for the foreign keys.
        let scans: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT relname::text, seq_scan, idx_scan, n_tup_del FROM pg_stat_xact_user_tables
             WHERE schemaname = current_schema() AND relname = ANY($1) ORDER BY relname",
        )
        .bind(RUNTIME.as_slice())
        .fetch_all(&mut *transaction)
        .await
        .expect("the statistics");
        assert_eq!(scans.len(), RUNTIME.len());
        for (table, sequential, by_index, deleted) in scans {
            println!("{table}: {sequential} sequential, {by_index} by index, {deleted} deleted");
            assert_eq!(sequential, 0, "{table}");
            assert!(by_index > 0, "{table}");
            let expected = if table == "process_instance" {
                1
            } else {
                10_000
            };
            assert_eq!(deleted, expected, "{table}");
        }
    })
    .await;
}
