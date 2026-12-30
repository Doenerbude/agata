//! Real `agata` processes under load that are killed and frozen at random moments. Every
//! instance ends, no step is lost, and every effect is there once (NFR-2, NFR-3).
//!
//! `AGATA_CRASH_SECONDS` sets how long there is load (20 by default), and
//! `AGATA_CRASH_SEED` the random numbers. The same seed gives the same plan, but not the
//! same run: which step a node is at depends on the machine.

#![cfg(unix)]

mod common;

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use agata_store_pg::{Pool, StoreConfig, connect};
use common::database::with_schema;
use common::{Answer, PATIENT, deployment, document, parse, request, text};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const SECONDS: &str = "AGATA_CRASH_SECONDS";
const SEED: &str = "AGATA_CRASH_SEED";

const STARTERS: u64 = 4;
const WORKERS: u64 = 8;

/// So many instances wait at most, so that the end does not take long.
const MAX_OPEN: usize = 60;

/// How long a worker has for its tasks. Those of a dead worker, or of an answer that never
/// came, wait so long.
const LOCK: Duration = Duration::from_secs(2);

/// After this time, a client asks another node. A frozen node never answers.
const CLIENT_WAITS: Duration = Duration::from_secs(3);

/// The elements that an instance passes, each one once.
const ELEMENTS: [&str; 11] = [
    "S", "A", "T", "Fork", "B1", "B2", "U1", "U2", "Join", "C", "E",
];

/// Those that add 1 to `n`: external tasks with the topic of their name, and tasks that
/// jobs run.
const TOPICS: [&str; 4] = ["A", "B1", "B2", "C"];
const JOBS: [&str; 3] = ["T", "U1", "U2"];

/// An external task, a task with a job before and after it, two of each at the same time,
/// which compete for the instance, and an external task.
fn process() -> String {
    let count = r#"<bpmn:extensionElements><camunda:inputOutput>
        <camunda:outputParameter name="n">${n + 1}</camunda:outputParameter>
        </camunda:inputOutput></bpmn:extensionElements>"#;
    let external = TOPICS.map(|id| {
        format!(
            r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="{id}">{count}</bpmn:serviceTask>"#
        )
    });
    let jobs = JOBS.map(|id| {
        format!(
            r#"<bpmn:task id="{id}" camunda:asyncBefore="true" camunda:asyncAfter="true">{count}</bpmn:task>"#
        )
    });
    let flows = [
        ("S", "A"),
        ("A", "T"),
        ("T", "Fork"),
        ("Fork", "B1"),
        ("Fork", "B2"),
        ("Fork", "U1"),
        ("Fork", "U2"),
        ("B1", "Join"),
        ("B2", "Join"),
        ("U1", "Join"),
        ("U2", "Join"),
        ("Join", "C"),
        ("C", "E"),
    ];
    let flows = flows.map(|(from, to)| {
        format!(r#"<bpmn:sequenceFlow id="{from}-{to}" sourceRef="{from}" targetRef="{to}"/>"#)
    });
    let body = format!(
        r#"<bpmn:startEvent id="S" camunda:asyncBefore="true"/><bpmn:endEvent id="E"/>
        <bpmn:parallelGateway id="Fork"/><bpmn:parallelGateway id="Join"/>{}{}{}"#,
        external.concat(),
        jobs.concat(),
        flows.concat()
    );
    document("P", &body)
}

/// Random numbers from a seed (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    fn millis(&mut self, from: u64, to: u64) -> Duration {
        Duration::from_millis(from + self.below(to - from))
    }
}

/// A server in a process of its own.
struct Node {
    child: Child,
    name: String,
    address: std::net::SocketAddr,
    log: Arc<Mutex<Vec<String>>>,
}

impl Node {
    /// Returns when it listens.
    async fn start(config: &StoreConfig) -> Self {
        let name = format!("crash-{}", Uuid::now_v7().simple());
        let mut child = Command::new(env!("CARGO_BIN_EXE_agata"))
            .env("AGATA_DATABASE_URL", &config.database_url)
            .env("AGATA_SCHEMA", &config.schema)
            .env("AGATA_MAX_CONNECTIONS", "16")
            .env("AGATA_BIND", "127.0.0.1:0")
            .env("AGATA_NODE_ID", &name)
            .env("AGATA_LOG_FORMAT", "json")
            .env("RUST_LOG", "info,sqlx=warn")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("a process");
        let log = Arc::new(Mutex::new(Vec::new()));
        let (found, address) = mpsc::channel();
        let stdout = child.stdout.take().expect("its output");
        let stderr = child.stderr.take().expect("its errors");
        keep(stdout, log.clone(), Some(found));
        keep(stderr, log.clone(), None);
        let address = tokio::task::spawn_blocking(move || address.recv_timeout(PATIENT)).await;
        let mut node = Self {
            child,
            name,
            address: ([0, 0, 0, 0], 0).into(),
            log,
        };
        node.address = address
            .expect("no panic")
            .unwrap_or_else(|_| panic!("the node does not start: {:?}", node.log.lock()));
        node
    }

    fn signal(&self, signal: &str) {
        let done = Command::new("kill")
            .args([signal, &self.child.id().to_string()])
            .status();
        assert!(done.expect("kill").success());
    }
}

impl Drop for Node {
    /// Without any chance to clean up.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Keeps the lines of a log, and sends the address of the server.
fn keep(
    from: impl Read + Send + 'static,
    log: Arc<Mutex<Vec<String>>>,
    found: Option<mpsc::Sender<std::net::SocketAddr>>,
) {
    std::thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            let entry: Value = serde_json::from_str(&line).unwrap_or_default();
            if entry["fields"]["message"] == "agata listening"
                && let Some(found) = &found
            {
                let address = text(&entry["fields"]["addr"]);
                let _ = found.send(address.parse().expect("an address"));
            }
            log.lock().expect("no panic").push(line);
        }
    });
}

/// What the clients know, and what has happened.
#[derive(Default)]
struct Seen {
    /// The business key and the instance of each start.
    started: Mutex<HashMap<String, String>>,
    /// The instance, the topic and the value of each completion that a node has confirmed,
    /// and of each one that it has refused because the task was gone or locked by others.
    confirmed: Mutex<HashMap<(String, String), String>>,
    refused: Mutex<HashSet<String>>,
    ended: AtomicUsize,
    /// Requests without a complete answer.
    unanswered: AtomicUsize,
    /// Changes whose first request had no answer, and a later one worked.
    repeated: AtomicUsize,
    forgotten: AtomicUsize,
}

struct Load {
    addresses: Mutex<Vec<std::net::SocketAddr>>,
    seen: Seen,
    /// No more starts.
    closing: AtomicBool,
    /// No more work.
    done: AtomicBool,
}

/// The whole answer, or `None` if there is none in time or the connection breaks.
async fn send(address: std::net::SocketAddr, request: &str) -> Option<Answer> {
    let exchange = async {
        let mut stream = TcpStream::connect(address).await.ok()?;
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.ok()?;
        let answer = answer.contains("\r\n\r\n").then(|| parse(&answer))?;
        let (_, length) = answer.head.split_once("content-length: ")?;
        let length: usize = length.lines().next()?.parse().ok()?;
        (answer.body.len() == length).then_some(answer)
    };
    timeout(CLIENT_WAITS, exchange).await.ok().flatten()
}

impl Load {
    async fn ask(
        &self,
        random: &mut Random,
        path: &str,
        key: &str,
        body: &Value,
    ) -> Option<Answer> {
        let address = {
            let addresses = self.addresses.lock().expect("no panic");
            addresses[random.below(addresses.len() as u64) as usize]
        };
        let header = match key {
            "" => String::new(),
            key => format!("Idempotency-Key: {key}\r\n"),
        };
        let path = format!("/api/v1{path}");
        let answer = send(address, &request("POST", &path, &header, &body.to_string())).await;
        if answer.is_none() {
            self.seen.unanswered.fetch_add(1, Relaxed);
            // A node that is dead refuses at once.
            sleep(Duration::from_millis(20)).await;
        }
        answer
    }

    /// Sends the same request to any node until one says what has happened.
    async fn change(&self, random: &mut Random, path: &str, body: &Value) -> Answer {
        let key = Uuid::now_v7().to_string();
        let begin = Instant::now();
        let mut is_open = false;
        loop {
            assert!(begin.elapsed() < PATIENT, "no answer: {path}");
            match self.ask(random, path, &key, body).await {
                None => is_open = true,
                Some(answer) if answer.status == 503 => {
                    is_open |= answer.json()["code"] == "unknown-result";
                    sleep(random.millis(20, 100)).await;
                }
                Some(answer) => {
                    if is_open && answer.status < 300 {
                        self.seen.repeated.fetch_add(1, Relaxed);
                    }
                    return answer;
                }
            }
        }
    }

    async fn start_instances(self: Arc<Self>, mut random: Random) {
        while !self.closing.load(Relaxed) {
            let started = self.seen.started.lock().expect("no panic").len();
            if started >= self.seen.ended.load(Relaxed) + MAX_OPEN {
                sleep(Duration::from_millis(20)).await;
                continue;
            }
            let business_key = Uuid::now_v7().to_string();
            let body = json!({"definitionKey": "P", "businessKey": business_key,
                "variables": {"n": {"value": 0}}});
            let answer = self.change(&mut random, "/process-instances", &body).await;
            let id = text(&answer.ok(201)["id"]);
            let mut all = self.seen.started.lock().expect("no panic");
            all.insert(business_key, id);
        }
    }

    async fn work(self: Arc<Self>, mut random: Random) {
        let topics = TOPICS.map(|topic| {
            json!({"topic": topic, "lockDuration": LOCK.as_millis() as u64, "variables": []})
        });
        while !self.done.load(Relaxed) {
            // Another worker each time: so a request that a frozen node still has cannot
            // complete a task that the same worker has got again.
            let worker = Uuid::now_v7().to_string();
            let body = json!({"workerId": worker, "maxTasks": 1 + random.below(4),
                "waitTimeout": 500, "topics": topics});
            let fetch = "/external-tasks/fetch-and-lock";
            let Some(answer) = self.ask(&mut random, fetch, "", &body).await else {
                continue;
            };
            if answer.status == 503 {
                sleep(random.millis(20, 100)).await;
                continue;
            }
            for task in answer.ok(200)["tasks"].as_array().expect("tasks") {
                match random.below(100) {
                    // The worker has died.
                    0..3 => {
                        self.seen.forgotten.fetch_add(1, Relaxed);
                        continue;
                    }
                    // It is too slow.
                    3..5 => sleep(LOCK + Duration::from_millis(50)).await,
                    _ => {}
                }
                self.complete(&mut random, &worker, task).await;
            }
        }
    }

    async fn complete(&self, random: &mut Random, worker: &str, task: &Value) {
        let topic = text(&task["topic"]);
        let value = Uuid::now_v7().to_string();
        let mut variables = json!({});
        variables[format!("by{topic}")] = json!({"value": value});
        let body = json!({"workerId": worker, "variables": variables});
        let path = format!("/external-tasks/{}/complete", text(&task["id"]));
        let answer = self.change(random, &path, &body).await;
        if matches!(answer.status, 404 | 409) {
            self.seen.refused.lock().expect("no panic").insert(value);
            return;
        }
        answer.ok(200);
        if topic == "C" {
            self.seen.ended.fetch_add(1, Relaxed);
        }
        let task = (text(&task["processInstanceId"]), topic);
        let before = self
            .seen
            .confirmed
            .lock()
            .expect("no panic")
            .insert(task, value);
        assert_eq!(before, None, "a step was confirmed twice");
    }
}

/// Counts what has happened to the nodes.
#[derive(Debug, Default)]
struct Chaos {
    kills: usize,
    freezes: usize,
}

struct Cluster<'a> {
    config: &'a StoreConfig,
    pool: &'a Pool,
    load: &'a Load,
    nodes: Vec<Node>,
    dead: Vec<String>,
    chaos: Chaos,
    logs: Vec<Arc<Mutex<Vec<String>>>>,
}

impl Cluster<'_> {
    async fn add(&mut self) {
        let node = Node::start(self.config).await;
        self.logs.push(node.log.clone());
        self.nodes.push(node);
        self.announce();
    }

    /// Clients ask only these, but they learn it as late as a load balancer does.
    fn announce(&self) {
        if !self.nodes.is_empty() {
            let addresses = self.nodes.iter().map(|node| node.address).collect();
            *self.load.addresses.lock().expect("no panic") = addresses;
        }
    }

    fn kill(&mut self, index: usize) {
        let node = self.nodes.remove(index);
        self.dead.push(node.name.clone());
        self.chaos.kills += 1;
    }

    /// Ends the leases of these nodes. It stands for the minute that they last. A frozen
    /// node can have locked the row of a job, and only goes on after this. A job gives up
    /// after four lost leases, which a long run reaches: that is not what this tests.
    async fn expire(&self, nodes: &[String]) {
        sqlx::query(
            "UPDATE job SET lock_expires_at = now(), lost_leases = least(lost_leases, 2)
             WHERE id IN
                 (SELECT id FROM job
                  WHERE split_part(lock_owner, '/', 1) = ANY($1) AND lock_expires_at > now()
                  FOR UPDATE SKIP LOCKED)",
        )
        .bind(nodes)
        .execute(self.pool)
        .await
        .expect("SQL");
    }

    /// Fails with what is left if some instances never end.
    async fn wait_for_the_end(&self, workers: &mut JoinSet<()>) {
        let begin = Instant::now();
        while number(self.pool, "SELECT count(*) FROM process_instance").await > 0 {
            if let Some(ended) = workers.try_join_next() {
                ended.expect("a worker");
            }
            if begin.elapsed() > PATIENT {
                let left: Vec<String> = sqlx::query_scalar(
                    "SELECT concat_ws(' ', i.id, e.element_id, e.state, e.join_arrivals::text,
                         'job', j.retries, j.lost_leases, j.error_code, j.lock_owner,
                         'task', t.retries, t.worker_id)
                     FROM process_instance i LEFT JOIN element_instance e ON e.process_instance_id = i.id
                     LEFT JOIN job j ON j.element_instance_id = e.id
                     LEFT JOIN external_task t ON t.id = e.id
                     ORDER BY i.id, e.element_id LIMIT 50",
                )
                .fetch_all(self.pool)
                .await
                .expect("what is left");
                panic!("these instances never end:\n{}", left.join("\n"));
            }
            self.expire(&self.dead).await;
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// None has ended by itself.
    fn assert_alive(&mut self) {
        for node in &mut self.nodes {
            let ended = node.child.try_wait().expect("a state");
            assert!(ended.is_none(), "{} has ended: {ended:?}", node.name);
        }
    }

    /// One of the nodes, or all of them, dies or stands still for a moment. The first two
    /// times, one stands still and one dies, so every run has both.
    async fn strike(&mut self, random: &mut Random) {
        self.assert_alive();
        let index = random.below(self.nodes.len() as u64) as usize;
        let kind = random.below(100);
        let kind = match (self.chaos.freezes, self.chaos.kills) {
            (0, _) => 99,
            (_, 0) => 15,
            _ => kind,
        };
        match kind {
            0..15 => {
                while !self.nodes.is_empty() {
                    self.kill(0);
                }
            }
            15..65 => self.kill(index),
            _ => {
                self.chaos.freezes += 1;
                self.nodes[index].signal("-STOP");
                sleep(random.millis(0, 500)).await;
                self.expire(&[self.nodes[index].name.clone()]).await;
                sleep(random.millis(0, 1500)).await;
                if random.below(4) == 0 {
                    self.kill(index);
                } else {
                    self.nodes[index].signal("-CONT");
                }
            }
        }
        sleep(random.millis(0, 500)).await;
        self.expire(&self.dead).await;
        while self.nodes.len() < 2 {
            self.add().await;
        }
    }
}

async fn number(pool: &Pool, statement: &str) -> i64 {
    sqlx::query_scalar(AssertSqlSafe(statement.to_owned()))
        .fetch_one(pool)
        .await
        .expect("a number")
}

/// Compares the database with what the clients know.
async fn check(pool: &Pool, seen: &Seen) {
    let tables = [
        "process_instance",
        "element_instance",
        "variable",
        "external_task",
        "job",
    ];
    for table in tables {
        let left = number(pool, &format!("SELECT count(*) FROM {table}")).await;
        assert_eq!(left, 0, "{table}");
    }

    let started = seen.started.lock().expect("no panic").clone();
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT business_key, id::text, state FROM hist_process_instance ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .expect("the instances");
    assert_eq!(rows.len(), started.len(), "one instance for each start");
    for (business_key, id, state) in rows {
        assert_eq!(started.get(&business_key), Some(&id));
        assert_eq!(state, "completed", "{id}");
    }

    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT process_instance_id::text, element_id, count(*),
                count(*) FILTER (WHERE state = 'completed' AND ended_at IS NOT NULL)
         FROM hist_element_instance GROUP BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .expect("the elements");
    let mut passed: HashMap<String, HashSet<String>> = HashMap::new();
    for (instance, element, count, ended) in rows {
        assert_eq!((count, ended), (1, 1), "{element} of {instance}");
        passed.entry(instance).or_default().insert(element);
    }
    let all = HashSet::from(ELEMENTS.map(String::from));
    for instance in started.values() {
        assert_eq!(passed.get(instance), Some(&all), "{instance}");
    }

    let rows: Vec<(String, String, Value)> =
        sqlx::query_as("SELECT process_instance_id::text, name, value FROM hist_variable")
            .fetch_all(pool)
            .await
            .expect("the variables");
    let count = rows.len();
    let variables: HashMap<_, _> = rows
        .into_iter()
        .map(|(instance, name, value)| ((instance, name), value))
        .collect();
    assert_eq!(count, variables.len(), "each variable once");
    let steps = json!(TOPICS.len() + JOBS.len());
    let confirmed = seen.confirmed.lock().expect("no panic");
    let refused = seen.refused.lock().expect("no panic");
    for instance in started.values() {
        let variable = |name: String| variables.get(&(instance.clone(), name));
        assert_eq!(variable("n".into()), Some(&steps), "steps of {instance}");
        for topic in TOPICS {
            let value = variable(format!("by{topic}")).and_then(Value::as_str);
            let value = value.unwrap_or_else(|| panic!("no result of {topic} of {instance}"));
            assert!(!refused.contains(value), "{topic} of {instance}: refused");
            let known = confirmed.get(&(instance.clone(), topic.into()));
            assert_eq!(
                known.map(String::as_str),
                Some(value),
                "{topic} of {instance}"
            );
        }
    }
}

/// Tests do not capture this, unlike `eprintln!`: a run that hangs or is killed says its
/// seed, too.
fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

fn setting(name: &str) -> Option<u64> {
    let value = std::env::var(name).ok().filter(|value| !value.is_empty())?;
    Some(
        value
            .parse()
            .unwrap_or_else(|_| panic!("{name} is no number")),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs PostgreSQL"]
async fn every_effect_is_there_once_whenever_nodes_die() {
    let seed = setting(SEED).unwrap_or_else(|| Uuid::now_v7().as_u128() as u64);
    let time = Duration::from_secs(setting(SECONDS).unwrap_or(20));
    say(&format!("{SEED}={seed} {SECONDS}={}", time.as_secs()));
    let begin = Instant::now();
    with_schema(async |config| {
        let first = Node::start(&config).await;
        let pool = connect(&config).await.expect("a pool");
        // What the rows do not show at the end.
        sqlx::raw_sql(
            "CREATE TABLE lost (job uuid);
             CREATE FUNCTION note_lost() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO lost VALUES (NEW.id);
                 RETURN NULL;
             END $$;
             CREATE TRIGGER note_lost AFTER UPDATE ON job FOR EACH ROW
                 WHEN (NEW.lost_leases > OLD.lost_leases) EXECUTE FUNCTION note_lost()",
        )
        .execute(&pool)
        .await
        .expect("SQL");
        let model = request("POST", "/api/v1/deployments", "", &deployment(&process()).to_string());
        send(first.address, &model).await.expect("an answer").ok(201);

        let load = Arc::new(Load {
            addresses: Mutex::default(),
            seen: Seen::default(),
            closing: AtomicBool::new(false),
            done: AtomicBool::new(false),
        });
        let mut cluster = Cluster {
            config: &config,
            pool: &pool,
            load: &load,
            logs: vec![first.log.clone()],
            nodes: vec![first],
            dead: Vec::new(),
            chaos: Chaos::default(),
        };
        cluster.add().await;

        let mut random = Random(seed);
        let mut starters = JoinSet::new();
        for _ in 0..STARTERS {
            starters.spawn(load.clone().start_instances(Random(random.next())));
        }
        let mut workers = JoinSet::new();
        for _ in 0..WORKERS {
            workers.spawn(load.clone().work(Random(random.next())));
        }
        let loaded = Instant::now();
        while loaded.elapsed() < time {
            sleep(random.millis(100, 1500)).await;
            cluster.strike(&mut random).await;
        }
        load.closing.store(true, Relaxed);
        while let Some(ended) = starters.join_next().await {
            ended.expect("a client");
        }
        cluster.wait_for_the_end(&mut workers).await;
        load.done.store(true, Relaxed);
        while let Some(ended) = workers.join_next().await {
            ended.expect("a worker");
        }

        let seen = &load.seen;
        let instances = seen.started.lock().expect("no panic").len();
        let lost = number(&pool, "SELECT count(*) FROM lost").await;
        let most = "SELECT coalesce(max(n), 0) FROM (SELECT count(*) AS n FROM lost GROUP BY job) l";
        let most = number(&pool, most).await;
        say(&format!(
            "{instances} instances, {:?}, {lost} leases lost (at most {most} of one job), \
             {} requests without an answer, {} changes repeated, {} refused, {} tasks forgotten, {:?}",
            cluster.chaos,
            seen.unanswered.load(Relaxed),
            seen.repeated.load(Relaxed),
            seen.refused.lock().expect("no panic").len(),
            seen.forgotten.load(Relaxed),
            begin.elapsed()
        ));
        cluster.assert_alive();
        check(&pool, seen).await;
        for log in &cluster.logs {
            for line in log.lock().expect("no panic").iter() {
                assert!(!line.contains("panicked"), "{line}");
            }
        }
        // Otherwise the test has tested nothing.
        let Chaos { kills, freezes } = cluster.chaos;
        assert!(kills > 0 && freezes > 0 && instances > 0 && lost > 0);
        assert!(seen.repeated.load(Relaxed) > 0, "no change was repeated");
        pool.close().await;
    })
    .await;
}
