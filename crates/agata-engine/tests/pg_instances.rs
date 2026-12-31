//! Storing and loading process instances (ENG-1, ADR-0064).

mod common;
#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/random.rs"]
mod random;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Duration;

use agata_engine::core::{
    Changes, Command, Ctx, Definition, Direction, ElementInstance, Field, Form, FormBinding,
    HistoryEvent, InstanceState, Kind, Outcome, RowChange, Start,
};
use agata_engine::runtime::{
    LockedInstance, RuntimeError, ToCancel, keep_stored, load, load_to_cancel, lock, store,
};
use agata_engine::variable::{MAX_STORED_DEPTH, Variable, VariableValue};
use agata_store_pg::{
    Pool, StoreConfig, StoreError, begin, connect,
    instance::{self, END, Shape, Step, Steps, Write, write, write_all_parts},
    migrate,
};
use common::{INSTANCE, OnceClock, cancel_part, definition, flows, run, run_with};
use database::{with_options, with_schema};
use proptest::strategy::Strategy;
use random::{
    Checker, NOTHING, Reached, assert_reached, case, nested_case, reach_in, run_case,
    run_structured, structured,
};
use sqlx::{Acquire, AssertSqlSafe, PgConnection, PgTransaction};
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

/// Every table of the history that a command writes.
const HISTORY: [&str; 4] = [
    "hist_process_instance",
    "hist_element_instance",
    "hist_variable",
    "hist_warning",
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
             SELECT '00000000-0000-0000-0000-000000000007', 'P', 1, deployment_id, id, '', 2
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

async fn locked(transaction: &mut PgTransaction<'_>) -> LockedInstance {
    let instance = lock(transaction, INSTANCE).await.expect("no error");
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
    transaction: &mut PgTransaction<'_>,
    definition: &Definition,
) -> Result<InstanceState, RuntimeError> {
    let instance = locked(transaction).await;
    load(transaction, &instance, definition).await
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

/// Cancels under limits that allow nothing.
fn canceled(definition: &Definition, instance: ToCancel) -> Outcome {
    let ctx = Ctx {
        clock: &OnceClock::new(),
        new_id: &|| panic!("nothing new"),
        limits: &NOTHING,
    };
    instance.cancel(definition, &ctx).expect("it ends")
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
            Kind::Timer => Command::FireTimer {
                element_instance,
                due: None,
            },
            Kind::Message => Command::ReceiveMessage {
                element_instance,
                variables,
                local_variables: BTreeMap::new(),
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

/// It fires in an hour.
fn boundary_timer(id: &str, activity: &str) -> String {
    format!(
        r#"<bpmn:boundaryEvent id="{id}" attachedToRef="{activity}"><bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:boundaryEvent>"#
    )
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

/// The history as the outcomes tell it, to compare with the rows.
#[derive(Clone, Default)]
struct Told {
    /// The element, whether a later command has ended it, and how.
    elements: BTreeMap<Uuid, (String, bool, &'static str)>,
    /// The element instance, its element, the source, the name and the message.
    warnings: Vec<(Uuid, String, String, String, Option<String>)>,
}

impl Told {
    fn add(&mut self, definition: &Definition, outcome: &Outcome) {
        let process = definition.process();
        let field = |field: &Field| match field {
            Field::Priority => "priority".to_owned(),
            Field::Assignee => "assignee".to_owned(),
            Field::RetryCycle => "retry_cycle".to_owned(),
            other => panic!("no model has a warning for {other}"),
        };
        let mut started = Vec::new();
        for event in &outcome.history {
            let (id, source, name, warnings) = match event {
                HistoryEvent::ElementStarted { id, element, .. } => {
                    let element = process.element(*element).id.clone();
                    self.elements.insert(*id, (element, false, "active"));
                    started.push(*id);
                    continue;
                }
                HistoryEvent::ElementEnded { id } | HistoryEvent::ElementCanceled { id } => {
                    let element = self.elements.get_mut(id).expect("it has started");
                    assert_eq!(element.2, "active", "it ends twice");
                    let is_canceled = matches!(event, HistoryEvent::ElementCanceled { .. });
                    element.1 = !started.contains(id);
                    element.2 = if is_canceled { "canceled" } else { "completed" };
                    continue;
                }
                HistoryEvent::ConditionWarnings { id, flow, warnings } => {
                    (id, "condition", process.flow(*flow).id.clone(), warnings)
                }
                HistoryEvent::MappingWarnings {
                    id,
                    direction,
                    parameter,
                    warnings,
                    ..
                } => {
                    let source = match direction {
                        Direction::Input => "input",
                        Direction::Output => "output",
                    };
                    (id, source, parameter.clone(), warnings)
                }
                HistoryEvent::FieldWarnings {
                    id,
                    field: of,
                    warnings,
                    ..
                } => (id, "field", field(of), warnings),
                HistoryEvent::FieldNotSet {
                    id,
                    element,
                    field: of,
                } => {
                    let element = process.element(*element).id.clone();
                    let source = "field_not_set".to_owned();
                    self.warnings.push((*id, element, source, field(of), None));
                    continue;
                }
                _ => continue,
            };
            for warning in warnings {
                self.warnings.push((
                    *id,
                    self.elements[id].0.clone(),
                    source.to_owned(),
                    name.clone(),
                    Some(warning.message.clone()),
                ));
            }
        }
    }

    /// Compares the rows of the history with what was told. `outcome` is the last
    /// one, with all final variables.
    async fn check(
        &self,
        connection: &mut PgConnection,
        definition: &Definition,
        outcome: &Outcome,
        reached: &mut Reached,
    ) {
        let end = outcome.end.as_ref();
        let instance: (String, Option<String>, bool, i32) = sqlx::query_as(
            "SELECT state, end_element_id, ended_at IS NOT DISTINCT FROM $2, definition_version
             FROM hist_process_instance WHERE id = $1",
        )
        .bind(INSTANCE)
        .bind(end.map(|_| agata_store_pg::timestamptz(outcome.at)))
        .fetch_one(&mut *connection)
        .await
        .expect("the instance");
        let state = match end {
            None => "active",
            Some(end) if end.canceled => "terminated",
            Some(_) => "completed",
        };
        let element = end.and_then(|end| end.element);
        let element = element.map(|idx| definition.process().element(idx).id.clone());
        assert_eq!(instance, (state.to_owned(), element, true, 1));

        let rows: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
            "SELECT id, element_id, state, (ended_at IS NULL) = (state = 'active')
             FROM hist_element_instance WHERE process_instance_id = $1 ORDER BY id",
        )
        .bind(INSTANCE)
        .fetch_all(&mut *connection)
        .await
        .expect("the elements");
        let told = self.elements.iter();
        let told: Vec<_> = told
            .map(|(id, (element, _, state))| (*id, element.clone(), (*state).to_owned(), true))
            .collect();
        assert_eq!(rows, told);

        let rows: Vec<(Uuid, String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT element_instance_id, element_id, source, name, message
             FROM hist_warning WHERE process_instance_id = $1",
        )
        .bind(INSTANCE)
        .fetch_all(&mut *connection)
        .await
        .expect("the warnings");
        let sorted = |mut rows: Vec<_>| {
            rows.sort();
            rows
        };
        assert_eq!(sorted(rows), sorted(self.warnings.clone()));

        // The spaces and the order of keys are up to PostgreSQL.
        let rows: Vec<(String, String, Row, i64)> = sqlx::query_as(
            "SELECT name, type, value, size FROM hist_variable
             WHERE process_instance_id = $1 ORDER BY name COLLATE \"C\"",
        )
        .bind(INSTANCE)
        .fetch_all(&mut *connection)
        .await
        .expect("the variables");
        let last = end.map(|end| &end.variables).into_iter().flatten();
        let last: Vec<_> = last
            .map(|(name, variable)| {
                let size = i64::try_from(variable.written(name)).expect("small");
                let kind = variable.stored().type_tag().to_owned();
                let value: Row = serde_json::from_str(&variable.to_stored()).expect("JSON");
                (name.clone(), kind, value, size)
            })
            .collect();
        assert_eq!(rows, last);

        if let Some(end) = end {
            for (_, later, state) in self.elements.values() {
                let when = if *later { "later" } else { "at once" };
                reached.add(format!("history: {state} {when}"));
            }
            for (_, _, source, ..) in &self.warnings {
                reached.add(format!("history: {source}"));
            }
            if end.started.is_some() {
                reached.add("history: one command");
            }
            if !end.variables.is_empty() {
                reached.add("history: final variables");
            }
        }
    }
}

/// Stores the outcome with the steps that a command keeps.
async fn store_kept(connection: &mut PgTransaction<'_>, definition: &Definition, all: &Outcome) {
    let mut outcome = all.clone();
    keep_stored(&mut outcome);
    store(connection, DEFINITION, definition, &outcome)
        .await
        .expect("stored");
}

/// Stores each outcome in one transaction, and compares what is loaded then.
/// `cancel` also tries a `Cancel` after each of them, and rolls it back.
async fn replay(pool: &Pool, checker: &Checker, cancel: bool, reached: &mut Reached) {
    let definition = &checker.definition;
    let mut told = Told::default();
    let mut transaction = pool.begin().await.expect("a transaction");
    for (number, outcome) in checker.outcomes.iter().enumerate() {
        for nested in checker.nested.iter().filter(|n| n.before == number) {
            sqlx::query("UPDATE element_instance SET outer_key = id WHERE id = $1")
                .bind(nested.parent)
                .execute(&mut *transaction)
                .await
                .expect("outer ones");
            sqlx::query("UPDATE element_instance SET parent_id = $2 WHERE id = $1")
                .bind(nested.inner)
                .bind(nested.parent)
                .execute(&mut *transaction)
                .await
                .expect("nested");
            reached.add("nested");
        }
        store_kept(&mut transaction, definition, outcome).await;
        told.add(definition, outcome);
        told.check(&mut transaction, definition, outcome, reached)
            .await;
        if !outcome.state.is_running() {
            continue;
        }
        let instance = locked(&mut transaction).await;
        assert_eq!(instance.definition(), DEFINITION);
        let state = load(&mut transaction, &instance, definition)
            .await
            .expect("loaded");
        assert!(state == outcome.state, "{state:?}, not {:?}", outcome.state);
        check_other_rows(&mut transaction).await;
        reached.add("compared");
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
        let mut savepoint = transaction.begin().await.expect("a savepoint");
        let to_cancel = load_to_cancel(&mut savepoint, &instance, definition)
            .await
            .expect("loaded");
        let ended = canceled(definition, to_cancel);
        let expected = run_with(definition, state, Command::Cancel, &NOTHING);
        let expected = expected.expect("it ends");
        assert_eq!(ended.history, expected.history);
        store_kept(&mut savepoint, definition, &ended).await;
        assert_eq!(rows(&mut savepoint).await, [0; 8], "rows are left");
        // Its variables were not loaded, but the history has them.
        let mut told = told.clone();
        told.add(definition, &expected);
        told.check(&mut savepoint, definition, &expected, reached)
            .await;
        savepoint.rollback().await.expect("a rollback");
        reached.add("canceled");
    }
    assert_eq!(rows(&mut transaction).await, [0; 8], "rows are left");
    transaction.rollback().await.expect("a rollback");
}

/// What is not loaded: each task and each boundary has its row, and the instance has the sums of
/// its variables.
async fn check_other_rows(connection: &mut PgConnection) {
    let wrong: Vec<String> = sqlx::query_scalar(
        "SELECT 'external tasks' WHERE
            (SELECT array_agg(id ORDER BY id) FROM element_instance WHERE kind = 'external_task')
            IS DISTINCT FROM (SELECT array_agg(id ORDER BY id) FROM external_task)
         UNION ALL SELECT 'user tasks' WHERE
            (SELECT array_agg(id ORDER BY id) FROM element_instance WHERE kind = 'user_task')
            IS DISTINCT FROM (SELECT array_agg(id ORDER BY id) FROM user_task)
         UNION ALL SELECT 'jobs' WHERE
            (SELECT array_agg(id ORDER BY id) FROM element_instance WHERE kind LIKE 'async%')
            IS DISTINCT FROM (SELECT array_agg(id ORDER BY id) FROM job
                WHERE element_instance_id = id AND kind = 'async' AND retries = 3
                    AND priority = 0 AND retry_policy = 'PT10S,PT1M' AND compiled_format = 2
                    AND definition_id = (SELECT definition_id FROM process_instance)
                    AND lock_owner IS NULL AND due_at <= now())
         UNION ALL SELECT 'timers' WHERE
            (SELECT array_agg(id ORDER BY id) FROM element_instance WHERE kind = 'timer')
            IS DISTINCT FROM (SELECT array_agg(id ORDER BY id) FROM job
                WHERE element_instance_id = id AND kind = 'timer')
         UNION ALL SELECT 'messages' WHERE
            (SELECT array_agg(id ORDER BY id) FROM element_instance WHERE kind = 'message')
            IS DISTINCT FROM (SELECT array_agg(id ORDER BY id) FROM event_subscription s
                WHERE element_instance_id = id AND kind = 'message'
                    AND name = 'm' || substr(element_id, 2)
                    AND element_id = (SELECT element_id FROM element_instance e WHERE e.id = s.id)
                    AND definition_id = (SELECT definition_id FROM process_instance))
         UNION ALL SELECT 'sums' WHERE
            (SELECT (variables_size, variables_json_size) FROM process_instance) IS DISTINCT FROM
            (SELECT (coalesce(sum(size), 0)::bigint, coalesce(sum(octet_length(value::text)), 0)::bigint)
             FROM variable)
         UNION ALL SELECT 'json_size' FROM variable WHERE json_size <> octet_length(value::text)",
    )
    .fetch_all(connection)
    .await
    .expect("a check");
    assert_eq!(wrong, [""; 0]);
}

/// Fewer than in memory: the database takes most of the time.
const REPLAYED_CASES: usize = 2_000;

/// Runs the cases in memory, and then replays them in two schemas at once.
async fn replay_all<S: Strategy>(
    strategy: S,
    run: fn(&S::Value) -> Checker,
    cancel: bool,
) -> Reached {
    let checkers = RefCell::new(Vec::new());
    let mut reached = reach_in(REPLAYED_CASES, strategy, |case| {
        let checker = run(case);
        let reached = checker.reached.clone();
        checkers.borrow_mut().push(checker);
        reached
    });
    let checkers = checkers.into_inner();
    let part = async |first: usize| {
        let mut reached = Reached::default();
        with_store(async |pool| {
            for (number, checker) in checkers.iter().enumerate().skip(first).step_by(2) {
                let print = PrintOnFailure(number);
                replay(&pool, checker, cancel, &mut reached).await;
                drop(print);
            }
        })
        .await;
        reached
    };
    let parts = tokio::join!(part(0), part(1));
    for part in [parts.0, parts.1] {
        for (what, count) in part.0 {
            *reached.0.entry(what).or_default() += count;
        }
    }
    reached
}

/// Prints the number of the case if it fails.
struct PrintOnFailure(usize);

impl Drop for PrintOnFailure {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("The case that fails: {}", self.0);
        }
    }
}

/// The cases with scopes and attached events. A `Cancel` ends most of the instances.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn random_instances_go_on_after_any_part_was_canceled() {
    let least = [
        ("nested", 700),
        ("part: the instance goes on", 300),
        ("part: with others inside", 65),
        ("part: with others attached", 18),
        ("an event interrupts", 75),
        ("an event repeats", 30),
        ("events in a scope", 15),
        ("an event waits on", 40),
        ("part: with a grandchild", 10),
        ("compared", 1_500),
    ];
    assert_reached(&replay_all(nested_case(), run_case, false).await, &least);
}

/// The cases of `core_random.rs`, which cancels each instance at the end.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn random_instances_are_loaded_as_they_were_stored() {
    let least = [
        ("started", 500),
        ("went on", 1_500),
        ("ended by itself", 180),
        ("several rounds", 380),
        ("changed join", 70),
        ("variables of a task", 150),
        ("message received", 100),
        ("an event waits on", 40),
        ("local variables at a boundary", 10),
        ("canceled", 1_800),
        ("compared", 1_800),
        ("boundary before the start", 70),
        ("boundary at a join", 150),
        ("stuck", 70),
        ("terminate", 120),
        ("history: completed at once", 7_500),
        ("history: completed later", 4_500),
        ("history: canceled at once", 100),
        ("history: canceled later", 5_000),
        ("history: final variables", 2_200),
        ("history: one command", 25),
        ("history: output", 50),
    ];
    assert_reached(&replay_all(case(), run_case, true).await, &least);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn structured_instances_are_loaded_as_they_were_stored() {
    let least = [
        ("ended by itself", 1_000),
        ("three wait", 1_000),
        ("join completed", 400),
        ("compared", 1_000),
    ];
    assert_reached(
        &replay_all(structured(), run_structured, false).await,
        &least,
    );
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
                // Of the definition (ADR-0084).
                "compiled_format": 2,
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

/// The parser does not know this binding for forms yet, but the core does.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_form_can_have_a_version_tag() {
    with_store(async |pool| {
        let definition = process(&user_task("A", ""), "S>A");
        let start = Command::Start(Start::default());
        let mut outcome = run(&definition, InstanceState::new(INSTANCE), start).expect("it starts");
        for change in outcome.changes.user_tasks.values_mut() {
            if let RowChange::Insert(task) = change {
                task.form = Some(Form::Ref {
                    id: "form".into(),
                    binding: FormBinding::VersionTag("v1".into()),
                });
            }
        }
        commit(&pool, &definition, &outcome).await;
        let row: (String, String, Option<i32>, String) = sqlx::query_as(
            "SELECT form_ref, form_binding, form_version, form_version_tag FROM user_task",
        )
        .fetch_one(&pool)
        .await
        .expect("the task");
        let expected = ("form".into(), "version_tag".into(), None, "v1".into());
        assert_eq!(row, expected);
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

fn assert_foreign_key(error: RuntimeError) {
    let RuntimeError::Store(StoreError::Db(sqlx::Error::Database(database))) = &error else {
        panic!("{error}");
    };
    assert!(database.is_foreign_key_violation(), "{error}");
}

/// A part of an instance goes with its tasks, jobs and variables, and nothing else does:
/// not the rest of the instance, and nothing of another one (ADR-0081 point 6).
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_canceled_part_leaves_nothing_and_the_rest_goes_on() {
    with_store(async |pool| {
        let elements = user_task("A", "")
            + &external_task("X", "")
            + &external_task("B", "")
            + r#"<bpmn:task id="W" camunda:asyncBefore="true"/>"#
            + &boundary_timer("T", "A");
        let definition = process(&elements, "S>A S>X S>W S>B A>E X>E W>E B>E");
        let mut instance = Stored::start(&pool, definition, Start::default()).await;
        let mut connection = pool.acquire().await.expect("a connection");
        let [a, x, w, b] = ["A", "X", "W", "B"].map(|id| instance.waiting(id).0);
        let wrong = sqlx::query("UPDATE element_instance SET outer_key = $1 WHERE id = $2")
            .bind(b)
            .bind(a)
            .execute(&mut *connection)
            .await;
        wrong.expect_err("the key is the ID of its own row");
        for (sql, first, second) in [
            (
                "UPDATE element_instance SET outer_key = $1 WHERE id = $2",
                a,
                a,
            ),
            (
                "UPDATE element_instance SET parent_id = $1 WHERE id = $2",
                a,
                x,
            ),
            (
                "UPDATE element_instance SET parent_id = $1 WHERE id = $2",
                a,
                w,
            ),
        ] {
            let changed = sqlx::query(sql).bind(first).bind(second);
            changed.execute(&mut *connection).await.expect("nested");
        }
        // A variable of each task, and another instance with a row in every table.
        for (scope, size) in [(a, 65_i64), (x, 65), (b, 65)] {
            sqlx::query(
                "WITH v AS (
                     INSERT INTO variable
                         (id, process_instance_id, scope_id, name, type, value, size, json_size)
                     VALUES (gen_random_uuid(), $1, $2, 'v', 'null', 'null', $3, 4))
                 UPDATE process_instance SET variables_size = variables_size + $3,
                     variables_json_size = variables_json_size + 4 WHERE id = $1",
            )
            .bind(INSTANCE)
            .bind(scope)
            .bind(size)
            .execute(&mut *connection)
            .await
            .expect("a variable");
        }
        sqlx::raw_sql(
            "INSERT INTO process_instance
                 (id, definition_id, root_instance_id, state, stuck, variables_size,
                  variables_json_size)
             SELECT '00000000-0000-0000-0000-000000000009', definition_id, id, 'active', false, 0, 0
             FROM process_instance;
             INSERT INTO element_instance (id, process_instance_id, element_id, element_type, kind)
             SELECT id, id, 'A', 'userTask', 'user_task' FROM process_instance
             WHERE id = '00000000-0000-0000-0000-000000000009';",
        )
        .execute(&mut *connection)
        .await
        .expect("another instance");
        assert_eq!(rows(&mut connection).await, [2, 6, 3, 2, 2, 1, 0, 0]);

        let state = loaded(&pool, &instance.definition).await;
        let part = cancel_part(&instance.definition, state, a, &NOTHING).expect("canceled");
        commit(&pool, &instance.definition, &part).await;
        instance.last = part;
        instance.check().await;
        assert_eq!(rows(&mut connection).await, [2, 2, 1, 0, 1, 0, 0, 0]);
        let states: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT element_id, state, ended_at IS NULL FROM hist_element_instance
             WHERE element_id <> 'S' ORDER BY element_id",
        )
        .fetch_all(&mut *connection)
        .await
        .expect("the history");
        let row = |id: &str, state: &str| (id.to_owned(), state.to_owned(), state == "active");
        // `W` and `T` have never started: they waited before.
        let expected = [
            row("A", "canceled"),
            row("B", "active"),
            row("X", "canceled"),
        ];
        assert_eq!(states, expected);
        sqlx::raw_sql(
            "DELETE FROM process_instance WHERE id = '00000000-0000-0000-0000-000000000009'",
        )
        .execute(&mut *connection)
        .await
        .expect("the other instance is deleted");
        instance.go_on("B").await;
        assert!(instance.last.end.is_some());
    })
    .await;
}

/// Scopes come with subprocesses, but the rows can have them already.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_element_and_the_one_in_it_can_end_in_one_command() {
    with_store(async |pool| {
        let start = |definition: &Definition| {
            let start = Command::Start(Start::default());
            let outcome = run(definition, InstanceState::new(INSTANCE), start).expect("it starts");
            let ids: Vec<Uuid> = outcome.state.elements.keys().copied().collect();
            (outcome, ids)
        };
        let tasks = ["A", "B", "C"].map(|id| user_task(id, "")).concat();
        let tasks = process(&tasks, "S>A S>B S>C");
        let with_event = ["A", "C"].map(|id| user_task(id, "")).concat();
        let with_event = with_event + &boundary_timer("T", "A");
        let with_event = process(&with_event, "S>A S>C");
        // Either one can be written first. An event comes behind its activity.
        for (definition, outer, inner) in [(&tasks, 0, 1), (&tasks, 1, 0), (&with_event, 0, 1)] {
            let (outcome, ids) = start(definition);
            let (outer, inner) = (ids[outer], ids[inner]);
            let mut transaction = pool.begin().await.expect("a transaction");
            let mut nested = outcome.clone();
            let element = nested.state.elements.get_mut(&inner).expect("it waits");
            let is_event = element.attached_to.is_some();
            assert_eq!(is_event, std::ptr::eq(definition, &with_event));
            if !is_event {
                element.parent = Some(outer);
            }
            let row = RowChange::Insert(element.clone());
            nested.changes.elements.insert(inner, row);
            store(&mut transaction, DEFINITION, definition, &nested)
                .await
                .expect("stored");
            let state = try_loaded(&mut transaction, definition).await;
            assert_eq!(state.expect("loaded"), nested.state);

            nested.changes = Changes::default();
            for id in [outer, inner] {
                nested.state.elements.remove(&id);
                nested.changes.elements.insert(id, RowChange::Delete);
                if is_event && id == inner {
                    nested.changes.jobs.insert(id, RowChange::Delete);
                } else {
                    nested.changes.user_tasks.insert(id, RowChange::Delete);
                }
            }
            // Only what had something in it from the start can get more.
            for (to, fits) in [(ids[2], false), (outer, true)] {
                let mut savepoint = transaction.begin().await.expect("a savepoint");
                let update = "UPDATE element_instance SET parent_id = $1 WHERE id = $2";
                let done = sqlx::query(update).bind(to).bind(inner);
                let done = done.execute(&mut *savepoint).await;
                assert_eq!(done.is_ok(), fits, "{done:?}");
                savepoint.rollback().await.expect("a rollback");
            }
            // A command that forgets the inner one fails.
            let mut forgets = nested.clone();
            forgets.changes.elements.remove(&inner);
            forgets.changes.user_tasks.remove(&inner);
            forgets.changes.jobs.remove(&inner);
            let mut savepoint = transaction.begin().await.expect("a savepoint");
            let error = store(&mut savepoint, DEFINITION, definition, &forgets).await;
            assert_foreign_key(error.expect_err("the inner one is forgotten"));
            savepoint.rollback().await.expect("a rollback");

            store(&mut transaction, DEFINITION, definition, &nested)
                .await
                .expect("stored");
            let state = try_loaded(&mut transaction, definition).await;
            assert_eq!(state.expect("loaded"), nested.state);
            assert_eq!(rows(&mut transaction).await, [1, 1, 0, 0, 0, 1, 0, 0]);
            transaction.rollback().await.expect("a rollback");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_join_keeps_the_time_of_its_first_path() {
    with_store(async |pool| {
        let tasks = ["A", "B", "C"].map(|id| external_task(id, "")).concat();
        let join = r#"<bpmn:parallelGateway id="J"/>"#;
        let definition = process(&format!("{tasks}{join}"), "S>A S>B S>C A>J B>J C>J J>E");
        let mut instance = Stored::start(&pool, definition, Start::default()).await;
        instance.go_on("A").await;
        let changed = sqlx::query("UPDATE element_instance SET started_at = '2020-01-01Z'")
            .execute(&pool)
            .await
            .expect("changed");
        assert_eq!(changed.rows_affected(), 3);
        instance.go_on("B").await;
        let kept: Vec<(String, bool)> = sqlx::query_as(
            "SELECT array_to_string(join_arrivals, ','), started_at = '2020-01-01Z'
             FROM element_instance WHERE kind = 'join'",
        )
        .fetch_all(&pool)
        .await
        .expect("the join");
        assert_eq!(kept, [("f3,f4".to_owned(), true)]);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn sizes_are_never_negative() {
    with_store(async |pool| {
        let start = Start {
            variables: [("v".into(), variable(VariableValue::Null))].into(),
            ..Start::default()
        };
        Stored::start(&pool, process(&external_task("A", ""), "S>A"), start).await;
        for (table, column) in [
            ("process_instance", "variables_size"),
            ("process_instance", "variables_json_size"),
            ("variable", "size"),
            ("variable", "json_size"),
        ] {
            let update = format!("UPDATE {table} SET {column} = -1");
            let error = sqlx::query(AssertSqlSafe(update)).execute(&pool).await;
            let error = error
                .expect_err(column)
                .into_database_error()
                .expect(column);
            assert!(error.is_check_violation(), "{column}: {error}");
        }
    })
    .await;
}

/// PostgreSQL names the values of a row in the details of an error.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn errors_show_no_names_of_variables() {
    with_store(async |pool| {
        let definition = process(&external_task("A", ""), "S>A");
        let start = Start {
            variables: [("secret".into(), variable(VariableValue::Null))].into(),
            ..Start::default()
        };
        let mut instance = Stored::start(&pool, definition, start).await;
        let key = (INSTANCE, "secret".to_owned());
        let again = RowChange::Insert(variable(VariableValue::Null));
        instance.last.changes = Changes::default();
        instance.last.changes.variables.insert(key, again);
        let mut transaction = pool.begin().await.expect("a transaction");
        let error = store(
            &mut transaction,
            DEFINITION,
            &instance.definition,
            &instance.last,
        )
        .await;
        let error = error.expect_err("the variable exists");
        let RuntimeError::Store(StoreError::Db(sqlx::Error::Database(database))) = &error else {
            panic!("{error}");
        };
        let details = database.downcast_ref::<sqlx::postgres::PgDatabaseError>();
        assert!(
            details
                .detail()
                .is_some_and(|detail| detail.contains("secret"))
        );
        for text in [
            format!("{error:?}"),
            format!("{error:#?}"),
            error.to_string(),
        ] {
            assert!(text.contains("duplicate key"), "{text}");
            assert!(!text.contains("secret"), "{text}");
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
        let complete = Command::CompleteUserTask {
            element_instance: instance.waiting("B").0,
            variables: BTreeMap::new(),
        };
        let user = run(&instance.definition, state.clone(), complete).expect("it goes on");
        // No command of this process deletes a variable or changes an element.
        let mut deleted = user.clone();
        deleted.changes = Changes::default();
        let mut changed = deleted.clone();
        let (id, element) = instance.waiting("A");
        let update = RowChange::Update(element.clone());
        changed.changes.elements.insert(id, update);
        let key = (INSTANCE, "v".to_owned());
        deleted.changes.variables.insert(key, RowChange::Delete);
        let canceled = run(&instance.definition, state, Command::Cancel).expect("it ends");
        for (table, outcome) in [
            ("process_instance", &next),
            ("element_instance", &next),
            ("external_task", &next),
            ("variable", &next),
            ("user_task", &user),
            ("element_instance", &changed),
            ("variable", &deleted),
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

// ---- The shapes of the statement that writes ----

const AT: jiff::Timestamp = jiff::Timestamp::UNIX_EPOCH;

/// Rows in the lists that `lists` names, by the bits from the right: elements,
/// external tasks, user tasks and variables, each new, changed (not for tasks) and
/// deleted. The rows to change and delete are those of `lists = NEW_ROWS`.
fn some_rows(is_new: bool, lists: u32) -> Write<'static> {
    let id = |kind: u128, row: u128| Uuid::from_u128((kind << 8) + row + u128::from(!is_new) * 9);
    let old = |kind: u128, row: u128| Uuid::from_u128((kind << 8) + row);
    let element = |id, kind, arrivals| instance::Element {
        id,
        parent: None,
        attached_to: None,
        is_outer: false,
        element: "A",
        element_type: "task",
        kind,
        flow: None,
        arrivals,
    };
    let external_task = |id| instance::ExternalTask {
        id,
        element: "A",
        topic: "t",
        priority: 7,
        not_set: vec!["priority"],
    };
    let user_task = |id| instance::UserTask {
        id,
        element: "A",
        assignee: Some("ann"),
        priority: 8,
        ..instance::UserTask::default()
    };
    let variable = |name, value: &str| instance::Variable {
        scope: INSTANCE,
        name,
        kind: "integer",
        value: value.into(),
        size: 64,
        json_size: 1,
    };
    let job = |id| instance::Job {
        id,
        kind: instance::TIMER_JOB,
        planned_at: Some("2026-12-30T12:00:00Z".parse().expect("a time")),
        pause: Duration::ZERO,
        retries: 5,
        retry_policy: "R5/PT1M",
        priority: 0,
        repeat: Some(("R/PT1H", "2026-12-30T11:00:00Z".parse().expect("a time"))),
    };
    let subscription = |id| instance::Subscription {
        id,
        element: "A",
        name: "paid",
    };
    let step = |id, state| Step {
        id,
        parent: None,
        element: "A",
        element_type: "task",
        state,
    };
    let names = if is_new { ["a", "b"] } else { ["c", "d"] };
    let mut write = Write {
        instance: INSTANCE,
        is_new,
        definition: DEFINITION,
        definition_key: "P",
        business_key: Some("order"),
        start_user: is_new.then_some("ann"),
        stuck: !is_new,
        variables_size: 128,
        variables_json_size: 2,
        at: AT,
        new_elements: vec![
            element(id(1, 1), "join", None),
            element(id(1, 2), "join", None),
        ],
        changed_elements: vec![element(old(1, 1), "join", Some(vec!["f1", "f2"]))],
        deleted_elements: vec![old(1, 2)],
        new_external_tasks: vec![external_task(id(2, 1)), external_task(id(2, 2))],
        deleted_external_tasks: vec![old(2, 1)],
        new_user_tasks: vec![user_task(id(3, 1)), user_task(id(3, 2))],
        deleted_user_tasks: vec![old(3, 1)],
        new_jobs: vec![job(id(6, 1)), job(id(6, 2))],
        deleted_jobs: vec![old(6, 1)],
        new_subscriptions: vec![subscription(id(7, 1)), subscription(id(7, 2))],
        deleted_subscriptions: vec![old(7, 1)],
        new_variables: vec![
            (id(4, 1), variable(names[0], "1")),
            (id(4, 2), variable(names[1], "2")),
        ],
        changed_variables: vec![variable("a", "3")],
        deleted_variables: vec![(INSTANCE, "b")],
        history: Steps {
            started: vec![
                step(id(5, 1), instance::ACTIVE),
                step(id(5, 2), instance::ACTIVE),
                step(id(5, 3), instance::CANCELED),
            ],
            completed: vec![old(5, 1)],
            canceled: vec![old(5, 2)],
        },
    };
    let left_out = |list: u32| lists & (1 << list) == 0;
    if left_out(0) {
        write.new_elements.clear();
    }
    if left_out(1) {
        write.changed_elements.clear();
    }
    if left_out(2) {
        write.deleted_elements.clear();
    }
    if left_out(3) {
        write.new_external_tasks.clear();
    }
    if left_out(4) {
        write.deleted_external_tasks.clear();
    }
    if left_out(5) {
        write.new_user_tasks.clear();
    }
    if left_out(6) {
        write.deleted_user_tasks.clear();
    }
    if left_out(7) {
        write.new_variables.clear();
    }
    if left_out(8) {
        write.changed_variables.clear();
    }
    if left_out(9) {
        write.deleted_variables.clear();
    }
    if left_out(10) {
        write.new_jobs.clear();
    }
    if left_out(11) {
        write.deleted_jobs.clear();
    }
    if left_out(12) {
        write.new_subscriptions.clear();
    }
    if left_out(13) {
        write.deleted_subscriptions.clear();
    }
    // The others are written by every shape, too.
    if left_out(0) {
        write.history.started.clear();
    }
    if left_out(1) {
        write.history.completed.clear();
    }
    if left_out(2) {
        write.history.canceled.clear();
    }
    write
}

/// How many lists `some_rows` has, and those with new rows.
const LISTS: u32 = 14;
const NEW_ROWS: u32 = 0b01_0100_1010_1001;

/// Every row of every table that a command writes, with all columns.
async fn all_rows(connection: &mut PgConnection) -> Vec<Vec<Row>> {
    let mut tables = Vec::new();
    for table in RUNTIME.into_iter().chain(HISTORY) {
        let rows = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT to_jsonb(t) - 'due_at' FROM {table} t ORDER BY id"
        )));
        tables.push(rows.fetch_all(&mut *connection).await.expect("the rows"));
    }
    tables
}

/// How often this connection has read a whole table, also for foreign keys.
async fn whole_reads(connection: &mut PgConnection) -> i64 {
    sqlx::query_scalar(
        "SELECT coalesce(sum(seq_scan), 0)::bigint FROM pg_stat_xact_user_tables
         WHERE schemaname = current_schema()",
    )
    .fetch_one(connection)
    .await
    .expect("the statistics")
}

/// The combinations of lists with and without rows to test, for a new instance or not.
fn combinations(is_new: bool) -> impl Iterator<Item = u32> {
    (0..1 << LISTS).filter(move |lists| {
        if is_new {
            lists & !NEW_ROWS == 0
        } else {
            // Jobs and subscriptions have a part of the statement for themselves, so some of
            // the combinations with them are enough. All shapes are among them.
            lists >> 10 == 0 || lists % (1 << 10) % 17 == 0
        }
    })
}

fn shapes(combinations: impl Iterator<Item = (bool, u32)>) -> Vec<Shape> {
    let mut shapes = Vec::new();
    for (is_new, lists) in combinations {
        let shape = Shape::of(&some_rows(is_new, lists));
        if !shapes.contains(&shape) {
            shapes.push(shape);
        }
    }
    shapes
}

/// Makes one test of each part. They run at the same time.
macro_rules! parts {
    ($($name:ident: $part:literal,)+) => {
        const PART_NUMBERS: &[usize] = &[$($part),+];
        $(
            #[tokio::test]
            #[ignore = "needs PostgreSQL"]
            async fn $name() {
                every_shape_writes_the_same($part).await;
            }
        )+
    };
}

parts! {
    every_shape_writes_what_the_statement_with_all_parts_writes_0: 0,
    every_shape_writes_what_the_statement_with_all_parts_writes_1: 1,
    every_shape_writes_what_the_statement_with_all_parts_writes_2: 2,
    every_shape_writes_what_the_statement_with_all_parts_writes_3: 3,
}

const PARTS: usize = PART_NUMBERS.len();

/// Those of the combinations that belong to one part.
fn combinations_of_part(is_new: bool, part: usize) -> impl Iterator<Item = u32> {
    combinations(is_new).skip(part).step_by(PARTS)
}

#[test]
fn the_parts_have_every_combination_and_every_shape() {
    for is_new in [true, false] {
        let mut parts: Vec<u32> = PART_NUMBERS
            .iter()
            .flat_map(|&part| combinations_of_part(is_new, part))
            .collect();
        parts.sort_unstable();
        assert!(parts.into_iter().eq(combinations(is_new)));
    }
    let all = [true, false]
        .into_iter()
        .flat_map(|is_new| combinations(is_new).map(move |lists| (is_new, lists)));
    assert_eq!(shapes(all).len(), 32);
}

/// Every combination of lists with and without rows, and so every shape: it
/// writes the same as the statement with all parts, reads no whole table, and is
/// prepared once.
async fn every_shape_writes_the_same(part: usize) {
    with_store(async |pool| {
        let mut connection = pool.acquire().await.expect("a connection");
        for is_new in [true, false] {
            if !is_new {
                write(&mut connection, &some_rows(true, NEW_ROWS))
                    .await
                    .expect("the rows to change and delete");
            }
            let before = rows(&mut connection).await;
            for lists in combinations_of_part(is_new, part) {
                let changes = some_rows(is_new, lists);
                let shape = Shape::of(&changes);

                let mut transaction = begin(&mut connection).await.expect("a transaction");
                // The numbers also have those of earlier transactions.
                let scans = whole_reads(&mut transaction).await;
                let missing = write(&mut transaction, &changes).await.expect("written");
                assert_eq!(missing, 0, "{shape:?}");
                let scans = whole_reads(&mut transaction).await - scans;
                assert_eq!(scans, 0, "{shape:?} reads a whole table");
                let written = all_rows(&mut transaction).await;
                transaction.rollback().await.expect("a rollback");

                let mut transaction = begin(&mut connection).await.expect("a transaction");
                write_all_parts(&mut transaction, &changes)
                    .await
                    .expect("written");
                let expected = all_rows(&mut transaction).await;
                transaction.rollback().await.expect("a rollback");
                assert_eq!(written, expected, "{shape:?}, lists {lists:b}");

                // Both could leave out the same.
                let list = |number: u32| i64::from(lists >> number & 1);
                let counts = [
                    i64::from(is_new),
                    2 * list(0) - list(2),
                    2 * list(7) - list(9),
                    2 * list(10) - list(11),
                    2 * list(3) - list(4),
                    2 * list(5) - list(6),
                    2 * list(12) - list(13),
                    0,
                ];
                let history = &written[RUNTIME.len()..];
                assert_eq!(history[0].len(), 1);
                let in_state = |state: &str| {
                    history[1]
                        .iter()
                        .filter(|row| row["state"] == state)
                        .count()
                };
                let one = |number: u32| usize::from(lists >> number & 1 == 1);
                let earlier = if is_new { 0 } else { 1 };
                assert_eq!(
                    [
                        in_state("active"),
                        in_state("completed"),
                        in_state("canceled")
                    ],
                    [
                        2 * earlier + 2 * one(0) - one(1) - one(2),
                        one(1),
                        earlier + one(0) + one(2)
                    ],
                    "{shape:?}, lists {lists:b}"
                );
                for (table, count) in counts.into_iter().enumerate() {
                    let rows = i64::try_from(written[table].len()).expect("a few rows");
                    assert_eq!(rows, before[table] + count, "{shape:?}, {}", RUNTIME[table]);
                }
                let changed = |rows: &[Row], field: &str, value: Row| {
                    rows.iter().filter(|row| row[field] == value).count() as i64
                };
                let arrivals = serde_json::json!(["f1", "f2"]);
                assert_eq!(changed(&written[1], "join_arrivals", arrivals), list(1));
                assert_eq!(changed(&written[2], "value", 3.into()), list(8));
            }
        }
        let tested = [true, false].into_iter().flat_map(|is_new| {
            combinations_of_part(is_new, part).map(move |lists| (is_new, lists))
        });
        // The rows to change and delete were written, too.
        let tested = tested.chain([(true, NEW_ROWS)]);
        let shapes = i64::try_from(shapes(tested).len()).expect("a few shapes");
        let prepared: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_prepared_statements WHERE statement LIKE 'WITH instance%'",
        )
        .fetch_one(&mut *connection)
        .await
        .expect("a count");
        assert_eq!(prepared, shapes, "each shape is prepared once");
    })
    .await;
}

/// The statement for a new instance has no part for such rows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_new_instance_with_rows_to_change_or_delete_is_an_error() {
    with_store(async |pool| {
        let old_rows = (0..LISTS).filter(|list| NEW_ROWS & (1 << list) == 0);
        let mut tried = 0;
        for list in old_rows {
            let mut transaction = pool.begin().await.expect("a transaction");
            let result = write(&mut transaction, &some_rows(true, NEW_ROWS | 1 << list)).await;
            assert!(
                matches!(result, Err(StoreError::RowsMissing(INSTANCE))),
                "list {list}: {result:?}"
            );
            tried += 1;
        }
        assert_eq!(tried, 8);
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
        for (sql, expected) in [
            ("UPDATE element_instance SET element_id = E'no\\u200bne' WHERE kind = 'user_task'", "unknown element 'no\\u{200B}ne'"),
            ("UPDATE element_instance SET kind = 'later' WHERE kind = 'join'", "unknown kind 'later'"),
            ("UPDATE element_instance SET kind = 'timer' WHERE element_id = 'A'", "'A' cannot wait as 'timer'"),
            ("UPDATE element_instance SET flow_id = 'f99' WHERE kind = 'async_before'", "unknown flow 'f99'"),
            ("UPDATE element_instance SET join_arrivals = '{f5,f77}' WHERE kind = 'join'", "unknown flow 'f77'"),
            ("UPDATE element_instance SET element_type = 'task' WHERE kind = 'join'", "'J' has the type 'task'"),
            ("UPDATE element_instance SET flow_id = NULL WHERE kind = 'async_before'", "'W' cannot wait as 'async_before'"),
            ("UPDATE element_instance SET flow_id = 'f1' WHERE kind = 'async_before'", "'W' cannot wait as 'async_before'"),
            ("UPDATE element_instance SET flow_id = NULL WHERE kind = 'async_after'", "'Y' cannot wait as 'async_after'"),
            ("UPDATE element_instance SET flow_id = 'f1' WHERE kind = 'async_after'", "'Y' cannot wait as 'async_after'"),
            ("UPDATE element_instance SET kind = 'async_before', flow_id = 'f8' WHERE element_id = 'A'", "'A' cannot wait as 'async_before'"),
            ("UPDATE element_instance SET kind = 'user_task' WHERE element_id = 'A'", "'A' cannot wait as 'user_task'"),
            ("UPDATE element_instance SET kind = 'external_task' WHERE element_id = 'B'", "'B' cannot wait as 'external_task'"),
            ("UPDATE element_instance SET join_arrivals = NULL WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET join_arrivals = '{}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET join_arrivals = '{NULL}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET join_arrivals = '{f4,f4}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET join_arrivals = '{f0}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET join_arrivals = '{f4,f5,f6}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET kind = 'join', join_arrivals = '{f4}' WHERE element_id = 'A'", "at the join 'A' do not fit"),
            ("UPDATE element_instance SET parent_id = id WHERE element_id = 'A'", "unknown scope"),
            // Each in the other one.
            ("UPDATE element_instance e SET parent_id = o.id FROM element_instance o
              WHERE (e.element_id, o.element_id) IN (('A', 'B'), ('B', 'A'))", "unknown scope"),
            ("UPDATE element_instance SET attached_to = id WHERE element_id = 'A'", "cannot be attached"),
            // In another scope than its activity.
            ("UPDATE element_instance e SET attached_to = a.id,
                  parent_id = CASE e.element_id WHEN 'B' THEN a.id END
              FROM element_instance a WHERE a.element_id = 'A' AND e.element_id = 'B'",
             "cannot be attached"),
            // To one that is attached itself.
            ("UPDATE element_instance e SET attached_to = o.id FROM element_instance o
              WHERE (e.element_id, o.element_id) IN (('A', 'B'), ('B', 'W'))", "cannot be attached"),
            ("UPDATE variable SET type = 'blob'", "variable 'v' cannot be read: the type is unknown"),
            ("UPDATE variable SET type = 'number'", "variable 'v' cannot be read: not the stored form"),
            ("UPDATE variable SET value = NULL", "variable 'v' cannot be read: the field 'value' is missing"),
            ("UPDATE variable SET value = '{\"a\": 1}', type = 'json'", "variable 'v' cannot be read"),
            ("UPDATE variable SET scope_id = gen_random_uuid()", "the variable 'v' belongs to an unknown scope"),
            ("UPDATE process_instance SET variables_json_size = 7", "larger than recorded"),
            ("UPDATE process_instance SET variables_size = 0", "larger than recorded"),
            ("UPDATE element_instance SET join_arrivals = '{{f4},{f5}}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET join_arrivals = '[0:0]={f4}' WHERE kind = 'join'", "at the join 'J' do not fit"),
            ("UPDATE element_instance SET flow_id = 'f4' WHERE kind = 'join'", "has a value in 'flow_id'"),
            ("UPDATE element_instance SET flow_id = 'f0' WHERE kind = 'user_task'", "has a value in 'flow_id'"),
            ("UPDATE element_instance SET join_arrivals = '{}' WHERE kind = 'async_after'", "has a value in 'join_arrivals'"),
            ("UPDATE element_instance SET join_arrivals = '{f4}' WHERE kind = 'external_task'", "has a value in 'join_arrivals'"),
            ("DELETE FROM element_instance", "nothing waits"),
        ] {
            let mut transaction = pool.begin().await.expect("a transaction");
            // The keys refuse any other place.
            for sql in ["UPDATE element_instance SET outer_key = id", sql] {
                sqlx::query(sql).execute(&mut *transaction).await.expect(sql);
            }
            let error = try_loaded(&mut transaction, definition).await.expect_err(sql);
            let message = error.to_string();
            assert!(matches!(error, RuntimeError::Damaged { instance: INSTANCE, .. }), "{sql}");
            assert!(message.contains(expected), "{sql}: {message}");
            assert!(!message.contains("secret"), "{message}");

            // The connection still works, and the instance can go away.
            let locked = locked(&mut transaction).await;
            let left = load_to_cancel(&mut transaction, &locked, definition).await;
            let ended = canceled(definition, left.expect(sql));
            assert_eq!(ended.history.last(), Some(&HistoryEvent::InstanceEnded));
            store(&mut transaction, DEFINITION, definition, &ended).await.expect(sql);
            assert_eq!(rows(&mut transaction).await, [0; 8]);
            transaction.rollback().await.expect("a rollback");
        }
        instance.check().await;
    })
    .await;
}

/// A boundary event waits only at its own activity, and nothing else waits like that.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_event_at_a_wrong_place_is_damaged_and_can_be_canceled() {
    with_store(async |pool| {
        let tasks = user_task("A", r#"camunda:asyncBefore="true""#) + &user_task("B", "");
        let definition = process(&(tasks + &boundary_timer("T", "A")), "S>A S>B");
        let mut instance = Stored::start(&pool, definition, Start::default()).await;
        instance.go_on("A").await;
        let definition = &instance.definition;
        let mut plain = pool.begin().await.expect("a transaction");
        let state = try_loaded(&mut plain, definition).await;
        assert_eq!(state.expect("loaded"), instance.last.state);
        plain.rollback().await.expect("a rollback");
        let to = |id: &str| format!("(SELECT id FROM element_instance WHERE element_id = '{id}')");
        for sql in [
            "UPDATE element_instance SET attached_to = NULL WHERE element_id = 'T'".to_owned(),
            format!(
                "UPDATE element_instance SET attached_to = {} WHERE element_id = 'T'",
                to("B")
            ),
            format!(
                "UPDATE element_instance SET attached_to = {} WHERE element_id = 'B'",
                to("A")
            ),
            format!(
                "UPDATE element_instance SET parent_id = {} WHERE element_id = 'T'",
                to("B")
            ),
            // Its activity waits in front of the async boundary, and has not begun.
            "UPDATE element_instance SET kind = 'async_before', flow_id = 'f0'
             WHERE element_id = 'A'"
                .to_owned(),
        ] {
            let mut transaction = pool.begin().await.expect("a transaction");
            for sql in ["UPDATE element_instance SET outer_key = id", &sql] {
                let changed = sqlx::query(AssertSqlSafe(sql.to_owned()));
                changed.execute(&mut *transaction).await.expect(sql);
            }
            let error = try_loaded(&mut transaction, definition)
                .await
                .expect_err(&sql);
            assert!(
                matches!(
                    error,
                    RuntimeError::Damaged {
                        instance: INSTANCE,
                        ..
                    }
                ),
                "{sql}"
            );
            let locked = locked(&mut transaction).await;
            let left = load_to_cancel(&mut transaction, &locked, definition).await;
            let ended = canceled(definition, left.expect(&sql));
            store(&mut transaction, DEFINITION, definition, &ended)
                .await
                .expect(&sql);
            assert_eq!(rows(&mut transaction).await, [0; 8]);
            transaction.rollback().await.expect("a rollback");
        }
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
    INSERT INTO hist_process_instance
        (id, definition_id, definition_key, definition_version, root_instance_id, state, started_at)
    SELECT id, definition_id, 'P', 1, id, 'active', now() FROM process_instance;
    INSERT INTO hist_element_instance
        (id, process_instance_id, root_instance_id, element_id, element_type, state, started_at)
    SELECT id, process_instance_id, process_instance_id, 'A', 'userTask', 'active', now()
    FROM element_instance;
    ANALYZE process_instance, element_instance, variable, job, external_task, user_task,
        event_subscription, incident, hist_process_instance, hist_element_instance;";

/// 20,000 elements that have ended long ago, for the instance of `MANY`.
const LONG_HISTORY: &str = "
    INSERT INTO hist_element_instance
        (id, process_instance_id, root_instance_id, element_id, element_type, state, started_at,
         ended_at)
    SELECT gen_random_uuid(), '00000000-0000-0001-0000-000000000000',
        '00000000-0000-0001-0000-000000000000', 'A', 'userTask', 'completed', now(), now()
    FROM generate_series(1, 20000);";

/// A partition for ended instances, as M6 will have them.
const LATER_PARTITIONS: &str = "
    CREATE TABLE hist_process_instance_later PARTITION OF hist_process_instance
        FOR VALUES FROM ('2027-01-01') TO ('2027-02-01');
    CREATE TABLE hist_element_instance_later PARTITION OF hist_element_instance
        FOR VALUES FROM ('2027-01-01') TO ('2027-02-01');";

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

        for sql in [
            LONG_HISTORY.to_owned(),
            LATER_PARTITIONS.to_owned(),
            format!("SET plan_cache_mode = force_generic_plan; PREPARE ending AS {END}"),
        ] {
            sqlx::raw_sql(AssertSqlSafe(sql))
                .execute(&mut *connection)
                .await
                .expect("prepared");
        }
        let continuing = Shape {
            is_new: false,
            external_tasks: true,
            user_tasks: true,
            jobs: true,
            variables: true,
        };
        // As in `each_list_of_changes_is_read_once_in_a_large_instance`.
        let prepare = format!(
            "PREPARE going_on (uuid, boolean, uuid, text, text, text) AS {}",
            continuing.statement()
        );
        sqlx::raw_sql(AssertSqlSafe(prepare))
            .execute(&mut *connection)
            .await
            .expect("prepared");
        let ids = "array_fill(gen_random_uuid(), ARRAY[1000])";
        let mut ending = vec!["NULL".to_owned(); 16];
        ending[0] = format!("'{INSTANCE}'");
        ending[1] = "'completed'".to_owned();
        ending[3] = "now()".to_owned();
        ending[4] = ids.to_owned();
        ending[10] = ids.to_owned();
        ending[11] = "array_fill('n'::text, ARRAY[1000])".to_owned();
        let mut going_on = vec!["NULL".to_owned(); 82];
        going_on[0] = format!("'{INSTANCE}'");
        going_on[9] = "now()".to_owned();
        going_on[63] = ids.to_owned();
        going_on[64] = ids.to_owned();
        for (statement, values, lists) in [("ending", ending, 2), ("going_on", going_on, 1)] {
            // The deletes of the foreign keys are no part of this plan.
            let explain = format!(
                "EXPLAIN (VERBOSE) EXECUTE {statement} ({})",
                values.join(", ")
            );
            let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(explain))
                .fetch_all(&mut *connection)
                .await
                .expect("a plan");
            let plan = plan.join("\n");
            assert!(!plan.contains("Seq Scan"), "{plan}");
            assert!(plan.contains("hist_element_instance_open_id "), "{plan}");
            assert!(!plan.contains("_later"), "a closed partition:\n{plan}");
            // Otherwise, each row is compared with the whole list.
            let hashed = plan.matches("hashed SubPlan").count();
            assert_eq!(hashed, lists, "{plan}");
        }

        let mut transaction = pool.begin().await.expect("a transaction");
        let instance = locked(&mut transaction).await;
        let state = load_to_cancel(&mut transaction, &instance, &definition)
            .await
            .expect("loaded");
        let ended = canceled(&definition, state);
        assert_eq!(ended.history.len(), 10_001);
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
            // Nothing is in these elements, so no key looks for it (`outer_key`).
            let is_searched = table == "element_instance" && by_index >= 1_000;
            assert!(!is_searched, "{by_index} searches for inner elements");
            let expected = if table == "process_instance" {
                1
            } else {
                10_000
            };
            assert_eq!(deleted, expected, "{table}");
        }
        let states: Vec<(String, i64)> = sqlx::query_as(
            "SELECT state, count(*) FROM hist_element_instance WHERE process_instance_id = $1
             GROUP BY state ORDER BY state",
        )
        .bind(INSTANCE)
        .fetch_all(&mut *transaction)
        .await
        .expect("the history");
        let count = |state: &str, count| (state.to_owned(), count);
        assert_eq!(
            states,
            [count("canceled", 10_000), count("completed", 20_000)]
        );
        let (variables, terminated): (i64, bool) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM hist_variable), state = 'terminated'
             FROM hist_process_instance WHERE id = $1",
        )
        .bind(INSTANCE)
        .fetch_one(&mut *transaction)
        .await
        .expect("the history");
        // The variables of `MANY` belong to elements.
        assert_eq!((variables, terminated), (0, true));
    })
    .await;
}

/// A loop can go on for years. A command reads only the rows of the history that it
/// changes, however many the instance has.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_long_history_does_not_slow_a_command_down() {
    with_store(async |pool| {
        let definition = process(&external_task("A", ""), "S>A A>A");
        // The plan is made for the first command, when the tables are empty.
        let mut connection = pool.acquire().await.expect("a connection");
        let start = Command::Start(Start::default());
        let mut outcome = run(&definition, InstanceState::new(INSTANCE), start).expect("it starts");
        for round in 0..10 {
            let is_long = round == 9;
            if is_long {
                sqlx::raw_sql(AssertSqlSafe(format!(
                    "{LONG_HISTORY} {LATER_PARTITIONS}
                     ANALYZE hist_process_instance, hist_element_instance;"
                )))
                .execute(&mut *connection)
                .await
                .expect("a long history");
            }
            let mut transaction = begin(&mut connection).await.expect("a transaction");
            let read = async |transaction: &mut PgTransaction<'_>| -> i64 {
                sqlx::query_scalar(
                    "SELECT sum(coalesce(idx_tup_fetch, 0) + seq_tup_read)::bigint
                     FROM pg_stat_xact_user_tables
                     WHERE schemaname = current_schema() AND relname LIKE 'hist\\_%'",
                )
                .fetch_one(&mut **transaction)
                .await
                .expect("the statistics")
            };
            let before = read(&mut transaction).await;
            store(&mut transaction, DEFINITION, &definition, &outcome)
                .await
                .expect("stored");
            let read = read(&mut transaction).await - before;
            assert!(read <= 1, "{read} rows are read in round {round}");
            transaction.commit().await.expect("a commit");
            let command = Command::CompleteExternalTask {
                element_instance: *outcome.state.elements.keys().next().expect("a task"),
                variables: BTreeMap::new(),
                local_variables: BTreeMap::new(),
            };
            outcome = run(&definition, outcome.state, command).expect("it goes on");
        }
    })
    .await;
}

/// An earlier version has written the instance, or somebody has deleted rows. The
/// history then has gaps, but the instance goes on and can be canceled.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn missing_rows_of_the_history_stop_no_instance() {
    with_store(async |pool| {
        for table in ["hist_process_instance", "hist_element_instance"] {
            for cancel in [false, true] {
                let definition = process(&external_task("A", ""), "S>A A>E");
                let start = Start {
                    variables: [("v".into(), variable(VariableValue::Null))].into(),
                    ..Start::default()
                };
                let mut instance = Stored::start(&pool, definition, start).await;
                sqlx::query(AssertSqlSafe(format!("DELETE FROM {table}")))
                    .execute(&pool)
                    .await
                    .expect("deleted");
                if cancel {
                    instance.run(Command::Cancel).await;
                } else {
                    instance.go_on("A").await;
                }
                let variables: i64 = sqlx::query_scalar("SELECT count(*) FROM hist_variable")
                    .fetch_one(&pool)
                    .await
                    .expect("a count");
                assert_eq!(variables, 1);
                sqlx::raw_sql(
                    "DELETE FROM hist_process_instance; DELETE FROM hist_element_instance;
                     DELETE FROM hist_variable;",
                )
                .execute(&pool)
                .await
                .expect("deleted");
            }
        }
    })
    .await;
}

/// After five runs, PostgreSQL can keep one plan for all numbers of rows. If most
/// instances are small, it must not compare each row of a large one with the whole
/// list of changes. Small tables tempt it to read them all.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn each_list_of_changes_is_read_once_in_a_large_instance() {
    for instances in ["500", "2000", "50000"] {
        with_store(async |pool| {
            let mut connection = pool.acquire().await.expect("a connection");
            // Statistics that say one row per instance, before the large one.
            let small = MANY
                .replace("100000)", &format!("{instances})"))
                .replace("10000 ELSE", "1 ELSE");
            assert_ne!(small, MANY);
            let large = "
                INSERT INTO element_instance
                    (id, process_instance_id, element_id, element_type, kind)
                SELECT gen_random_uuid(), '00000000-0000-0001-0000-000000000000', 'B', 'task', 'join'
                FROM generate_series(1, 2000);
                INSERT INTO variable (id, process_instance_id, scope_id, name, type, size, json_size)
                SELECT id, process_instance_id, id, 'v', 'null', 65, 4
                FROM element_instance WHERE element_id = 'B';
                SET plan_cache_mode = force_generic_plan;";
            let all_parts = Shape {
                is_new: false,
                external_tasks: true,
                user_tasks: true,
                jobs: true,
                variables: true,
            };
            // No shape reads $2 and only a new instance reads $6, so their types cannot be
            // inferred.
            let prepare = format!(
                "PREPARE command (uuid, boolean, uuid, text, text, text) AS {}",
                all_parts.statement()
            );
            for sql in [small, large.into(), prepare] {
                sqlx::raw_sql(AssertSqlSafe(sql))
                    .execute(&mut *connection)
                    .await
                    .expect("prepared");
            }
            let [changed, deleted]: [String; 2] = sqlx::query_scalar(
                "SELECT quote_literal(array_agg(id)::text) FROM (
                     SELECT id, row_number() OVER () % 2 AS half
                     FROM element_instance WHERE element_id = 'B') e
                 GROUP BY half",
            )
            .fetch_all(&mut *connection)
            .await
            .expect("the elements")
            .try_into()
            .expect("two halves");
            let mut values = vec!["NULL".to_owned(); 82];
            let mut set = |number: usize, value: &str| values[number - 1] = value.to_owned();
            let all = |value| format!("array_fill({value}, ARRAY[1000])");
            set(1, &format!("'{INSTANCE}'"));
            set(7, "false");
            set(8, "0");
            set(9, "0");
            set(10, "now()");
            set(18, &changed);
            set(19, &all("'join'::text"));
            set(22, &deleted);
            set(51, &changed);
            set(52, &all("'v'::text"));
            set(53, &all("'null'::text"));
            set(55, &all("65::bigint"));
            set(56, &all("4::bigint"));
            set(57, &deleted);
            set(58, &all("'v'::text"));
            let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF) EXECUTE command ({})",
                values.join(", ")
            )))
            .fetch_all(&mut *connection)
            .await
            .expect("a plan");
            let lists: Vec<_> = plan
                .iter()
                .filter(|line| line.contains("Function Scan on n"))
                .collect();
            let plan = plan.join("\n");
            assert!(lists.len() >= 4, "{plan}");
            for list in lists {
                let once = list.contains("loops=1)") || list.contains("never executed");
                assert!(once, "{instances} instances: {list}\n{plan}");
            }
            // In large tables, rows are found by an index.
            let sequential = plan.contains("Seq Scan");
            assert!(instances != "50000" || !sequential, "{plan}");
            let left: [i64; 8] = rows(&mut connection).await;
            let instances: i64 = instances.parse().expect("a number");
            assert_eq!(left[1], instances + 1 + 1_000, "elements");
            let left: i64 = sqlx::query_scalar("SELECT count(*) FROM variable WHERE revision > 1")
                .fetch_one(&mut *connection)
                .await
                .expect("a count");
            assert_eq!(left, 1_000, "changed variables");
        })
        .await;
    }
}
