//! A server with an engine and PostgreSQL, and requests through real connections.

// Not every test file uses all of it.
#![allow(dead_code)]

#[path = "../../../agata-store-pg/tests/common/mod.rs"]
pub mod database;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agata_engine::runtime::{CommandOptions, DeploymentOptions, JobOptions};
use agata_engine::{Engine, EngineConfig};
use agata_server::api::router;
use agata_server::http::limits::Limits;
use agata_server::http::origin::Allowed;
use agata_server::http::serve;
use agata_store_pg::{Pool, StoreConfig, connect};
use database::with_schema;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// Only a mistake takes this long.
pub const PATIENT: Duration = Duration::from_secs(60);

/// In every variable that must not come back in an error.
pub const SECRET: &str = "s3cr3t";

/// In every answer: a browser must not guess another type.
pub const NOSNIFF: &str = "x-content-type-options: nosniff";

pub struct Test {
    pub address: SocketAddr,
    pub engine: Engine,
    /// For looking at the tables.
    pub pool: Pool,
}

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub head: String,
    pub body: String,
}

impl Answer {
    #[track_caller]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("no JSON: {self:?}"))
    }

    /// Checks the form of an error, and returns it.
    #[track_caller]
    pub fn problem(&self, status: u16, code: &str) -> Value {
        assert_eq!(self.status, status, "{self:?}");
        assert!(
            self.head.contains("content-type: application/problem+json"),
            "{self:?}"
        );
        let problem = self.json();
        assert_eq!(problem["code"], code, "{self:?}");
        assert_eq!(problem["status"], status);
        assert!(problem["title"].is_string() && problem["detail"].is_string());
        assert!(!self.body.contains(SECRET), "{self:?}");
        // Trying again without looking could do the same thing twice.
        assert_eq!(
            self.head.contains("retry-after: "),
            status == 503 && code != "unknown-result",
            "{self:?}"
        );
        assert!(self.head.contains(NOSNIFF), "{self:?}");
        problem
    }

    #[track_caller]
    pub fn ok(&self, status: u16) -> Value {
        assert_eq!(self.status, status, "{self:?}");
        assert!(
            self.head.contains("content-type: application/json"),
            "{self:?}"
        );
        assert!(self.head.contains(NOSNIFF), "{self:?}");
        self.json()
    }
}

/// Sends these bytes and returns all that the server sends until it closes the
/// connection.
pub async fn exchange(address: SocketAddr, bytes: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).await.expect("a connection");
    // The server may answer before it has everything.
    let _ = stream.write_all(bytes).await;
    let mut answer = Vec::new();
    let read = stream.read_to_end(&mut answer);
    let _ = tokio::time::timeout(PATIENT, read)
        .await
        .expect("an answer in time");
    String::from_utf8(answer).expect("UTF-8")
}

pub async fn raw(address: SocketAddr, bytes: &[u8]) -> Answer {
    parse(&exchange(address, bytes).await)
}

/// As [`raw`], but tries again while the client has too many connections.
pub async fn raw_when_free(address: SocketAddr, bytes: &[u8]) -> Answer {
    loop {
        let answer = exchange(address, bytes).await;
        if !answer.is_empty() {
            return parse(&answer);
        }
    }
}

#[track_caller]
pub fn parse(answer: &str) -> Answer {
    let (head, body) = answer
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("no answer: {answer:?}"));
    let status = head.split(' ').nth(1).expect("a status");
    Answer {
        status: status.parse().expect("a number"),
        head: head.to_lowercase(),
        body: body.to_owned(),
    }
}

pub fn request(method: &str, path: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    let length = if body.is_empty() {
        String::new()
    } else {
        format!("Content-Type: application/json\r\nContent-Length: {length}\r\n")
    };
    format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{length}{headers}\r\n{body}"
    )
}

impl Test {
    pub async fn get(&self, path: &str) -> Answer {
        let request = request("GET", &format!("/api/v1{path}"), "", "");
        raw(self.address, request.as_bytes()).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Answer {
        self.post_text(path, &body.to_string()).await
    }

    pub async fn post_text(&self, path: &str, body: &str) -> Answer {
        let request = request("POST", &format!("/api/v1{path}"), "", body);
        raw(self.address, request.as_bytes()).await
    }

    /// Deploys a process `P` with these nodes, and returns the ID of its definition.
    pub async fn deploy(&self, body: &str) -> String {
        let answer = self
            .post("/deployments", &deployment(&document("P", body)))
            .await;
        let deployed = answer.ok(201);
        text(&deployed["definitions"][0]["id"])
    }

    /// Starts `P` and returns the ID of the instance.
    pub async fn start(&self, variables: Value) -> String {
        let body = json!({"definitionKey": "P", "variables": variables});
        let started = self.post("/process-instances", &body).await.ok(201);
        assert_eq!(started["state"], "active");
        text(&started["id"])
    }

    pub async fn instance(&self, id: &str) -> Value {
        self.get(&format!("/process-instances/{id}")).await.ok(200)
    }

    pub async fn sql(&self, statement: &str) {
        sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
            .execute(&self.pool)
            .await
            .expect("SQL");
    }
}

pub fn text(value: &Value) -> String {
    value.as_str().expect("a text").to_owned()
}

pub fn document(key: &str, body: &str) -> String {
    format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
<bpmn:process id="{key}" isExecutable="true">{body}</bpmn:process></bpmn:definitions>"#
    )
}

pub fn deployment(xml: &str) -> Value {
    json!({"name": "test", "files": [{"name": "p.bpmn", "content": xml}]})
}

pub async fn with_server(test: impl AsyncFnOnce(Test)) {
    with_limits(Limits::default(), CommandOptions::default(), test).await;
}

pub async fn with_limits(limits: Limits, commands: CommandOptions, test: impl AsyncFnOnce(Test)) {
    with_all(limits, commands, "Z", test).await;
}

/// A server that deploys in this time zone.
pub async fn with_zone(zone: &str, test: impl AsyncFnOnce(Test)) {
    with_all(Limits::default(), CommandOptions::default(), zone, test).await;
}

async fn with_all(
    limits: Limits,
    commands: CommandOptions,
    zone: &str,
    test: impl AsyncFnOnce(Test),
) {
    with_schema(async |config| {
        let mut deployments = DeploymentOptions::default();
        deployments.expressions.default_zone = zone.parse().expect("a zone");
        let engine = EngineConfig {
            database_url: config.database_url.clone(),
            schema: config.schema.clone(),
            // A lease has to be longer than a command waits.
            jobs: JobOptions {
                lease: commands.max_wait + JobOptions::default().lease,
                ..JobOptions::default()
            },
            commands,
            deployments,
            ..EngineConfig::default()
        };
        run(config, engine, limits, test).await;
    })
    .await;
}

pub async fn run(
    config: StoreConfig,
    engine: EngineConfig,
    limits: Limits,
    test: impl AsyncFnOnce(Test),
) {
    let engine = Engine::start(engine).await.expect("an engine");
    let pool = connect(&config).await.expect("a pool");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address");
    let limits = Arc::new(limits);
    let allowed = Allowed::new(&[], &["https://app.example.com".into()]).expect("settings");
    let app = router(engine.clone(), allowed, limits.clone());
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve(listener, app, limits, async {
        let _ = stopped.await;
    }));
    test(Test {
        address,
        engine: engine.clone(),
        pool: pool.clone(),
    })
    .await;
    let _ = stop.send(());
    tokio::time::timeout(PATIENT, server)
        .await
        .expect("the server ends")
        .expect("no panic");
    engine.shutdown().await;
    engine.pool().close().await;
    pool.close().await;
}

pub async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let start = Instant::now();
    while !done().await {
        assert!(start.elapsed() < PATIENT, "never: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub const NOBODY: &str = "019b0000-0000-7000-8000-000000000000";
