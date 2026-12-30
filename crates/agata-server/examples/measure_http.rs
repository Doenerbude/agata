//! Measures `agata` processes over HTTP with a process of three external tasks: instances
//! per second and the time of single reads, with one and with two nodes (NFR-1), and the
//! time to start and the memory of an idle node (NFR-4, on Linux).
//!
//! ```sh
//! cargo build --release -p agata-server
//! AGATA_TEST_DATABASE_URL=postgres://agata:agata@localhost/agata_test \
//!     cargo run --release -p agata-server --example measure_http -- \
//!     [seconds] [rounds] [callers] [tasks per fetch]
//! ```
//!
//! For a number that says something about NFR-1, PostgreSQL and this program have to run
//! on other machines than the nodes. The tables are in a schema of their own, which is
//! dropped at the end.

use std::error::Error;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use agata_engine::id::new_id;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::JoinSet;
use tokio::time::sleep;

type Failure = Box<dyn Error + Send + Sync>;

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

/// For the instance that is read: no worker ends it.
const READ: &str = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="R" isExecutable="true">
<bpmn:startEvent id="S"/><bpmn:userTask id="U"/>
<bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="U"/>
</bpmn:process></bpmn:definitions>"#;

/// How many clients read an instance, and how long each one pauses after it.
const READERS: usize = 4;
const READ_PAUSE: Duration = Duration::from_millis(20);

const STARTS: usize = 10;
const IDLE: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut arguments = std::env::args().skip(1);
    let mut next = |default| arguments.next().map_or(Ok(default), |text| text.parse());
    let time = Duration::from_secs(next(10)?);
    let (rounds, callers, batch) = (next(4)?, next(32)?, next(10)?);
    let url = std::env::var("AGATA_TEST_DATABASE_URL")?;
    let schema = format!("measure_{}", new_id().simple());
    let result = async {
        starts(&url, &schema).await?;
        println!("only reads:");
        load_test(&url, &schema, 1, time, 0, batch).await?;
        println!("{callers} callers, {batch} tasks per fetch:");
        for round in 0..rounds {
            // In turns, because the machine is not the same all the time.
            for nodes in if round % 2 == 0 { [1, 2] } else { [2, 1] } {
                load_test(&url, &schema, nodes, time, callers as usize, batch).await?;
            }
        }
        Ok(())
    };
    let result = result.await;
    let mut connection = PgConnection::connect(&url).await?;
    let drop = AssertSqlSafe(format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"));
    sqlx::raw_sql(drop).execute(&mut connection).await?;
    result
}

/// The server in a process of its own, with its default settings.
struct Node {
    child: Child,
    address: SocketAddr,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Node {
    /// Returns when it is ready, and how long that took.
    async fn start(url: &str, schema: &str) -> Result<(Self, Duration), Failure> {
        // Examples are in a directory next to the binary.
        let mut agata: PathBuf = std::env::current_exe()?;
        agata.pop();
        agata.pop();
        agata.push("agata");
        let begin = Instant::now();
        let mut child = Command::new(agata)
            .env("AGATA_DATABASE_URL", url)
            .env("AGATA_SCHEMA", schema)
            .env("AGATA_BIND", "127.0.0.1:0")
            .env("AGATA_LOG_FORMAT", "json")
            .stdout(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("no output")?).lines();
        let address = lines.by_ref().map_while(Result::ok).find_map(|line| {
            let entry: Value = serde_json::from_str(&line).ok()?;
            entry["fields"]["addr"].as_str()?.parse().ok()
        });
        std::thread::spawn(move || lines.for_each(drop));
        let node = Self {
            child,
            address: address.ok_or("the node does not start")?,
        };
        let mut client = Client::connect(node.address, 1).await?;
        client.ask("GET", "/health/ready", None).await?;
        Ok((node, begin.elapsed()))
    }

    /// The memory in MiB that is not shared with files, and all of it.
    fn memory(&self) -> Result<String, Failure> {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id()))?;
        let of = |name| {
            let line = status.lines().find(|line| line.starts_with(name));
            let kib = line.and_then(|line| line.split_whitespace().nth(1)?.parse::<f64>().ok());
            kib.map_or("?".into(), |kib| format!("{:.1}", kib / 1024.0))
        };
        Ok(format!(
            "{} MiB, {} of them anonymous",
            of("VmRSS"),
            of("RssAnon")
        ))
    }
}

/// One connection that stays open.
struct Client(tokio::io::BufReader<TcpStream>);

impl Client {
    /// Each `number` has an address of its own, because the server has limits for each.
    async fn connect(address: SocketAddr, number: usize) -> Result<Self, Failure> {
        let socket = TcpSocket::new_v4()?;
        let own = Ipv4Addr::new(127, 0, 1, u8::try_from(number + 1)?);
        socket.bind((own, 0).into())?;
        let stream = socket.connect(address).await?;
        stream.set_nodelay(true)?;
        Ok(Self(tokio::io::BufReader::new(stream)))
    }

    async fn ask(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failure> {
        let body = body.map(Value::to_string).unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        self.0.write_all(request.as_bytes()).await?;
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if self.0.read_line(&mut head).await? == 0 {
                return Err("the connection has ended".into());
            }
        }
        let head = head.to_lowercase();
        let length = head.split_once("content-length: ").map(|(_, rest)| rest);
        let length = length.and_then(|rest| rest.lines().next()).unwrap_or("0");
        let mut answer = vec![0; length.parse()?];
        self.0.read_exact(&mut answer).await?;
        if !head.starts_with("http/1.1 2") {
            return Err(format!("{path}: {head}{}", String::from_utf8_lossy(&answer)).into());
        }
        if answer.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&answer)?)
    }

    async fn start_instance(&mut self, key: &str) -> Result<String, Failure> {
        let text = json!({"value": "x".repeat(100)});
        let body = json!({"definitionKey": key, "businessKey": new_id().to_string(),
            "variables": {"v0": text, "v1": {"value": 1}, "v2": text, "v3": {"value": 3}, "v4": text}});
        let started = self.ask("POST", "/api/v1/process-instances", Some(&body));
        let started = started.await?;
        Ok(started["id"].as_str().ok_or("no ID")?.into())
    }

    /// Starts so many instances and completes as many tasks as they have, whoever has
    /// started them.
    async fn work(&mut self, worker: &str, batch: u64) -> Result<(), Failure> {
        for _ in 0..batch {
            self.start_instance("P").await?;
        }
        let mut left = 3 * batch;
        while left > 0 {
            // The last task first, so that instances end.
            let topics =
                ["c", "b", "a"].map(|topic| json!({"topic": topic, "lockDuration": 600_000}));
            let body = json!({"workerId": worker, "maxTasks": left.min(batch), "waitTimeout": 1000,
                "topics": topics});
            let fetched = self
                .ask("POST", "/api/v1/external-tasks/fetch-and-lock", Some(&body))
                .await?;
            for task in fetched["tasks"].as_array().ok_or("no tasks")? {
                let id = task["id"].as_str().ok_or("no ID")?;
                let path = format!("/api/v1/external-tasks/{id}/complete");
                self.ask("POST", &path, Some(&json!({"workerId": worker})))
                    .await?;
                left -= 1;
            }
        }
        Ok(())
    }
}

/// How long a node takes to start, and its memory when it has nothing to do.
async fn starts(url: &str, schema: &str) -> Result<(), Failure> {
    let (first, time) = Node::start(url, schema).await?;
    println!("start with an empty database: {time:?}");
    drop(first);
    let mut times = Vec::new();
    for _ in 0..STARTS {
        times.push(Node::start(url, schema).await?.1);
    }
    times.sort_unstable();
    println!(
        "{STARTS} other starts: median {:?}, {:?} to {:?}",
        times[STARTS / 2],
        times[0],
        times[STARTS - 1]
    );
    let (node, _) = Node::start(url, schema).await?;
    sleep(IDLE).await;
    println!("idle for {IDLE:?}: {}", node.memory()?);
    Ok(())
}

/// Many callers at once, each of which starts instances and is a worker, too, and others
/// that read.
async fn load_test(
    url: &str,
    schema: &str,
    count: usize,
    time: Duration,
    callers: usize,
    batch: u64,
) -> Result<(), Failure> {
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(Node::start(url, schema).await?.0);
    }
    let address = |n: usize| nodes[n % count].address;
    let mut client = Client::connect(address(0), 1).await?;
    let model = json!({"name": "measure", "files": [
        {"name": "p.bpmn", "content": MODEL}, {"name": "r.bpmn", "content": READ}]});
    client
        .ask("POST", "/api/v1/deployments", Some(&model))
        .await?;
    // Every node has the definition and connections before the time begins.
    for n in 0..count {
        Client::connect(address(n), 1)
            .await?
            .work("first", 20)
            .await?;
    }
    let instance = client.start_instance("R").await?;

    let begin = Instant::now();
    let mut working = JoinSet::new();
    for caller in 0..callers {
        let address = address(caller);
        working.spawn(async move {
            let mut client = Client::connect(address, caller + 1).await?;
            let mut instances = 0;
            while begin.elapsed() < time {
                client.work(&format!("w{caller}"), batch).await?;
                instances += batch;
            }
            Ok::<_, Failure>(instances)
        });
    }
    let mut reading = JoinSet::new();
    for reader in 0..READERS {
        let address = address(reader);
        let path = format!("/api/v1/process-instances/{instance}");
        reading.spawn(async move {
            let mut client = Client::connect(address, callers + reader + 1).await?;
            let mut times = Vec::new();
            while begin.elapsed() < time {
                sleep(READ_PAUSE).await;
                let begin = Instant::now();
                client.ask("GET", &path, None).await?;
                times.push(begin.elapsed());
            }
            Ok::<_, Failure>(times)
        });
    }
    let mut instances = 0;
    while let Some(caller) = working.join_next().await {
        instances += caller??;
    }
    let rate = instances as f64 / begin.elapsed().as_secs_f64();
    let mut times = Vec::new();
    while let Some(reader) = reading.join_next().await {
        times.extend(reader??);
    }
    times.sort_unstable();
    let at = |percent| times.get(times.len() * percent / 100);
    if let (Some(median), Some(p99)) = (at(50), at(99)) {
        println!(
            "nodes: {count}, {rate:.0} instances/s, {} reads: median {median:.1?}, p99 {p99:.1?}; memory of a node {}",
            times.len(),
            nodes[0].memory()?
        );
    }
    Ok(())
}
