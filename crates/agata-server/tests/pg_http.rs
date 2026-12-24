//! The REST API through real connections and PostgreSQL (ADR-0068, ADR-0069).

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agata_engine::runtime::CommandOptions;
use agata_engine::{Engine, EngineConfig};
use agata_server::api::router;
use agata_server::http::limits::Limits;
use agata_server::http::origin::Allowed;
use agata_server::http::serve;
use agata_store_pg::{Pool, StoreConfig, connect};
use database::{forward, with_options, with_schema};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::oneshot;

/// Only a mistake takes this long.
const PATIENT: Duration = Duration::from_secs(60);

/// In every variable that must not come back in an error.
const SECRET: &str = "s3cr3t";

/// In every answer: a browser must not guess another type.
const NOSNIFF: &str = "x-content-type-options: nosniff";

struct Test {
    address: SocketAddr,
    engine: Engine,
    /// For looking at the tables.
    pool: Pool,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    #[track_caller]
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("no JSON: {self:?}"))
    }

    /// Checks the form of an error, and returns it.
    #[track_caller]
    fn problem(&self, status: u16, code: &str) -> Value {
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
    fn ok(&self, status: u16) -> Value {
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
async fn exchange(address: SocketAddr, bytes: &[u8]) -> String {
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

async fn raw(address: SocketAddr, bytes: &[u8]) -> Answer {
    parse(&exchange(address, bytes).await)
}

/// As [`raw`], but tries again while the client has too many connections.
async fn raw_when_free(address: SocketAddr, bytes: &[u8]) -> Answer {
    loop {
        let answer = exchange(address, bytes).await;
        if !answer.is_empty() {
            return parse(&answer);
        }
    }
}

#[track_caller]
fn parse(answer: &str) -> Answer {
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

fn request(method: &str, path: &str, headers: &str, body: &str) -> String {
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
    async fn get(&self, path: &str) -> Answer {
        let request = request("GET", &format!("/api/v1{path}"), "", "");
        raw(self.address, request.as_bytes()).await
    }

    async fn post(&self, path: &str, body: &Value) -> Answer {
        self.post_text(path, &body.to_string()).await
    }

    async fn post_text(&self, path: &str, body: &str) -> Answer {
        let request = request("POST", &format!("/api/v1{path}"), "", body);
        raw(self.address, request.as_bytes()).await
    }

    /// Deploys a process `P` with these nodes, and returns the ID of its definition.
    async fn deploy(&self, body: &str) -> String {
        let answer = self
            .post("/deployments", &deployment(&document("P", body)))
            .await;
        let deployed = answer.ok(201);
        text(&deployed["definitions"][0]["id"])
    }

    /// Starts `P` and returns the ID of the instance.
    async fn start(&self, variables: Value) -> String {
        let body = json!({"definitionKey": "P", "variables": variables});
        let started = self.post("/process-instances", &body).await.ok(201);
        assert_eq!(started["state"], "active");
        text(&started["id"])
    }

    async fn instance(&self, id: &str) -> Value {
        self.get(&format!("/process-instances/{id}")).await.ok(200)
    }

    async fn sql(&self, statement: &str) {
        sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
            .execute(&self.pool)
            .await
            .expect("SQL");
    }
}

fn text(value: &Value) -> String {
    value.as_str().expect("a text").to_owned()
}

fn document(key: &str, body: &str) -> String {
    format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
<bpmn:process id="{key}" isExecutable="true">{body}</bpmn:process></bpmn:definitions>"#
    )
}

fn deployment(xml: &str) -> Value {
    json!({"name": "test", "files": [{"name": "p.bpmn", "content": xml}]})
}

/// A user task `T`, and then the end.
const TASK: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" name="Check"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
    <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="E"/>"#;

/// Waits for `T`, and then needs the variable `ok`.
const CONDITION: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T"/><bpmn:exclusiveGateway id="G"/>
    <bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
    <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="G"/>
    <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="E"><bpmn:conditionExpression>=ok</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="f4" sourceRef="G" targetRef="E"><bpmn:conditionExpression>=false</bpmn:conditionExpression></bpmn:sequenceFlow>"#;

async fn with_server(test: impl AsyncFnOnce(Test)) {
    with_limits(Limits::default(), CommandOptions::default(), test).await;
}

async fn with_limits(limits: Limits, commands: CommandOptions, test: impl AsyncFnOnce(Test)) {
    with_schema(async |config| {
        let engine = EngineConfig {
            database_url: config.database_url.clone(),
            schema: config.schema.clone(),
            max_connections: 8,
            commands,
            ..EngineConfig::default()
        };
        run(config, engine, limits, test).await;
    })
    .await;
}

async fn run(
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

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let start = Instant::now();
    while !done().await {
        assert!(start.elapsed() < PATIENT, "never: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

const NOBODY: &str = "019b0000-0000-7000-8000-000000000000";

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_process_runs_from_its_deployment_to_its_end() {
    with_server(async |test| {
        let answer = test
            .post("/deployments", &deployment(&document("P", TASK)))
            .await;
        let deployed = answer.ok(201);
        let definition = &deployed["definitions"][0];
        assert_eq!(definition["key"], "P");
        assert_eq!(definition["version"], 1);
        assert_eq!(definition["file"], "p.bpmn");
        assert_eq!(deployed["warnings"], json!([]));
        test.deploy(TASK).await;

        // By key, by version and by ID.
        let latest = json!({"definitionKey": "P", "businessKey": "order 1", "variables": {
            "amount": {"value": 0.1},
            "due": {"type": "date", "value": "2026-12-24"},
            "list": {"value": [1, "a", null]},
        }});
        let started = test.post("/process-instances", &latest).await.ok(201);
        assert_ne!(started["definitionId"], definition["id"]);
        assert_eq!(started["stuck"], false);
        for old in [
            json!({"definitionKey": "P", "definitionVersion": 1}),
            json!({"definitionId": definition["id"]}),
        ] {
            let started = test.post("/process-instances", &old).await.ok(201);
            assert_eq!(started["definitionId"], definition["id"]);
        }

        let id = text(&started["id"]);
        let instance = test.instance(&id).await;
        assert_eq!(instance["state"], "active");
        assert_eq!(instance["businessKey"], "order 1");
        assert_eq!(instance["definition"]["version"], 2);
        assert_eq!(instance["endedAt"], Value::Null);
        assert!(text(&instance["startedAt"]).ends_with('Z'));
        let waiting = &instance["waiting"];
        assert_eq!(waiting.as_array().expect("a list").len(), 1);
        assert_eq!(waiting[0]["elementId"], "T");
        assert_eq!(waiting[0]["elementType"], "userTask");
        assert_eq!(waiting[0]["waitsFor"], "user");

        let task = format!("/user-tasks/{}", text(&waiting[0]["id"]));
        let shown = test.get(&task).await.ok(200);
        assert_eq!(shown["name"], "Check");
        assert_eq!(shown["processInstanceId"], started["id"]);
        assert_eq!(shown["definition"]["id"], started["definitionId"]);
        assert!(shown["deploymentId"].is_string());

        let result = json!({"variables": {"ok": {"value": true}, "amount": {"value": 5}}});
        let done = test
            .post(&format!("{task}/complete"), &result)
            .await
            .ok(200);
        assert_eq!(
            done,
            json!({"processInstanceId": id, "state": "completed", "stuck": false})
        );

        // Only the history is left, with the final variables.
        let ended = test.instance(&id).await;
        assert_eq!(ended["state"], "completed");
        assert_eq!(ended["waiting"], json!([]));
        assert_eq!(ended["startedAt"], instance["startedAt"]);
        assert_eq!(ended["businessKey"], "order 1");
        assert!(ended["endedAt"].is_string());
        let variables = format!("/process-instances/{id}/variables");
        let values = test.get(&format!("{variables}?values=true")).await.ok(200);
        assert_eq!(
            values,
            json!({"variables": {
                "amount": {"type": "number", "value": 5},
                "due": {"type": "date", "value": "2026-12-24"},
                "list": {"type": "json", "value": [1, "a", null]},
                "ok": {"type": "bool", "value": true},
            }})
        );
        let bare = test.get(&variables).await.ok(200);
        assert_eq!(bare["variables"]["ok"]["type"], "bool");
        assert!(bare["variables"]["ok"]["size"].is_u64());
        assert_eq!(bare["variables"]["ok"].get("value"), None);

        test.get(&task).await.problem(404, "no-such-task");
        test.post(&format!("{task}/complete"), &json!({}))
            .await
            .problem(404, "no-such-task");
        test.post_text(&format!("/process-instances/{id}/cancel"), "")
            .await
            .problem(404, "no-such-instance");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_that_is_canceled_keeps_its_variables() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let id = test.start(json!({"a": {"value": 1}})).await;
        let cancel = format!("/process-instances/{id}/cancel");
        test.post(&cancel, &json!({"reason": SECRET}))
            .await
            .problem(400, "malformed-request");
        let canceled = test.post(&cancel, &json!({})).await.ok(200);
        assert_eq!(canceled, json!({"id": id, "state": "terminated"}));
        assert_eq!(test.instance(&id).await["state"], "terminated");
        let variables = format!("/process-instances/{id}/variables?values=true");
        let variables = test.get(&variables).await.ok(200);
        assert_eq!(variables["variables"]["a"]["value"], 1);
    })
    .await;
}

/// Two joins, and a flow into one of them that never comes.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_says_what_it_waits_for() {
    const JOIN: &str = r#"<bpmn:startEvent id="S"/>
        <bpmn:parallelGateway id="F"/><bpmn:exclusiveGateway id="X" default="x1"/>
        <bpmn:serviceTask id="W" camunda:type="external" camunda:topic="mail"/>
        <bpmn:parallelGateway id="J"/><bpmn:endEvent id="E"/>
        <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="F"/>
        <bpmn:sequenceFlow id="f1" sourceRef="F" targetRef="X"/>
        <bpmn:sequenceFlow id="f2" sourceRef="F" targetRef="W"/>
        <bpmn:sequenceFlow id="x1" sourceRef="X" targetRef="J"/>
        <bpmn:sequenceFlow id="x2" sourceRef="X" targetRef="J"><bpmn:conditionExpression>=false</bpmn:conditionExpression></bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="w1" sourceRef="W" targetRef="J"/>
        <bpmn:sequenceFlow id="f3" sourceRef="J" targetRef="E"/>"#;

    with_server(async |test| {
        test.deploy(JOIN).await;
        let id = test.start(json!({})).await;
        let instance = test.instance(&id).await;
        assert_eq!(instance["stuck"], false);
        assert_eq!(instance["moreWaiting"], false);
        let waiting: BTreeMap<_, _> = instance["waiting"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|waiting| (text(&waiting["elementId"]), waiting.clone()))
            .collect();
        assert_eq!(waiting.len(), 2);
        assert_eq!(waiting["W"]["waitsFor"], "worker");
        assert_eq!(waiting["W"]["topic"], "mail");
        assert_eq!(waiting["J"]["waitsFor"], "paths");
        assert_eq!(waiting["J"]["missingFlows"], json!(["x2", "w1"]));
        assert_eq!(waiting["J"]["moreMissingFlows"], false);

        let task = text(&waiting["W"]["id"]).parse().expect("a UUID");
        let commands = test.engine.commands();
        test.sql("UPDATE external_task SET worker_id = 'w'").await;
        let none = BTreeMap::new;
        let done = commands.complete_external_task(task, "w".into(), none(), none());
        assert!(done.await.expect("completed").stuck);
        let instance = test.instance(&id).await;
        assert_eq!(instance["stuck"], true);
        assert_eq!(instance["waiting"][0]["missingFlows"], json!(["x2"]));

        // Rows that make no sense are shown as they are.
        test.sql("UPDATE element_instance SET join_arrivals = '{{a},{b}}', element_id = 'gone'")
            .await;
        let instance = test.instance(&id).await;
        assert_eq!(instance["waiting"][0]["elementId"], "gone");
        assert_eq!(instance["waiting"][0].get("missingFlows"), None);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_with_many_waiting_elements_has_a_short_answer() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let id = test.start(json!({})).await;
        test.sql(&format!(
            "INSERT INTO element_instance (id, process_instance_id, element_id, element_type, kind)
             SELECT gen_random_uuid(), '{id}', 'T', 'userTask', 'user_task'
             FROM generate_series(1, 9999)"
        ))
        .await;
        let instance = test.instance(&id).await;
        assert_eq!(instance["waiting"].as_array().expect("a list").len(), 100);
        assert_eq!(instance["moreWaiting"], true);
    })
    .await;
}

/// The errors of requests that nobody can use.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_malformed_request_is_the_error_of_the_client() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let start = "/process-instances";
        let variable =
            |variable: Value| json!({"definitionKey": "P", "variables": {"a": variable}});
        for body in [
            json!({}),
            json!([SECRET]),
            json!({"definitionKey": "P", "definitionId": NOBODY}),
            json!({"definitionId": NOBODY, "definitionVersion": 1}),
            json!({"definitionVersion": 1}),
            json!({"definitionId": SECRET}),
            json!({"definitionKey": "P", "businessKey": 5}),
            json!({"definitionKey": "P", "startUser": SECRET}),
        ] {
            test.post(start, &body)
                .await
                .problem(400, "malformed-request");
        }
        for wrong in [
            json!(SECRET),
            json!({"value": SECRET, "type": "number"}),
            json!({"value": SECRET, "type": "date"}),
            json!({"value": SECRET, "tpye": "string"}),
            json!({"type": "string"}),
            json!({"value": format!("{SECRET}\0")}),
        ] {
            test.post(start, &variable(wrong))
                .await
                .problem(400, "invalid-variable");
        }
        // Too long for any process, so nobody has to look for one.
        let long = |length: usize| "k".repeat(length);
        for (length, status, code) in [
            (255, 404, "no-such-definition"),
            (256, 400, "malformed-request"),
        ] {
            let key = json!({"definitionKey": long(length)});
            test.post(start, &key).await.problem(status, code);
        }
        for (length, status, code) in [
            (1024, 404, "no-such-definition"),
            (1025, 400, "invalid-business-key"),
        ] {
            let key = json!({"definitionKey": "Q", "businessKey": long(length)});
            test.post(start, &key).await.problem(status, code);
        }
        let key = json!({"definitionKey": "P", "businessKey": format!("{SECRET}\n")});
        test.post(start, &key)
            .await
            .problem(400, "invalid-business-key");

        for path in [
            "/process-instances/5",
            "/process-instances/5/variables",
            "/user-tasks/5",
        ] {
            test.get(path).await.problem(400, "malformed-request");
        }
        let variables = format!("/process-instances/{NOBODY}/variables");
        for query in [
            "limit=0",
            "limit=101",
            "limit=x",
            "after=x",
            "numbers=x",
            "values=x",
            "x=1",
        ] {
            test.get(&format!("{variables}?{query}"))
                .await
                .problem(400, "malformed-request");
        }
        test.get("/nothing").await.problem(404, "no-such-route");
        test.get("/deployments")
            .await
            .problem(405, "method-not-allowed");

        for path in ["", "/variables"] {
            test.get(&format!("/process-instances/{NOBODY}{path}"))
                .await
                .problem(404, "no-such-instance");
        }
        test.get(&format!("/user-tasks/{NOBODY}"))
            .await
            .problem(404, "no-such-task");
        for unknown in [
            json!({"definitionId": NOBODY}),
            json!({"definitionKey": "Q"}),
            json!({"definitionKey": "Q\0"}),
            json!({"definitionKey": "P", "definitionVersion": 2}),
        ] {
            test.post(start, &unknown)
                .await
                .problem(404, "no-such-definition");
        }
    })
    .await;
}

/// The errors of deployments and of processes.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_model_that_cannot_run_says_where_and_why() {
    with_server(async |test| {
        for wrong in [
            json!({"name": "", "files": [{"name": "a", "content": ""}]}),
            json!({"name": "a", "files": []}),
            json!({"name": "a", "files": [{"name": "a", "content": ""}, {"name": "a", "content": ""}]}),
            json!({"name": "a", "files": vec![json!({"name": "a", "content": ""}); 101]}),
            json!({"name": "a", "files": vec![json!({"name": "a", "content": ""}); 5_000]}),
        ] {
            test.post("/deployments", &wrong)
                .await
                .problem(400, "invalid-deployment");
        }
        let gateway = document("P", r#"<bpmn:startEvent id="S"/><bpmn:inclusiveGateway id="G"/>"#);
        let problem = test
            .post("/deployments", &deployment(&gateway))
            .await
            .problem(422, "invalid-model");
        let diagnostic = &problem["diagnostics"][0];
        assert_eq!(diagnostic["file"], "p.bpmn");
        assert_eq!(diagnostic["severity"], "error");
        assert_eq!(diagnostic["code"], "unsupported-element");
        assert_eq!(diagnostic["elementId"], "G");
        assert_eq!(diagnostic["line"], 2);

        test.deploy(CONDITION).await;
        let id = test.start(json!({})).await;
        let task = text(&test.instance(&id).await["waiting"][0]["id"]);
        let complete = format!("/user-tasks/{task}/complete");
        let result = json!({"variables": {"ok": {"value": SECRET}}});
        let problem = test
            .post(&complete, &result)
            .await
            .problem(422, "execution-failed");
        assert_eq!(problem["elementId"], "G");
        assert_eq!(problem["cause"], "condition");
        let result = json!({"variables": {"ok": {"value": false}}});
        let problem = test
            .post(&complete, &result)
            .await
            .problem(422, "execution-failed");
        assert_eq!(problem["cause"], "no-matching-flow");
        // The task still waits.
        let result = json!({"variables": {"ok": {"value": true}}});
        test.post(&complete, &result).await.ok(200);
    })
    .await;
}

/// The errors of the server. None of them tells what is in the log.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_error_of_the_server_is_not_explained_to_clients() {
    let commands = CommandOptions {
        max_wait: Duration::from_secs(1),
        memory: 256 * 1024,
        ..CommandOptions::default()
    };
    with_limits(Limits::default(), commands, async |test| {
        test.deploy(TASK).await;
        let id = test.start(json!({"v": {"value": SECRET}})).await;
        let task = text(&test.instance(&id).await["waiting"][0]["id"]);
        let complete = format!("/user-tasks/{task}/complete");
        let large =
            json!({"definitionKey": "P", "variables": {"v": {"value": SECRET.repeat(20_000)}}});
        test.post("/process-instances", &large)
            .await
            .problem(422, "instance-too-large");

        // Somebody else has locked the instance.
        let mut holder = test.pool.acquire().await.expect("a connection");
        let mut lock = holder.begin().await.expect("a transaction");
        sqlx::query("SELECT FROM process_instance FOR UPDATE")
            .execute(&mut *lock)
            .await
            .expect("the lock");
        test.post(&complete, &json!({})).await.problem(503, "busy");
        lock.rollback().await.expect("free");
        drop(holder);

        test.sql("UPDATE process_instance SET variables_size = 1000000")
            .await;
        test.post(&complete, &json!({}))
            .await
            .problem(503, "node-cannot-run");
        test.sql(
            "UPDATE process_instance SET variables_size = 100; UPDATE variable SET type = 'number'",
        )
        .await;
        test.post(&complete, &json!({}))
            .await
            .problem(500, "internal-error");
        // Reading shows the rest.
        let path = format!("/process-instances/{id}/variables?values=true");
        let variables = test.get(&path).await.ok(200);
        assert_eq!(variables["variables"]["v"]["omitted"], "unreadable");

        test.sql("ALTER TABLE hist_process_instance RENAME TO away")
            .await;
        let path = format!("/process-instances/{id}");
        test.get(&path).await.problem(500, "internal-error");
        test.sql("ALTER TABLE away RENAME TO hist_process_instance")
            .await;

        test.engine.shutdown().await;
        test.post(&complete, &json!({}))
            .await
            .problem(503, "shutting-down");
        test.get(&path).await.ok(200);
        // Nothing comes from the database any more.
        test.engine.pool().close().await;
        test.get(&path).await.problem(503, "database-unavailable");
        test.post("/deployments", &deployment(&document("P", TASK)))
            .await
            .problem(503, "database-unavailable");
    })
    .await;
}

/// The connection breaks during `COMMIT`, so nobody knows whether it has happened.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_unknown_result_says_so() {
    with_schema(async |config| {
        agata_store_pg::migrate(&config).await.expect("the tables");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = listener.local_addr().expect("an address");
        let forwarding = tokio::spawn(forward(listener, "COMMIT", "CUMMIT"));
        let options = format!("host={}&port={}", address.ip(), address.port());
        let engine = EngineConfig {
            database_url: with_options(&config.database_url, &options),
            schema: config.schema.clone(),
            auto_migrate: false,
            ..EngineConfig::default()
        };
        let own = config.clone();
        run(config, engine, Limits::default(), async |test| {
            let deploy = deployment(&document("P", TASK));
            test.post("/deployments", &deploy)
                .await
                .problem(503, "unknown-result");
            // Without the broken connection.
            let direct = Engine::start(EngineConfig {
                database_url: own.database_url.clone(),
                schema: own.schema.clone(),
                auto_migrate: false,
                ..EngineConfig::default()
            });
            let direct = direct.await.expect("an engine");
            let file = agata_engine::runtime::ModelFile {
                name: "p.bpmn".into(),
                content: document("P", TASK).into(),
            };
            let new = agata_engine::runtime::NewDeployment {
                name: "test".into(),
                files: vec![file],
            };
            direct.deployments().deploy(new).await.expect("deployed");
            direct.pool().close().await;
            test.post("/process-instances", &json!({"definitionKey": "P"}))
                .await
                .problem(503, "unknown-result");
        })
        .await;
        forwarding.abort();
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn other_websites_and_names_are_refused() {
    with_server(async |test| {
        let ask = async |path: &str, headers: &str| {
            let request = format!("GET {path} HTTP/1.1\r\nConnection: close\r\n{headers}\r\n\r\n");
            raw(test.address, request.as_bytes()).await
        };
        let info = "/api/v1/info";
        ask(info, "Host: 127.0.0.1:8080").await.ok(200);
        ask(info, "Host: evil.example").await.problem(403, "host-not-allowed");
        ask(info, "X: y").await.problem(403, "host-not-allowed");
        ask("/api/v1/none", "Host: evil.example")
            .await
            .problem(403, "host-not-allowed");
        for path in ["/health/live", "/health/ready"] {
            let answer = ask(path, "Host: evil.example").await;
            assert_eq!(answer.status, 200);
            assert!(answer.head.contains(NOSNIFF), "{answer:?}");
        }
        // The proxy of Vite passes both headers on as they are.
        ask(info, "Host: localhost:5173\r\nOrigin: http://localhost:5173")
            .await
            .ok(200);
        let foreign = ask(info, "Host: localhost\r\nOrigin: http://evil.example").await;
        foreign.problem(403, "origin-not-allowed");
        assert!(!foreign.head.contains("access-control"), "{foreign:?}");

        // Only a website from the settings gets the headers for its browser.
        let origin = "Host: localhost\r\nOrigin: https://app.example.com";
        let allowed = ask(info, origin).await;
        allowed.ok(200);
        let header = "access-control-allow-origin: https://app.example.com";
        assert!(allowed.head.contains(header), "{allowed:?}");
        let exposed = "access-control-expose-headers: retry-after";
        assert!(allowed.head.contains(exposed), "{allowed:?}");

        // A browser says where a request without an origin comes from.
        let cross = "Host: localhost\r\nSec-Fetch-Site: cross-site";
        ask(info, &format!("{cross}\r\nSec-Fetch-Mode: no-cors\r\nSec-Fetch-Dest: image"))
            .await
            .problem(403, "origin-not-allowed");
        ask(info, &format!("{cross}\r\nOrigin: https://app.example.com\r\nSec-Fetch-Mode: cors"))
            .await
            .ok(200);
        // Somebody follows a link.
        ask(info, &format!("{cross}\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document"))
            .await
            .ok(200);
        let preflight = |origin: &str| {
            format!(
                "OPTIONS /api/v1/deployments HTTP/1.1\r\nConnection: close\r\nHost: localhost\r\nOrigin: {origin}\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: content-type\r\n\r\n"
            )
        };
        let allowed = raw(test.address, preflight("https://app.example.com").as_bytes()).await;
        assert_eq!(allowed.status, 200);
        assert!(allowed.head.contains(header), "{allowed:?}");
        raw(test.address, preflight("https://evil.example").as_bytes())
            .await
            .problem(403, "origin-not-allowed");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_idempotency_key_is_refused_and_nothing_happens() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let body = json!({"definitionKey": "P"}).to_string();
        let start = "/api/v1/process-instances";
        let request = request("POST", start, "Idempotency-Key: a\r\n", &body);
        raw(test.address, request.as_bytes())
            .await
            .problem(400, "idempotency-key-not-supported");
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM process_instance")
            .fetch_one(&test.pool)
            .await
            .expect("a count");
        assert_eq!(count, 0);
    })
    .await;
}

fn small() -> Limits {
    Limits {
        max_body: 64 * 1024,
        ..Limits::default()
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_body_has_to_be_short_text_in_json() {
    with_limits(small(), CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        let start = "/api/v1/process-instances";
        let send = async |headers: &str, body: &[u8]| {
            let head = format!(
                "POST {start} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\r\n\r\n"
            );
            raw(test.address, &[head.as_bytes(), body].concat()).await
        };
        let json = "Content-Type: application/json; charset=utf-8";
        // The announced length is enough to refuse it.
        send(&format!("{json}\r\nContent-Length: 65537"), b"")
            .await
            .problem(413, "request-too-large");
        send(&format!("{json}\r\nContent-Length: 3"), b"\"\xff\"")
            .await
            .problem(400, "malformed-request");
        send(&format!("{json}\r\nContent-Length: 6"), b"s3cr3t")
            .await
            .problem(400, "malformed-request");
        for kind in [
            "X: y",
            "Content-Type: text/plain",
            "Content-Type: application/x-www-form-urlencoded",
            &format!("{json}\r\nContent-Encoding: gzip"),
        ] {
            send(&format!("{kind}\r\nContent-Length: 2"), b"{}")
                .await
                .problem(415, "not-json");
        }
        // Without a length, in parts.
        let body = json!({"definitionKey": "P"}).to_string();
        let chunk = |text: &str| format!("{:x}\r\n{text}\r\n", text.len());
        let chunked = format!("{json}\r\nTransfer-Encoding: chunked");
        let parts = chunk(&body[..5]) + &chunk(&body[5..]) + "0\r\n\r\n";
        send(&chunked, parts.as_bytes()).await.ok(201);
        let endless = chunk(&" ".repeat(10_000)).repeat(7);
        send(&chunked, endless.as_bytes())
            .await
            .problem(413, "request-too-large");
        // An empty body needs no type, but this request needs one.
        send("Content-Length: 0", b"")
            .await
            .problem(400, "malformed-request");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_client_that_stops_halfway_loses_its_connection() {
    let limits = Limits {
        patience: Duration::from_millis(200),
        head: Duration::from_millis(200),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        let half = "POST /api/v1/deployments HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{";
        // The connection stays open, but nothing more comes.
        raw(test.address, half.as_bytes())
            .await
            .problem(408, "request-timeout");
        for head in ["", "GET /api/v1/info HTTP/1.1\r\nHost: loc"] {
            let mut stream = TcpStream::connect(test.address).await.expect("a connection");
            stream.write_all(head.as_bytes()).await.expect("sent");
            let mut answer = Vec::new();
            let read = tokio::time::timeout(PATIENT, stream.read_to_end(&mut answer)).await;
            let _ = read.expect("the server closes the connection");
            assert!(!answer.starts_with(b"HTTP/1.1 200"));
        }
    })
    .await;
}

/// Reads what the server says on a connection that it may close at once.
async fn is_served(address: SocketAddr) -> bool {
    let mut stream = TcpStream::connect(address).await.expect("a connection");
    let request = request("GET", "/api/v1/info", "", "");
    let _ = stream.write_all(request.as_bytes()).await;
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    answer.starts_with(b"HTTP/1.1 200")
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_client_has_only_some_connections() {
    let limits = Limits {
        connections: (10, 3),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        let mut open = Vec::new();
        for _ in 0..3 {
            let mut stream = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            // An answer shows that the server has accepted it.
            let request = "GET /api/v1/info HTTP/1.1\r\nHost: localhost\r\n\r\n";
            stream.write_all(request.as_bytes()).await.expect("sent");
            let mut first = [0; 12];
            stream.read_exact(&mut first).await.expect("an answer");
            assert_eq!(&first, b"HTTP/1.1 200");
            open.push(stream);
        }
        assert!(!is_served(test.address).await);
        open.pop();
        until("a connection is free", async || {
            is_served(test.address).await
        })
        .await;
    })
    .await;
}

/// The variables of a request count as long as its command waits, and with the
/// memory that they take, not with the length of their text.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn variables_count_while_their_command_waits() {
    let limits = Limits {
        requests: (400_000, 300_000),
        ..Limits::default()
    };
    let commands = CommandOptions {
        max_wait: PATIENT,
        ..CommandOptions::default()
    };
    with_limits(limits, commands, async |test| {
        test.deploy(TASK).await;
        let id = test.start(json!({})).await;
        let task = text(&test.instance(&id).await["waiting"][0]["id"]);
        let complete = format!("/user-tasks/{task}/complete");
        // 3,000 bytes of text, but far more in memory.
        let many = |count: usize| json!({"variables": {"v": {"value": vec![1; count]}}});
        test.post(&complete, &many(3_000))
            .await
            .problem(413, "request-too-large");

        let mut holder = test.pool.acquire().await.expect("a connection");
        let mut lock = holder.begin().await.expect("a transaction");
        sqlx::query("SELECT FROM process_instance FOR UPDATE")
            .execute(&mut *lock)
            .await
            .expect("the lock");
        let waiting = tokio::spawn({
            let request = request(
                "POST",
                &format!("/api/v1{complete}"),
                "",
                &many(1_500).to_string(),
            );
            let address = test.address;
            // The request below can have the room first.
            async move {
                loop {
                    let answer = raw(address, request.as_bytes()).await;
                    if answer.status != 503 {
                        return answer;
                    }
                }
            }
        });
        let other = json!({"definitionKey": "P", "variables": many(1_000)["variables"]});
        until("there is no room", async || {
            let answer = test.post("/process-instances", &other).await;
            answer.status == 503
        })
        .await;
        // The command still waits for the lock, so the room stays taken.
        for _ in 0..5 {
            test.post("/process-instances", &other)
                .await
                .problem(503, "busy");
        }
        assert!(!waiting.is_finished());
        // Reading, canceling and small requests do not need it.
        test.instance(&id).await;
        let small = test.start(json!({"a": {"value": 1}})).await;
        test.post_text(&format!("/process-instances/{small}/cancel"), "")
            .await
            .ok(200);
        lock.rollback().await.expect("free");
        waiting.await.expect("no panic").ok(200);
        test.post("/process-instances", &other).await.ok(201);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn variables_come_in_pages_that_end_at_the_bytes_that_are_written() {
    let limits = Limits {
        max_variables: 1_000,
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        // Each control character is one byte, and six when it is written.
        let control = "\u{1}".repeat(50);
        let id = test
            .start(json!({
                "a": {"value": control}, "b": {"value": control}, "c": {"value": control},
                "d": {"value": "x".repeat(2_000)},
                "e": {"value": {"day": 1, "n": 0.5}},
                "f": {"value": 9_007_199_254_740_993_i64},
            }))
            .await;
        let path = format!("/process-instances/{id}/variables");
        let mut pages = Vec::new();
        let mut all = BTreeMap::new();
        let mut next = String::new();
        loop {
            let answer = test
                .get(&format!("{path}?values=true&numbers=text{next}"))
                .await;
            let page = answer.ok(200);
            let variables = page["variables"].as_object().expect("an object").clone();
            let length = page["variables"].to_string().len();
            assert!(length <= 1_000, "{length}");
            pages.push(variables.keys().cloned().collect::<Vec<_>>().join(""));
            all.extend(variables);
            match page.get("next") {
                Some(cursor) => next = format!("&after={}", text(cursor)),
                None => break,
            }
        }
        assert_eq!(pages, ["abc", "def"]);
        assert_eq!(all["a"], json!({"type": "string", "value": control}));
        assert_eq!(all["d"]["omitted"], "too-large");
        assert_eq!(all["e"]["value"], json!({"day": "1", "n": "0.5"}));
        assert_eq!(all["f"]["value"], "9007199254740993");

        // Without values, only the number of entries counts.
        let first = test.get(&format!("{path}?limit=4")).await.ok(200);
        assert_eq!(first["variables"].as_object().expect("an object").len(), 4);
        let rest = format!("{path}?after={}", text(&first["next"]));
        let rest = test.get(&rest).await.ok(200);
        assert_eq!(rest["variables"].as_object().expect("an object").len(), 2);
        assert_eq!(rest.get("next"), None);
    })
    .await;
}

/// Written as six bytes each, so an answer has 9 MB. That is more than the buffers of
/// a connection take.
const CONTROLS: usize = 1_500_000;

/// The length of the answer with a variable `v` of so many control characters.
fn answer_len() -> usize {
    r#"{"variables":{"v":{"type":"string","value":""}}}"#.len() + 6 * CONTROLS
}

impl Test {
    /// Starts an instance with the variable `v`, and returns the path of its values.
    async fn values(&self, value: &str) -> String {
        let id = self.start(json!({"v": {"value": value}})).await;
        format!("/process-instances/{id}/variables?values=true")
    }

    /// Asks for something large and does not read the answer.
    async fn ask_only(&self, path: &str) -> TcpStream {
        let socket = TcpSocket::new_v4().expect("a socket");
        socket
            .set_recv_buffer_size(64 * 1024)
            .expect("a small buffer");
        let mut stream = socket.connect(self.address).await.expect("a connection");
        let request = request("GET", &format!("/api/v1{path}"), "", "");
        stream.write_all(request.as_bytes()).await.expect("sent");
        // The answer has begun, so its room is known.
        let mut first = [0; 12];
        stream.read_exact(&mut first).await.expect("an answer");
        assert_eq!(&first, b"HTTP/1.1 200");
        stream
    }

    /// A connection that the server has accepted, also if others were closed only now.
    async fn connection(&self) -> TcpStream {
        loop {
            let mut stream = TcpStream::connect(self.address)
                .await
                .expect("a connection");
            let info = b"GET /api/v1/info HTTP/1.1\r\nHost: localhost\r\n\r\n";
            let _ = stream.write_all(info).await;
            let mut answer = Vec::new();
            while let Ok(1..) = stream.read_buf(&mut answer).await {
                // The end of the answer.
                if answer.ends_with(b"}") {
                    return stream;
                }
            }
        }
    }

    /// How many statements of the server wait for the test.
    async fn waiting(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks
             WHERE NOT granted
                 AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
                 AND (classid = $1 AND objid = $2 OR relation IN (
                     SELECT oid FROM pg_class WHERE relnamespace = current_schema()::regnamespace))",
        )
        .bind(sqlx::postgres::types::Oid(LOCKS))
        .bind(sqlx::postgres::types::Oid(self.address.port().into()))
        .fetch_one(&self.pool)
        .await
        .expect("a number")
    }

    /// Stops every read of a running variable that begins with `slow`, until the
    /// transaction ends.
    async fn stop_slow_values(&self) -> sqlx::PgConnection {
        let key = self.address.port();
        self.sql(&format!(
            "ALTER TABLE variable RENAME TO real_variable;
             CREATE FUNCTION slowly(value jsonb) RETURNS jsonb STABLE LANGUAGE plpgsql AS $$
             BEGIN
                 IF left(value::text, 5) = '\"slow' THEN
                     PERFORM pg_advisory_xact_lock_shared({LOCKS}, {key});
                 END IF;
                 RETURN value;
             END $$;
             CREATE VIEW variable AS
             SELECT id, process_instance_id, scope_id, name, type, slowly(value) AS value,
                 encrypted, revision, updated_at, size, json_size
             FROM real_variable"
        ))
        .await;
        let mut holder = database::plain_connection().await;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "SELECT pg_advisory_lock({LOCKS}, {key})"
        )))
        .execute(&mut holder)
        .await
        .expect("the lock");
        holder
    }
}

/// First key of the locks of [`Test::stop_slow_values`].
const LOCKS: u32 = 114;

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_answer_counts_until_its_client_has_it_or_is_gone() {
    let limits = Limits {
        // One answer needs 72 MB while it is made, and 9 MB while it is sent.
        answers: (85_000_000, 85_000_000),
        patience: PATIENT,
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        let path = test.values(&"\u{1}".repeat(CONTROLS)).await;
        // Two of them leave too little room for another one.
        let slow = [test.ask_only(&path).await, test.ask_only(&path).await];
        test.get(&path).await.problem(503, "busy");
        drop(slow);
        until("there is room again", async || {
            test.get(&path).await.status == 200
        })
        .await;
        assert_eq!(test.get(&path).await.body.len(), answer_len());
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_client_that_reads_nothing_loses_its_answer() {
    let limits = Limits {
        answers: (75_000_000, 75_000_000),
        patience: Duration::from_secs(1),
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        let path = test.values(&"\u{1}".repeat(CONTROLS)).await;
        let _slow = test.ask_only(&path).await;
        until("the server has given up", async || {
            test.get(&path).await.status == 200
        })
        .await;
    })
    .await;
}

/// What has happened is never reported as `busy`.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_change_is_reported_also_if_there_is_no_room_for_answers() {
    let limits = Limits {
        answers: (answer_len(), answer_len()),
        patience: PATIENT,
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        let path = test.values(&"\u{1}".repeat(CONTROLS)).await;
        let id = test.start(json!({})).await;
        let task = text(&test.instance(&id).await["waiting"][0]["id"]);
        let slow = test.ask_only(&path).await;
        test.get(&format!("/process-instances/{id}"))
            .await
            .problem(503, "busy");

        test.deploy(TASK).await;
        let started = test.start(json!({})).await;
        test.post(&format!("/user-tasks/{task}/complete"), &json!({}))
            .await
            .ok(200);
        test.post_text(&format!("/process-instances/{started}/cancel"), "")
            .await
            .ok(200);
        test.get("/info").await.ok(200);
        drop(slow);
    })
    .await;
}

/// The client is gone, but its command or deployment goes on, and has its data in
/// memory.
async fn check_work_without_its_client(table: &str, path: &str, large: &Value, other: &Value) {
    let limits = Limits {
        requests: (400_000, 300_000),
        connections: (100, 2),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        let send = |body: &Value| request("POST", &format!("/api/v1{path}"), "", &body.to_string());
        let other = send(other);
        let try_other = async || raw_when_free(test.address, other.as_bytes()).await;
        test.deploy(TASK).await;

        // Nobody can insert, so the work stops in the middle.
        let mut holder = test.pool.acquire().await.expect("a connection");
        let mut lock = holder.begin().await.expect("a transaction");
        let statement = format!("LOCK TABLE {table} IN SHARE MODE");
        sqlx::query(AssertSqlSafe(statement))
            .execute(&mut *lock)
            .await
            .expect("the lock");
        let mut client = test.connection().await;
        client
            .write_all(send(large).as_bytes())
            .await
            .expect("sent");
        until("it writes", async || test.waiting().await == 1).await;
        // This one stays open, so there is a free one only when the server has noticed
        // that the client is gone.
        let _idle = test.connection().await;
        drop(client);
        until("the server has noticed it", async || {
            is_served(test.address).await
        })
        .await;
        for _ in 0..5 {
            try_other().await.problem(503, "busy");
        }
        assert_eq!(test.waiting().await, 1);
        lock.rollback().await.expect("free");
        drop(holder);
        until("the room is free", async || try_other().await.status == 201).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_command_counts_until_it_is_done_also_without_its_client() {
    let start =
        |count: usize| json!({"definitionKey": "P", "variables": {"v": {"value": vec![1; count]}}});
    let path = "/process-instances";
    check_work_without_its_client("process_instance", path, &start(1_500), &start(1_000)).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_deployment_counts_until_it_is_done_also_without_its_client() {
    // A single text in a model can have only 64 KiB.
    let comment = format!("<!--{}-->", "x".repeat(50_000));
    let file = |n: usize| {
        let model = document(&format!("P{n}"), &format!("{TASK}{comment}"));
        json!({"name": format!("{n}.bpmn"), "content": model})
    };
    let deploy = json!({"name": "test", "files": [file(1), file(2), file(3), file(4)]});
    check_work_without_its_client("deployment", "/deployments", &deploy, &deploy).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn reads_without_their_clients_leave_connections_for_others() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let slow = test.values("slow").await;
        let other = test.start(json!({})).await;
        let holder = test.stop_slow_values().await;
        let request = request("GET", &format!("/api/v1{slow}"), "", "");
        let ready = b"GET /health/ready HTTP/1.1\r\nConnection: close\r\n\r\n";
        // More than there are connections to the database.
        for count in 1..=12 {
            let mut client = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            client.write_all(request.as_bytes()).await.expect("sent");
            until("reads wait", async || test.waiting().await >= count.min(2)).await;
            // This also gives the others time to begin.
            for _ in 0..3 {
                assert_eq!(raw(test.address, ready).await.status, 200, "{count}");
            }
            drop(client);
        }
        assert_eq!(test.waiting().await, 2, "as many as can read at once");
        assert_eq!(raw(test.address, ready).await.status, 200);
        test.post_text(&format!("/process-instances/{other}/cancel"), "")
            .await
            .ok(200);
        assert_eq!(test.waiting().await, 2, "they still read");
        holder.close().await.expect("free");
        test.get(&slow).await.ok(200);
        until("nobody reads", async || test.waiting().await == 0).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_answer_counts_while_it_is_read_also_without_its_client() {
    let limits = Limits {
        // A value of 1 MB needs 13 MB.
        answers: (20_000_000, 20_000_000),
        connections: (100, 2),
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        let slow = test.values(&format!("slow{}", "x".repeat(1_000_000))).await;
        let fast = test.values(&"x".repeat(1_000_000)).await;
        let get = |path: &str| request("GET", &format!("/api/v1{path}"), "", "");
        let fast = get(&fast);
        let holder = test.stop_slow_values().await;
        let _idle = test.connection().await;
        let mut client = test.connection().await;
        client.write_all(get(&slow).as_bytes()).await.expect("sent");
        until("it reads", async || test.waiting().await == 1).await;
        drop(client);
        until("the server has noticed it", async || {
            is_served(test.address).await
        })
        .await;
        raw_when_free(test.address, fast.as_bytes())
            .await
            .problem(503, "busy");
        assert_eq!(test.waiting().await, 1, "it still reads");
        holder.close().await.expect("free");
        until("the room is free", async || {
            raw_when_free(test.address, fast.as_bytes()).await.status == 200
        })
        .await;
    })
    .await;
}

/// Somebody changes the variable all the time. It is never reported as damaged.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_variable_that_changes_is_not_damaged() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let path = test.values("x").await;
        let pool = test.pool.clone();
        let changing = tokio::spawn(async move {
            for length in (1..200).cycle() {
                let value = json!("x".repeat(length));
                sqlx::query("UPDATE variable SET value = $1, size = $2, json_size = $2 + 2")
                    .bind(&value)
                    .bind(i64::from(length as u32))
                    .execute(&pool)
                    .await
                    .expect("changed");
            }
        });
        let mut pages = 0;
        for _ in 0..200 {
            let answer = test.get(&path).await;
            if answer.status != 503 {
                pages += 1;
                let page = answer.ok(200);
                assert_eq!(page["variables"]["v"].get("omitted"), None, "{page}");
            }
        }
        assert!(pages > 0, "every read was busy");
        assert!(!changing.is_finished());
        changing.abort();
        let _ = changing.await;
    })
    .await;
}

/// A value that needs more than the part of one client, but fits into an answer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_page_gets_smaller_before_it_needs_too_much_room() {
    let limits = Limits {
        answers: (100_000, 60_000),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(TASK).await;
        let id = test
            .start(json!({
                "a": {"value": "x".repeat(2_000)}, "b": {"value": "x".repeat(2_000)},
                "c": {"value": "x".repeat(2_000)}, "d": {"value": "x".repeat(2_000)},
                "e": {"value": "x".repeat(2_000)}, "f": {"value": "x".repeat(2_000)},
                "g": {"value": "x".repeat(20_000)}, "h": {"value": 1},
            }))
            .await;
        let path = format!("/process-instances/{id}/variables?values=true");
        let mut pages = Vec::new();
        let mut next = String::new();
        loop {
            let page = test.get(&format!("{path}{next}")).await.ok(200);
            let variables = page["variables"].as_object().expect("an object");
            assert!(variables.values().all(|v| v.get("omitted").is_none()));
            pages.push(variables.keys().cloned().collect::<Vec<_>>().join(""));
            match page.get("next") {
                Some(cursor) => next = format!("&after={}", text(cursor)),
                None => break,
            }
        }
        assert_eq!(pages.concat(), "abcdefgh");
        assert!(pages.ends_with(&["g".into(), "h".into()]), "{pages:?}");
        assert!(pages[0].len() > 1, "{pages:?}");
    })
    .await;
}

/// The router has exactly the methods of the OpenAPI file.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_other_method_is_refused() {
    with_server(async |test| {
        let document: Value = serde_json::from_str(&agata_server::api::openapi()).expect("JSON");
        let paths = document["paths"].as_object().expect("paths");
        assert!(!paths.is_empty());
        for (path, described) in paths {
            let path = path.replace("{id}", NOBODY);
            for method in [
                "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "TRACE", "BREW",
            ] {
                let request = request(method, &path, "", "");
                let answer = raw(test.address, request.as_bytes()).await;
                let name = method.to_lowercase();
                let is_described = described.get(&name).is_some()
                    || method == "HEAD" && described.get("get").is_some();
                assert_eq!(
                    answer.status != 405,
                    is_described,
                    "{method} {path}: {answer:?}"
                );
                assert!(!answer.body.contains("no-such-route"), "{answer:?}");
                assert!(answer.head.contains(NOSNIFF), "{answer:?}");
            }
        }
    })
    .await;
}

/// What HTTP itself offers.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn head_continue_and_several_requests_at_once() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let id = test.start(json!({})).await;
        let path = format!("/api/v1/process-instances/{id}");
        let whole = test.instance(&id).await.to_string();
        let head = raw(test.address, request("HEAD", &path, "", "").as_bytes()).await;
        assert_eq!((head.status, head.body.as_str()), (200, ""));
        assert!(head.head.contains(&format!("content-length: {}", whole.len())));

        let options = raw(test.address, request("OPTIONS", &path, "", "").as_bytes()).await;
        assert_eq!((options.status, options.body.as_str()), (200, ""));
        assert!(options.head.contains("allow: get,head"), "{options:?}");

        // The client sends the body only after the server wants it.
        let body = json!({"definitionKey": "P"}).to_string();
        let ask = format!(
            "POST /api/v1/process-instances HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut stream = TcpStream::connect(test.address).await.expect("a connection");
        stream.write_all(ask.as_bytes()).await.expect("sent");
        let wanted = b"HTTP/1.1 100 Continue\r\n\r\n";
        let mut first = vec![0; wanted.len()];
        stream.read_exact(&mut first).await.expect("an answer");
        assert_eq!(first, wanted);
        stream.write_all(body.as_bytes()).await.expect("sent");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("an answer");
        parse(&answer).ok(201);

        // Two requests, and the answers in the same order.
        let info = "GET /api/v1/info HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let both = format!("{info}{}", request("GET", &path, "", ""));
        let answers = exchange(test.address, both.as_bytes()).await;
        let second = answers.rfind("HTTP/1.1 ").expect("an answer");
        assert!(answers[..second].contains(r#""name":"agata""#), "{answers}");
        assert_eq!(parse(&answers[second..]).ok(200)["id"], id.as_str());
    })
    .await;
}

/// A task can be shown without its name if this node will never find it out, but not
/// if it only has to try again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_task_without_a_usable_definition_has_no_name() {
    with_schema(async |config| {
        let engine = || EngineConfig {
            database_url: config.database_url.clone(),
            schema: config.schema.clone(),
            ..EngineConfig::default()
        };
        let mut path = String::new();
        run(config.clone(), engine(), Limits::default(), async |test| {
            test.deploy(TASK).await;
            let id = test.start(json!({})).await;
            let task = text(&test.instance(&id).await["waiting"][0]["id"]);
            path = format!("/user-tasks/{task}");
            assert_eq!(test.get(&path).await.ok(200)["name"], "Check");
            test.sql("ALTER TABLE process_definition RENAME COLUMN compiled TO away")
                .await;
        })
        .await;
        // Another node, which has to load the definition.
        run(config.clone(), engine(), Limits::default(), async |test| {
            test.get(&path).await.problem(500, "internal-error");
            test.sql("ALTER TABLE process_definition RENAME COLUMN away TO compiled")
                .await;
            test.sql("UPDATE process_definition SET compiled_format = 30000")
                .await;
            let task = test.get(&path).await.ok(200);
            assert_eq!(task["name"], Value::Null);
            assert_eq!(task["elementId"], "T");
        })
        .await;
    })
    .await;
}
