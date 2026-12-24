//! Measures commands with a process of three external tasks (NFR-1).
//!
//! ```sh
//! AGATA_TEST_DATABASE_URL=postgres://agata:agata@localhost/agata_test \
//!     cargo run --release -p agata-engine --example measure -- [seconds] [callers]
//! ```
//!
//! For a number that says something about NFR-1, PostgreSQL has to run on another
//! machine: name it in the URL. The tables are in a schema of their own, which is
//! dropped at the end. `AGATA_MEASURE_SQL` is run once the tables are there, for
//! example to try another `fillfactor`.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agata_engine::core::{Command, CommandLimits, Ctx, Start, execute};
use agata_engine::id::new_id;
use agata_engine::runtime::{ModelFile, NewDeployment, load, lock, store};
use agata_engine::variable::{Variable, VariableValue};
use agata_engine::{Engine, EngineConfig, SystemClock};
use agata_store_pg::begin;
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use tokio::task::JoinSet;
use uuid::Uuid;

type Failure = Box<dyn Error + Send + Sync>;
type Variables = BTreeMap<String, Variable>;

const MODEL: &str = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>
<bpmn:serviceTask id="A" camunda:type="external" camunda:topic="a"/>
<bpmn:serviceTask id="B" camunda:type="external" camunda:topic="b"/>
<bpmn:serviceTask id="C" camunda:type="external" camunda:topic="c"/>
<bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
<bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="B"/>
<bpmn:sequenceFlow id="f3" sourceRef="B" targetRef="C"/>
<bpmn:sequenceFlow id="f4" sourceRef="C" targetRef="E"/>
</bpmn:process></bpmn:definitions>"#;

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut arguments = std::env::args().skip(1);
    let seconds = arguments.next().map_or(Ok(10), |text| text.parse())?;
    let callers = arguments.next().map_or(Ok(32), |text| text.parse())?;
    let url = std::env::var("AGATA_TEST_DATABASE_URL")?;
    let schema = format!("measure_{}", new_id().simple());
    let result = measure(&url, &schema, Duration::from_secs(seconds), callers).await;
    let mut connection = PgConnection::connect(&url).await?;
    let drop = AssertSqlSafe(format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"));
    sqlx::raw_sql(drop).execute(&mut connection).await?;
    result
}

async fn measure(url: &str, schema: &str, time: Duration, callers: usize) -> Result<(), Failure> {
    let engine = Engine::start(EngineConfig {
        database_url: url.into(),
        schema: schema.into(),
        ..EngineConfig::default()
    })
    .await?;
    if let Ok(sql) = std::env::var("AGATA_MEASURE_SQL") {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(engine.pool())
            .await?;
    }
    let file = ModelFile {
        name: "p.bpmn".into(),
        content: MODEL.into(),
    };
    let new = NewDeployment {
        name: "measure".into(),
        files: vec![file],
    };
    let definition = engine.deployments().deploy(new).await?.definitions[0].id;
    let limits = agata_engine::feel::Limits::default();
    let text = VariableValue::String("x".repeat(100).into());
    let mut variables = Variables::new();
    for n in 0..5 {
        let value = if n % 2 == 0 {
            text.clone()
        } else {
            VariableValue::Integer(n)
        };
        variables.insert(format!("v{n}"), Variable::new(value, &limits)?);
    }

    steps(&engine, definition, &variables).await?;
    let node = Arc::new(Node {
        engine,
        definition,
        variables,
    });
    for tasks in [0, 3] {
        load_test(&node, tasks, time, callers).await?;
    }
    node.engine.shutdown().await;
    node.engine.pool().close().await;
    Ok(())
}

struct Node {
    engine: Engine,
    definition: Uuid,
    variables: Variables,
}

impl Node {
    /// Starts an instance and completes this many of its tasks. Returns how long
    /// each command took.
    async fn instance(&self, tasks: usize) -> Result<Vec<Duration>, Failure> {
        let commands = self.engine.commands();
        let mut times = Vec::with_capacity(tasks + 1);
        let start = Start {
            variables: self.variables.clone(),
            ..Start::default()
        };
        let begin = Instant::now();
        let instance = commands.start(self.definition, start).await?.instance;
        times.push(begin.elapsed());
        for _ in 0..tasks {
            // Stands for the worker that fetches the task.
            let task = "SELECT id FROM external_task WHERE process_instance_id = $1";
            let task: Uuid = sqlx::query_scalar(task)
                .bind(instance)
                .fetch_one(self.engine.pool())
                .await?;
            let begin = Instant::now();
            commands
                .complete_external_task(task, Variables::new(), Variables::new())
                .await?;
            times.push(begin.elapsed());
        }
        Ok(times)
    }
}

/// Many callers at once, each with one instance after another.
async fn load_test(
    node: &Arc<Node>,
    tasks: usize,
    time: Duration,
    callers: usize,
) -> Result<(), Failure> {
    let before = node.engine.commands().waited();
    let begin = Instant::now();
    let mut running = JoinSet::new();
    for _ in 0..callers {
        let node = node.clone();
        running.spawn(async move {
            let mut times = Vec::new();
            while begin.elapsed() < time {
                times.extend(node.instance(tasks).await?);
            }
            Ok::<_, Failure>(times)
        });
    }
    let mut times = Vec::new();
    while let Some(caller) = running.join_next().await {
        times.extend(caller??);
    }
    let seconds = begin.elapsed().as_secs_f64();
    times.sort_unstable();
    let commands = times.len();
    println!(
        "{tasks} tasks, {callers} callers: {:.0} instances/s, {:.0} commands/s, median {:?}, p99 {:?}",
        (commands / (tasks + 1)) as f64 / seconds,
        commands as f64 / seconds,
        times.get(commands / 2).copied().unwrap_or_default(),
        times.get(commands * 99 / 100).copied().unwrap_or_default(),
    );
    let after = node.engine.commands().waited();
    let count = u32::try_from(commands.max(1))?;
    println!(
        "    on average {:?} for a database slot, {:?} for a computing slot, {:?} for all",
        (after.database_slots - before.database_slots) / count,
        (after.computing_slots - before.computing_slots) / count,
        times.iter().sum::<Duration>() / count,
    );
    Ok(())
}

/// The steps of a completion one by one, without anybody else.
async fn steps(engine: &Engine, id: Uuid, variables: &Variables) -> Result<(), Failure> {
    const ROUNDS: u32 = 500;
    const NAMES: [&str; 7] = [
        "acquire", "begin", "lock", "load", "compute", "write", "commit",
    ];

    let definition = engine.definitions().get(id).await?;
    let limits = CommandLimits::default();
    let ctx = Ctx {
        clock: &SystemClock,
        new_id: &new_id,
        limits: &limits,
    };
    let mut total = [Duration::ZERO; NAMES.len()];
    for _ in 0..ROUNDS {
        let start = Start {
            variables: variables.clone(),
            ..Start::default()
        };
        let instance = engine.commands().start(id, start).await?.instance;
        let mut step = 0;
        let mut last = Instant::now();
        let mut lap = || {
            total[step] += last.elapsed();
            step += 1;
            last = Instant::now();
        };
        let mut connection = engine.pool().acquire().await?;
        lap();
        let mut transaction = begin(&mut connection).await?;
        lap();
        let locked = lock(&mut transaction, instance).await?;
        let locked = locked.ok_or("the instance is locked")?;
        lap();
        let state = load(&mut transaction, &locked, &definition).await?;
        lap();
        let task = *state.elements.keys().next().ok_or("no task")?;
        let command = Command::CompleteExternalTask {
            element_instance: task,
            variables: Variables::new(),
            local_variables: Variables::new(),
        };
        let outcome = execute(&definition, state, command, &ctx)?;
        lap();
        store(&mut transaction, id, &definition, &outcome).await?;
        lap();
        transaction.commit().await?;
        lap();
    }
    for (name, time) in NAMES.iter().zip(total) {
        println!("{name}: {:?}", time / ROUNDS);
    }
    Ok(())
}
