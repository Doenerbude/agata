//! Measures commands with a process of three external tasks, and jobs (NFR-1).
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
use agata_engine::services::{Caller, Completion, FetchQuery, LockedTask, TopicQuery};
use agata_engine::variable::{Numbers, Variable, VariableValue};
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

/// Three jobs, one after another.
const JOBS: &str = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
<bpmn:process id="J" isExecutable="true">
<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>
<bpmn:task id="A" camunda:asyncBefore="true"/>
<bpmn:task id="B" camunda:asyncBefore="true"/>
<bpmn:task id="C" camunda:asyncBefore="true"/>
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
    for batch in [0, 1, 10] {
        load_test(&node, batch, time, callers).await?;
    }
    jobs(&node, time, callers).await?;
    node.engine.shutdown().await;
    node.engine.pool().close().await;
    Ok(())
}

struct Node {
    engine: Engine,
    definition: Uuid,
    variables: Variables,
}

/// How long each command took.
#[derive(Default)]
struct Times {
    start: Vec<Duration>,
    fetch: Vec<Duration>,
    complete: Vec<Duration>,
}

impl Node {
    /// Starts so many instances and completes as many tasks as they have, whoever
    /// has started them. With 0, it only starts one.
    async fn work(&self, worker: &str, batch: usize, times: &mut Times) -> Result<(), Failure> {
        let services = self.engine.services();
        for _ in 0..batch.max(1) {
            let start = Start {
                variables: self.variables.clone(),
                ..Start::default()
            };
            let begin = Instant::now();
            self.engine.commands().start(self.definition, start).await?;
            times.start.push(begin.elapsed());
        }
        let mut left = 3 * batch;
        while left > 0 {
            let query = query(worker, left.min(batch));
            let begin = Instant::now();
            let room = async |_, _| Some(());
            let fetched = services.fetch_and_lock(Caller::ANONYMOUS, query, room, || Some(()));
            let (tasks, _) = fetched.await?;
            times.fetch.push(begin.elapsed());
            left -= tasks.len();
            for task in tasks {
                let completion = Completion {
                    worker: worker.into(),
                    ..Completion::default()
                };
                let begin = Instant::now();
                let caller = Caller::ANONYMOUS;
                let done = services.complete_external_task(caller, task.id, completion, ());
                done.await?;
                times.complete.push(begin.elapsed());
            }
        }
        Ok(())
    }
}

fn query(worker: &str, max_tasks: usize) -> FetchQuery {
    let topic = |topic: &str| TopicQuery {
        topic: topic.into(),
        lock: Duration::from_secs(600),
        variables: None,
    };
    FetchQuery {
        worker: worker.into(),
        max_tasks,
        // The last task first, so that instances end.
        topics: ["c", "b", "a"].map(topic).into(),
        numbers: Numbers::Json,
        wait: Duration::from_secs(1),
        max_len: 16 << 20,
        max_memory: 128 << 20,
        task_len: |_: &LockedTask| 500,
    }
}

/// Many callers at once. Each one starts instances and is a worker, too.
async fn load_test(
    node: &Arc<Node>,
    batch: usize,
    time: Duration,
    callers: usize,
) -> Result<(), Failure> {
    let begin = Instant::now();
    let mut running = JoinSet::new();
    for caller in 0..callers {
        let node = node.clone();
        running.spawn(async move {
            let mut times = Times::default();
            while begin.elapsed() < time {
                node.work(&format!("w{caller}"), batch, &mut times).await?;
            }
            Ok::<_, Failure>(times)
        });
    }
    let mut all = Times::default();
    while let Some(caller) = running.join_next().await {
        let times = caller??;
        all.start.extend(times.start);
        all.fetch.extend(times.fetch);
        all.complete.extend(times.complete);
    }
    let seconds = begin.elapsed().as_secs_f64();
    println!("{callers} callers, {batch} tasks per fetch:");
    for (name, mut times) in [
        ("start", all.start),
        ("fetch", all.fetch),
        ("complete", all.complete),
    ] {
        times.sort_unstable();
        let at = |percent| times.get(times.len() * percent / 100);
        if let (Some(median), Some(p99)) = (at(50), at(99)) {
            let rate = times.len() as f64 / seconds;
            println!("    {name}: {rate:.0}/s, median {median:?}, p99 {p99:?}");
        }
    }
    Ok(())
}

/// How long an instance with three jobs takes, alone and with many others.
async fn jobs(node: &Arc<Node>, time: Duration, callers: usize) -> Result<(), Failure> {
    let new = NewDeployment {
        name: "jobs".into(),
        files: vec![ModelFile {
            name: "j.bpmn".into(),
            content: JOBS.into(),
        }],
    };
    let definition = node.engine.deployments().deploy(new).await?.definitions[0].id;
    for callers in [1, callers] {
        let begin = Instant::now();
        let mut running = JoinSet::new();
        for _ in 0..callers {
            let node = node.clone();
            running.spawn(async move {
                let mut times = Vec::new();
                while begin.elapsed() < time {
                    let start = Start {
                        variables: node.variables.clone(),
                        ..Start::default()
                    };
                    let begin = Instant::now();
                    let started = node.engine.commands().start(definition, start).await?;
                    while is_running(&node.engine, started.instance).await? {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    times.push(begin.elapsed());
                }
                Ok::<_, Failure>(times)
            });
        }
        let mut times = Vec::new();
        while let Some(caller) = running.join_next().await {
            times.extend(caller??);
        }
        let rate = 3.0 * times.len() as f64 / begin.elapsed().as_secs_f64();
        times.sort_unstable();
        let at = |percent| times.get(times.len() * percent / 100);
        if let (Some(median), Some(p99)) = (at(50), at(99)) {
            println!(
                "{callers} instances with 3 jobs: {rate:.0} jobs/s, median {median:?}, p99 {p99:?}"
            );
        }
    }
    // All at once: the instances are there before the node has done their jobs.
    let begin = Instant::now();
    let mut starting = JoinSet::new();
    for _ in 0..callers {
        let node = node.clone();
        starting.spawn(async move {
            for _ in 0..(3_000 / callers) {
                let start = Start::default();
                node.engine.commands().start(definition, start).await?;
            }
            Ok::<_, Failure>(())
        });
    }
    while let Some(caller) = starting.join_next().await {
        caller??;
    }
    let started = begin.elapsed();
    let left = "SELECT count(*) FROM job";
    let count = || sqlx::query_scalar::<_, i64>(left).fetch_one(node.engine.pool());
    let waiting = count().await?;
    while count().await? > 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    println!(
        "{} instances at once: started after {started:?} with {waiting} jobs left, done after {:?}",
        3_000 / callers * callers,
        begin.elapsed()
    );
    Ok(())
}

async fn is_running(engine: &Engine, instance: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM process_instance WHERE id = $1)")
        .bind(instance)
        .fetch_one(engine.pool())
        .await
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
