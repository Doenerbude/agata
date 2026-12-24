//! Workers over HTTP: fetching, long polling and the end of a task (ADR-0067).

mod common;

use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

use agata_engine::EngineConfig;
use agata_engine::runtime::CommandOptions;
use agata_engine::services::READ_MEMORY;
use agata_server::http::limits::Limits;
use agata_store_pg::StoreConfig;
use common::database::{forward, with_schema};
use common::*;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

const FETCH: &str = "/external-tasks/fetch-and-lock";

/// One external task with a topic and a priority from variables.
const ANY: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:serviceTask id="X" camunda:type="external" camunda:topic="${t}" camunda:taskPriority="${p}"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="X"/>"#;

/// `A` sets `done`, `B` is only reached if the worker says so, then `C`.
const THREE: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:serviceTask id="A" camunda:type="external" camunda:topic="a"><bpmn:extensionElements>
        <camunda:inputOutput><camunda:inputParameter name="amount">${total * 2}</camunda:inputParameter>
        <camunda:outputParameter name="kept">${secret + 1}</camunda:outputParameter></camunda:inputOutput>
    </bpmn:extensionElements></bpmn:serviceTask>
    <bpmn:serviceTask id="B" camunda:type="external" camunda:topic="b"/>
    <bpmn:serviceTask id="C" camunda:type="external" camunda:topic="c"/>
    <bpmn:endEvent id="Short"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
    <bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="B"><bpmn:conditionExpression>${secret == 41}</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="f3" sourceRef="A" targetRef="Short"><bpmn:conditionExpression>${secret != 41}</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="f4" sourceRef="B" targetRef="C"/>
    <bpmn:sequenceFlow id="f5" sourceRef="C" targetRef="E"/>"#;

fn fetch(worker: &str, max: usize, topics: &[&str], wait: u64) -> Value {
    let topic = |topic| json!({"topic": topic, "lockDuration": 600_000});
    json!({
        "workerId": worker, "maxTasks": max, "waitTimeout": wait,
        "topics": topics.iter().map(topic).collect::<Vec<_>>(),
    })
}

fn tasks(answer: &Answer) -> Vec<Value> {
    let answer = answer.ok(200);
    answer["tasks"].as_array().expect("a list").clone()
}

/// The settings of a node that hears of tasks only by messages.
fn node(config: &StoreConfig) -> EngineConfig {
    EngineConfig {
        database_url: config.database_url.clone(),
        schema: config.schema.clone(),
        max_connections: 8,
        poll_interval: Duration::from_secs(3600),
        ..EngineConfig::default()
    }
}

async fn with_node(limits: Limits, test: impl AsyncFnOnce(Test)) {
    with_schema(async |config| run(config.clone(), node(&config), limits, test).await).await;
}

impl Test {
    async fn fetch(&self, worker: &str, max: usize, topics: &[&str]) -> Vec<Value> {
        tasks(&self.post(FETCH, &fetch(worker, max, topics, 0)).await)
    }

    /// The only task of a topic.
    async fn fetch_one(&self, worker: &str, topic: &str) -> Value {
        let mut tasks = self.fetch(worker, 9, &[topic]).await;
        assert_eq!(tasks.len(), 1);
        tasks.remove(0)
    }

    /// Sends the request in the background.
    fn long_poll(&self, body: &Value) -> JoinHandle<Answer> {
        let request = request("POST", &format!("/api/v1{FETCH}"), "", &body.to_string());
        let address = self.address;
        tokio::spawn(async move { raw(address, request.as_bytes()).await })
    }

    async fn until_waiting(&self, count: usize) {
        until("requests wait", async || {
            self.engine.services().waiting_requests() == count
        })
        .await;
    }

    async fn until_listening(&self) {
        until("the node listens", async || {
            self.engine.services().is_listening()
        })
        .await;
    }

    /// Starts an instance of [`ANY`].
    async fn add(&self, topic: &str, priority: i32) -> String {
        self.start(json!({"t": {"value": topic}, "p": {"value": priority}}))
            .await
    }

    async fn count(&self, condition: &str) -> i64 {
        let count = format!("SELECT count(*) FROM external_task WHERE {condition}");
        sqlx::query_scalar(AssertSqlSafe(count))
            .fetch_one(&self.pool)
            .await
            .expect("a count")
    }

    /// A transaction in which this statement has run.
    async fn hold(&self, statement: &str) -> PgConnection {
        let mut holder = database::plain_connection().await;
        let schema: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&self.pool)
            .await
            .expect("the schema");
        let statement = format!("BEGIN; SET LOCAL search_path = {schema}; {statement}");
        sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&mut holder)
            .await
            .expect("held");
        holder
    }

    /// How many statements of this test wait for a table that [`hold`](Self::hold) has
    /// locked.
    async fn blocked(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
             WHERE NOT l.granted AND c.relnamespace = current_schema()::regnamespace",
        )
        .fetch_one(&self.pool)
        .await
        .expect("a count")
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_worker_completes_a_process_with_three_tasks() {
    with_server(async |test| {
        test.deploy(THREE).await;
        let body = json!({"definitionKey": "P", "businessKey": "order 7",
            "variables": {"total": {"value": 20}, "amount": {"value": 1}}});
        let started = test.post("/process-instances", &body).await.ok(201);
        let id = text(&started["id"]);

        let task = test.fetch_one("w1", "a").await;
        assert_eq!(task["processInstanceId"], started["id"]);
        assert_eq!(task["definition"]["id"], started["definitionId"]);
        assert_eq!(task["definition"]["key"], "P");
        for (field, value) in [
            ("topic", json!("a")),
            ("workerId", json!("w1")),
            ("elementId", json!("A")),
            ("businessKey", json!("order 7")),
            ("priority", json!(0)),
            ("retries", Value::Null),
            ("errorMessage", Value::Null),
            ("notSet", json!([])),
        ] {
            assert_eq!(task[field], value, "{field}");
        }
        assert!(text(&task["lockExpiresAt"]) > text(&task["createdAt"]));
        // The input of the task hides the variable of the instance.
        assert_eq!(
            task["variables"],
            json!({"amount": {"type": "number", "value": 40}, "total": {"type": "number", "value": 20}})
        );
        assert!(test.fetch("w2", 9, &["a", "b", "c"]).await.is_empty());

        let complete = json!({"workerId": "w1", "variables": {"done": {"value": true}},
            "localVariables": {"secret": {"value": 41}}});
        let path = format!("/external-tasks/{}/complete", text(&task["id"]));
        let done = test.post(&path, &complete).await.ok(200);
        assert_eq!(done["processInstanceId"], started["id"]);
        assert_eq!(done["state"], "active");

        for topic in ["b", "c"] {
            let task = test.fetch_one("w1", topic).await;
            let names: Vec<_> = task["variables"].as_object().expect("variables").keys().collect();
            assert_eq!(names, ["amount", "done", "kept", "total"], "the local one is gone");
            let path = format!("/external-tasks/{}/complete", text(&task["id"]));
            let done = test.post(&path, &json!({"workerId": "w1"})).await.ok(200);
            assert_eq!(done["state"] == "completed", topic == "c");
        }
        let path = format!("/process-instances/{id}/variables?values=true");
        let variables = test.get(&path).await.ok(200)["variables"].clone();
        assert_eq!(variables["kept"]["value"], 42);
        assert_eq!(variables["amount"]["value"], 1);
        assert_eq!(variables.get("secret"), None);
    })
    .await;
}

/// Tasks only get fewer here. So a worker that always asks for the same topics never gets
/// a more important or older task after another one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn ten_workers_get_a_thousand_tasks_once_and_in_order() {
    const TASKS: usize = 1_000;
    with_server(async |test| {
        test.deploy(ANY).await;
        let mut starting = JoinSet::new();
        for part in 0..10 {
            let address = test.address;
            starting.spawn(async move {
                for n in (part..TASKS).step_by(10) {
                    let body = json!({"definitionKey": "P", "variables": {
                        "t": {"value": format!("t{}", n % 3)}, "p": {"value": n % 5}}});
                    let path = "/api/v1/process-instances";
                    let request = request("POST", path, "", &body.to_string());
                    raw(address, request.as_bytes()).await.ok(201);
                }
            });
        }
        while let Some(started) = starting.join_next().await {
            started.expect("started");
        }

        let mut workers = JoinSet::new();
        for worker in 0..10 {
            let address = test.address;
            workers.spawn(async move {
                let topics: &[&str] = match worker % 3 {
                    0 => &["t0", "t1", "t2"],
                    1 => &["t2", "t0"],
                    _ => &["t1"],
                };
                let body = fetch(&format!("w{worker}"), 7, topics, 0).to_string();
                let request = request("POST", &format!("/api/v1{FETCH}"), "", &body);
                let mut all = Vec::new();
                loop {
                    let found = tasks(&raw(address, request.as_bytes()).await);
                    if found.is_empty() {
                        return (topics, all);
                    }
                    all.extend(found);
                }
            });
        }
        let mut ids = HashSet::new();
        while let Some(worker) = workers.join_next().await {
            let (topics, tasks) = worker.expect("no panic");
            assert!(
                tasks
                    .iter()
                    .all(|task| topics.contains(&&*text(&task["topic"])))
            );
            let order = |task: &Value| {
                let created = text(&task["createdAt"]).parse::<jiff::Timestamp>();
                (
                    -task["priority"].as_i64().expect("a number"),
                    created.expect("a time"),
                )
            };
            assert!(tasks.iter().is_sorted_by_key(order));
            for task in tasks {
                assert!(ids.insert(text(&task["id"])), "locked twice");
            }
        }
        assert_eq!(ids.len(), TASKS);
        assert_eq!(test.count("lock_expires_at > now()").await, 1_000);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_the_worker_with_the_lock_can_change_a_task() {
    with_server(async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let task = test.fetch_one("w1", "a").await;
        let path = |what: &str| format!("/external-tasks/{}/{what}", text(&task["id"]));
        let complete = json!({"workerId": "w1", "variables": {"x": {"value": SECRET}}});
        let failure = json!({"workerId": "w1", "retries": 3, "errorMessage": SECRET});
        let extend = json!({"workerId": "w1", "lockDuration": 5_000});
        let all = [
            ("complete", &complete),
            ("failure", &failure),
            ("extend-lock", &extend),
        ];

        // Another worker.
        for (what, body) in all {
            let mut body = body.clone();
            body["workerId"] = "w2".into();
            let refused = test.post(&path(what), &body).await;
            refused.problem(409, "task-not-locked");
        }
        // The lock has expired. Only extending needs one that has not.
        test.sql("UPDATE external_task SET lock_expires_at = now() - interval '1 s'")
            .await;
        test.post(&path("extend-lock"), &extend)
            .await
            .problem(409, "lock-expired");
        let failed = test.post(&path("failure"), &failure).await.ok(200);
        assert_eq!(failed["processInstanceId"], task["processInstanceId"]);
        assert_eq!(failed["retries"], 3);

        // Another worker has it now.
        let again = test.fetch_one("w2", "a").await;
        assert_eq!((&again["id"], &again["retries"]), (&task["id"], &json!(3)));
        assert_eq!(again["errorMessage"], SECRET);
        for (what, body) in all {
            test.post(&path(what), body)
                .await
                .problem(409, "task-not-locked");
        }
        let extended = json!({"workerId": "w2", "lockDuration": 86_400_000});
        let extended = test.post(&path("extend-lock"), &extended).await.ok(200);
        assert!(text(&extended["lockExpiresAt"]) > text(&again["lockExpiresAt"]));

        // Nobody has it. Unlocking needs no worker, and can happen twice.
        for _ in 0..2 {
            let unlocked = test.post_text(&path("unlock"), "").await.ok(200);
            assert_eq!(unlocked["lockExpiresAt"], Value::Null);
        }
        for (what, body) in all {
            test.post(&path(what), body)
                .await
                .problem(409, "task-not-locked");
        }

        // It is done, or was never there.
        test.fetch_one("w1", "a").await;
        test.sql("UPDATE external_task SET lock_expires_at = now() - interval '1 s'")
            .await;
        test.post(&path("complete"), &complete).await.ok(200);
        for (what, body) in all.into_iter().chain([("unlock", &json!({}))]) {
            test.post(&path(what), body)
                .await
                .problem(404, "no-such-task");
            let nobody = format!("/external-tasks/{NOBODY}/{what}");
            test.post(&nobody, body).await.problem(404, "no-such-task");
        }
    })
    .await;
}

/// Fetching and changing a lock never wait for an instance (ADR-0067 point 9).
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_locked_instance_does_not_stop_its_worker() {
    with_server(async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let mut holder = test
            .hold("SELECT id FROM process_instance FOR UPDATE")
            .await;
        let task = test.fetch_one("w", "a").await;
        for (what, body) in [
            (
                "extend-lock",
                json!({"workerId": "w", "lockDuration": 1_000}),
            ),
            ("failure", json!({"workerId": "w", "retries": 1})),
            ("unlock", json!({})),
        ] {
            let path = format!("/external-tasks/{}/{what}", text(&task["id"]));
            test.post(&path, &body).await.ok(200);
        }
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_failed_task_comes_back_after_its_pause_and_with_retries() {
    with_server(async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let task = test.fetch_one("w", "a").await;
        let path = format!("/external-tasks/{}/failure", text(&task["id"]));
        let failure = |retries: i32, pause: u64| {
            json!({"workerId": "w", "retries": retries, "retryTimeout": pause,
                "errorMessage": "m".repeat(2_000), "errorDetails": "ä".repeat(40_000)})
        };
        let failed = test.post(&path, &failure(1, 3_600_000)).await.ok(200);
        assert!(text(&failed["lockExpiresAt"]) > text(&task["lockExpiresAt"]));
        assert!(test.fetch("w", 1, &["a"]).await.is_empty(), "the pause");
        // Cut at a character, with a mark.
        let (message, details): (String, String) =
            sqlx::query_as("SELECT error_message, error_details FROM external_task")
                .fetch_one(&test.pool)
                .await
                .expect("the error");
        assert_eq!(message.len(), 1024);
        assert!(message.ends_with("m…"));
        assert!(details.len() <= 64 * 1024 && details.len() > 64 * 1024 - 3);
        assert!(details.ends_with("ä…"));

        test.post(&path, &failure(0, 0)).await.ok(200);
        assert!(test.fetch("w", 1, &["a"]).await.is_empty(), "no retries");
        // Its worker can still give it new ones.
        test.post(&path, &failure(1, 0)).await.ok(200);
        assert_eq!(test.fetch_one("x", "a").await["retries"], 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_error_of_the_model_leaves_the_task_with_its_lock() {
    const WRONG: &str = r#"<bpmn:startEvent id="S"/>
        <bpmn:serviceTask id="X" camunda:type="external" camunda:topic="a"/><bpmn:exclusiveGateway id="G"/>
        <bpmn:endEvent id="E"/><bpmn:endEvent id="F"/>
        <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="X"/>
        <bpmn:sequenceFlow id="f2" sourceRef="X" targetRef="G"/>
        <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="E"><bpmn:conditionExpression>=ok</bpmn:conditionExpression></bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="f4" sourceRef="G" targetRef="F"><bpmn:conditionExpression>=false</bpmn:conditionExpression></bpmn:sequenceFlow>"#;
    with_server(async |test| {
        test.deploy(WRONG).await;
        let instance = test.start(json!({})).await;
        let task = test.fetch_one("w", "a").await;
        let path = format!("/external-tasks/{}/complete", text(&task["id"]));
        let complete = |ok: Value| json!({"workerId": "w", "variables": {"ok": {"value": ok}}});
        let problem = test.post(&path, &complete(json!(SECRET))).await;
        let problem = problem.problem(422, "execution-failed");
        assert_eq!(problem["elementId"], "G");
        assert_eq!(problem["cause"], "condition");

        assert_eq!(
            test.count("worker_id = 'w' AND lock_expires_at > now()")
                .await,
            1
        );
        assert_eq!(
            test.instance(&instance).await["waiting"][0]["id"],
            task["id"]
        );
        let done = test.post(&path, &complete(json!(true))).await.ok(200);
        assert_eq!(done["state"], "completed");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_worker_gets_only_the_variables_that_it_asks_for() {
    with_server(async |test| {
        test.deploy(THREE).await;
        test.start(json!({"total": {"value": 9007199254740993_i64},
            "amount": {"value": 1}, "due": {"type": "date", "value": "2026-12-24"}}))
            .await;
        let mut body = fetch("w", 1, &["a"], 0);
        for (wanted, numbers, expected) in [
            (json!([]), "json", json!({})),
            (
                json!(["amount", "none", "amount"]),
                "text",
                json!({"amount": {"type": "decimal", "value": "18014398509481986"}}),
            ),
            (
                json!(["due", "total"]),
                "text",
                json!({"due": {"type": "date", "value": "2026-12-24"},
                    "total": {"type": "number", "value": "9007199254740993"}}),
            ),
        ] {
            body["topics"][0]["variables"] = wanted;
            body["numbers"] = numbers.into();
            let mut found = tasks(&test.post(FETCH, &body).await);
            let mut variables = found[0]["variables"].take();
            // Whether a large number is a `decimal` is not the question here.
            if let Some(amount) = variables.get_mut("amount") {
                amount["type"] = "decimal".into();
            }
            assert_eq!(variables, expected);
            test.sql("UPDATE external_task SET lock_expires_at = NULL")
                .await;
        }
    })
    .await;
}

/// A stored value that cannot be read stops neither its task nor others.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_damaged_variable_does_not_stop_its_task() {
    with_server(async |test| {
        test.deploy(ANY).await;
        for _ in 0..2 {
            test.add("a", 0).await;
        }
        test.sql("UPDATE variable SET type = 'number' WHERE name = 't'")
            .await;
        let found = test.fetch("w", 9, &["a"]).await;
        assert_eq!(found.len(), 2);
        for task in found {
            assert_eq!(task["variables"]["t"]["omitted"], "unreadable");
            assert_eq!(task["variables"]["t"].get("value"), None);
            assert_eq!(task["variables"]["p"]["value"], 0);
        }
    })
    .await;
}

/// The bytes of the whole answer count. What does not fit is not locked, but there is
/// always one task.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_answer_ends_before_its_size_limit() {
    let limits = Limits {
        max_variables: 10_000,
        ..Limits::default()
    };
    with_node(limits, async |test| {
        test.deploy(ANY).await;
        // A control character is stored as one byte and written as six.
        for _ in 0..5 {
            test.start(json!({"t": {"value": "a"}, "p": {"value": 0},
                "v": {"value": "\u{1}".repeat(400)}}))
                .await;
        }
        let answer = test.post(FETCH, &fetch("w", 9, &["a"], 0)).await;
        let found = tasks(&answer);
        assert!(answer.body.len() <= 10_000, "{}", answer.body.len());
        assert_eq!(found.len(), 3);
        assert_eq!(test.count("worker_id IS NOT NULL").await, 3);
        assert_eq!(test.fetch("w", 9, &["a"]).await.len(), 2);

        // Of small tasks, the most bytes are not those of variables.
        for _ in 0..30 {
            test.add("s", 0).await;
        }
        let answer = test.post(FETCH, &fetch("w", 100, &["s"], 0)).await;
        let count = tasks(&answer).len();
        assert!(answer.body.len() <= 10_000, "{}", answer.body.len());
        assert!((10..30).contains(&count), "{count}");
        assert_eq!(
            test.count("topic = 's' AND worker_id IS NOT NULL").await,
            i64::try_from(count).expect("a small number")
        );

        // Alone it is too long: the task comes without this value.
        test.start(json!({"t": {"value": "b"}, "p": {"value": 1},
            "large": {"value": "x".repeat(20_000)}, "small": {"value": "x"}}))
            .await;
        test.add("b", 0).await;
        let found = test.fetch("w", 9, &["b"]).await;
        assert_eq!(found[0]["variables"]["large"]["omitted"], "too-large");
        assert_eq!(found[0]["variables"]["small"]["value"], "x");
        // Each of these fits, but not all of them.
        test.start(json!({"t": {"value": "c"}, "p": {"value": 1},
            "v1": {"value": "x".repeat(6_000)}, "v2": {"value": "x".repeat(6_000)}}))
            .await;
        let answer = test.post(FETCH, &fetch("w", 9, &["c"], 0)).await;
        assert!(answer.body.len() <= 10_000, "{}", answer.body.len());
        let found = tasks(&answer);
        assert!(found[0]["variables"]["v1"]["value"].is_string());
        assert_eq!(found[0]["variables"]["v2"]["omitted"], "too-large");
    })
    .await;
}

/// The example of `docs/api.md`.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_example_of_the_documentation_runs() {
    const SHIPPING: &str = include_str!("../../../docs/examples/shipping.bpmn");
    with_server(async |test| {
        let deployed = test.post("/deployments", &deployment(SHIPPING)).await;
        assert_eq!(deployed.ok(201)["warnings"], json!([]));
        let body = json!({"definitionKey": "shipping", "variables": {"goods": {"value": "books"}}});
        test.post("/process-instances", &body).await.ok(201);
        for topic in ["reserve", "pack", "send"] {
            let all = ["reserve", "pack", "send"];
            let task = test.fetch("w", 1, &all).await.remove(0);
            assert_eq!(task["topic"], topic);
            assert_eq!(task["variables"]["goods"]["value"], "books");
            let path = format!("/external-tasks/{}/complete", text(&task["id"]));
            let done = test.post(&path, &json!({"workerId": "w"})).await.ok(200);
            assert_eq!(done["state"] == "completed", topic == "send");
        }
    })
    .await;
}

/// Somebody is working on the row, so the change is tried until it is free.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_change_of_a_lock_waits_for_the_row() {
    with_server(async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let task = test.fetch_one("w", "a").await;
        let mut holder = test.hold("SELECT id FROM external_task FOR UPDATE").await;
        let scans = async || {
            sqlx::query_scalar::<_, i64>(
                "SELECT idx_scan FROM pg_stat_user_tables
                 WHERE schemaname = current_schema() AND relname = 'external_task'",
            )
            .fetch_one(&test.pool)
            .await
            .expect("the statistics")
        };
        let before = scans().await;
        let path = format!("/api/v1/external-tasks/{}/extend-lock", text(&task["id"]));
        let body = json!({"workerId": "w", "lockDuration": 3_600_000}).to_string();
        let extend = request("POST", &path, "", &body);
        let address = test.address;
        let extending = tokio::spawn(async move { raw(address, extend.as_bytes()).await });
        // Each try looks for the row twice, and other statements are done.
        until("it tries again", async || scans().await > before + 20).await;
        assert!(!extending.is_finished());
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
        let extended = extending.await.expect("an answer").ok(200);
        assert!(text(&extended["lockExpiresAt"]) > text(&task["lockExpiresAt"]));
    })
    .await;
}

/// Room is taken before anything is locked.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn without_room_for_the_answer_nothing_is_locked() {
    let limits = Limits {
        answers: (READ_MEMORY, READ_MEMORY),
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_node(limits, async |test| {
        test.deploy(ANY).await;
        let instance = test.add("a", 0).await;
        // Reading an instance has all the room.
        let mut holder = test.hold("LOCK TABLE element_instance").await;
        let path = format!("/api/v1/process-instances/{instance}");
        let request = request("GET", &path, "", "");
        let address = test.address;
        let reading = tokio::spawn(async move { raw(address, request.as_bytes()).await });
        until("it reads", async || test.blocked().await == 1).await;
        let body = fetch("w", 1, &["a"], 0);
        test.post(FETCH, &body).await.problem(503, "busy");
        assert_eq!(test.count("worker_id IS NOT NULL").await, 0);
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
        reading.await.expect("an answer").ok(200);
        assert_eq!(tasks(&test.post(FETCH, &body).await).len(), 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_new_task_wakes_the_requests_one_after_another_on_every_node() {
    with_schema(async |config| {
        let other = (config.clone(), node(&config));
        run(
            config.clone(),
            node(&config),
            Limits::default(),
            async |a| {
                run(other.0, other.1, Limits::default(), async |b| {
                    a.deploy(ANY).await;
                    a.until_listening().await;
                    b.until_listening().await;

                    // On the same node: only one gets it, the other one goes on waiting.
                    let first = a.long_poll(&fetch("w1", 1, &["a", "b"], 60_000));
                    a.until_waiting(1).await;
                    let second = a.long_poll(&fetch("w2", 1, &["a"], 60_000));
                    a.until_waiting(2).await;
                    a.add("a", 0).await;
                    assert_eq!(tasks(&first.await.expect("an answer")).len(), 1);
                    a.until_waiting(1).await;
                    assert!(!second.is_finished());

                    // From another node.
                    b.add("a", 0).await;
                    let found = tasks(&second.await.expect("an answer"));
                    assert_eq!(found[0]["workerId"], "w2");

                    // A request that has one of several tasks wakes the next one.
                    let waiting: Vec<_> = (0..3)
                        .map(|_| b.long_poll(&fetch("w3", 1, &["c"], 60_000)))
                        .collect();
                    b.until_waiting(3).await;
                    let mut holder = b.hold("LOCK TABLE external_task IN SHARE MODE").await;
                    let adding: Vec<_> = (0..3)
                        .map(|_| {
                            let body = json!({"definitionKey": "P", "variables": {
                            "t": {"value": "c"}, "p": {"value": 0}}});
                            let path = "/api/v1/process-instances";
                            let request = request("POST", path, "", &body.to_string());
                            let address = a.address;
                            tokio::spawn(async move { raw(address, request.as_bytes()).await })
                        })
                        .collect();
                    until("all are blocked", async || a.blocked().await == 3).await;
                    sqlx::raw_sql("ROLLBACK")
                        .execute(&mut holder)
                        .await
                        .expect("free");
                    for started in adding {
                        started.await.expect("an answer").ok(201);
                    }
                    let mut ids = BTreeSet::new();
                    for waiting in waiting {
                        let found = tasks(&waiting.await.expect("an answer"));
                        assert!(ids.insert(text(&found[0]["id"])));
                    }

                    // An unlocked task, and one that failed without a pause.
                    let task = a.fetch("w", 1, &["a", "b"]).await;
                    assert!(task.is_empty());
                    let id = ids.pop_first().expect("a task");
                    for (path, body) in [
                        (format!("/external-tasks/{id}/unlock"), json!({})),
                        (
                            format!("/external-tasks/{id}/failure"),
                            json!({"workerId": "w3", "retries": 1}),
                        ),
                    ] {
                        let waiting = b.long_poll(&fetch("w3", 1, &["c"], 60_000));
                        b.until_waiting(1).await;
                        a.post(&path, &body).await.ok(200);
                        let found = tasks(&waiting.await.expect("an answer"));
                        assert_eq!(text(&found[0]["id"]), id);
                    }
                })
                .await;
            },
        )
        .await;
    })
    .await;
}

/// One command has created them, so they are only one piece of news for each node.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn three_tasks_of_one_command_reach_three_requests_on_another_node() {
    const PARALLEL: &str = r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="G"/>
        <bpmn:serviceTask id="A" camunda:type="external" camunda:topic="a"/>
        <bpmn:serviceTask id="B" camunda:type="external" camunda:topic="a"/>
        <bpmn:serviceTask id="C" camunda:type="external" camunda:topic="a"/>
        <bpmn:sequenceFlow id="f0" sourceRef="S" targetRef="G"/>
        <bpmn:sequenceFlow id="f1" sourceRef="G" targetRef="A"/>
        <bpmn:sequenceFlow id="f2" sourceRef="G" targetRef="B"/>
        <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="C"/>"#;
    with_schema(async |config| {
        let other = (config.clone(), node(&config));
        let engine = node(&config);
        run(config, engine, Limits::default(), async |a| {
            run(other.0, other.1, Limits::default(), async |b| {
                a.deploy(PARALLEL).await;
                b.until_listening().await;
                let waiting: Vec<_> = (0..3)
                    .map(|_| b.long_poll(&fetch("w", 1, &["a"], 60_000)))
                    .collect();
                b.until_waiting(3).await;
                a.start(json!({})).await;
                let mut elements = BTreeSet::new();
                for waiting in waiting {
                    let waiting = tokio::time::timeout(PATIENT / 2, waiting).await;
                    let found = tasks(&waiting.expect("at once").expect("an answer"));
                    elements.insert(text(&found[0]["elementId"]));
                }
                assert_eq!(elements.len(), 3);
            })
            .await;
        })
        .await;
    })
    .await;
}

/// What happened meanwhile is found as soon as the node hears of others again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_that_has_lost_its_connection_for_messages_listens_again() {
    // Only the connections of this node have this name, which is as long as the usual one.
    const NAME: &str = "application_name\0heard";
    with_schema(async |config| {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let proxy = tokio::spawn(forward(listener, "application_name\0agata", NAME));
        let through = EngineConfig {
            database_url: database::with_options(
                &config.database_url,
                &format!("host=127.0.0.1&port={port}"),
            ),
            ..node(&config)
        };
        let other = (config.clone(), node(&config));
        run(config, through, Limits::default(), async |a| {
            a.deploy(ANY).await;
            a.until_listening().await;
            a.add("a", 0).await;
            a.fetch_one("w1", "a").await;
            let waiting = a.long_poll(&fetch("w2", 1, &["a"], 60_000));
            a.until_waiting(1).await;
            // Nobody tells this.
            a.sql("UPDATE external_task SET lock_expires_at = NULL")
                .await;
            let ended: Vec<bool> = sqlx::query_scalar(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                 WHERE datname = current_database() AND application_name = 'heard'
                     AND query LIKE 'LISTEN %'",
            )
            .fetch_all(&a.pool)
            .await
            .expect("an answer");
            assert_eq!(ended, [true], "only this one");
            let waiting = tokio::time::timeout(PATIENT / 2, waiting).await;
            let found = tasks(&waiting.expect("it listens again").expect("an answer"));
            assert_eq!(found[0]["workerId"], "w2");

            let waiting = a.long_poll(&fetch("w2", 1, &["b"], 60_000));
            a.until_waiting(1).await;
            a.until_listening().await;
            run(other.0, other.1, Limits::default(), async |b| {
                b.add("b", 0).await;
                let waiting = tokio::time::timeout(PATIENT / 2, waiting).await;
                let found = waiting.expect("it hears others").expect("an answer");
                assert_eq!(tasks(&found).len(), 1);
            })
            .await;
        })
        .await;
        proxy.abort();
    })
    .await;
}

/// A lock that expires tells nobody.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_looks_for_expired_locks() {
    with_schema(async |config| {
        let engine = EngineConfig {
            poll_interval: Duration::from_millis(20),
            ..node(&config)
        };
        run(config, engine, Limits::default(), async |test| {
            test.deploy(ANY).await;
            test.add("a", 0).await;
            test.fetch_one("w1", "a").await;
            let waiting = test.long_poll(&fetch("w2", 1, &["a"], 60_000));
            test.until_waiting(1).await;
            test.sql("UPDATE external_task SET lock_expires_at = now()")
                .await;
            assert_eq!(tasks(&waiting.await.expect("an answer")).len(), 1);
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_request_that_waits_ends_with_its_time_its_client_or_the_server() {
    with_node(Limits::default(), async |test| {
        test.deploy(ANY).await;
        let empty = test.post(FETCH, &fetch("w", 1, &["a"], 50)).await;
        assert!(tasks(&empty).is_empty());

        // The client is gone, and the next one gets the task.
        let body = fetch("w1", 1, &["a"], 60_000).to_string();
        let mut gone = TcpStream::connect(test.address)
            .await
            .expect("a connection");
        let text = request("POST", &format!("/api/v1{FETCH}"), "", &body);
        gone.write_all(text.as_bytes()).await.expect("sent");
        test.until_waiting(1).await;
        drop(gone);
        test.until_waiting(0).await;
        test.add("a", 0).await;
        assert_eq!(test.count("worker_id IS NOT NULL").await, 0);

        // It goes while its fetch is at work: the task is not locked for nobody.
        let mut holder = test.hold("LOCK TABLE variable").await;
        let mut gone = TcpStream::connect(test.address)
            .await
            .expect("a connection");
        gone.write_all(text.as_bytes()).await.expect("sent");
        until("it reads variables", async || test.blocked().await == 1).await;
        drop(gone);
        until("the handler is gone", async || {
            test.engine.services().requests_for_tasks() == 0
        })
        .await;
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
        holder.close().await.expect("closed");
        let found = tasks(
            &test
                .long_poll(&fetch("w2", 1, &["a"], 60_000))
                .await
                .expect("one"),
        );
        assert_eq!(found[0]["workerId"], "w2");

        let waiting = test.long_poll(&fetch("w1", 1, &["a"], 60_000));
        test.until_waiting(1).await;
        test.engine.shutdown().await;
        let ended = tokio::time::timeout(PATIENT / 2, waiting).await;
        let ended = ended.expect("at once").expect("an answer");
        ended.problem(503, "shutting-down");
    })
    .await;
}

/// Another request has skipped the task meanwhile, and gets it now.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_task_of_a_client_that_is_gone_goes_to_the_next_one_at_once() {
    with_schema(async |config| {
        // Few of the connections are for commands, so two can fetch at once.
        let engine = EngineConfig {
            max_connections: 20,
            commands: CommandOptions {
                database_slots: Some(4),
                ..CommandOptions::default()
            },
            ..node(&config)
        };
        run(config, engine, Limits::default(), async |test| {
            test.deploy(ANY).await;
            test.until_listening().await;
            test.add("a", 0).await;
            let mut holder = test.hold("LOCK TABLE variable").await;
            // It could take more, so it does not know of any other task.
            let body = fetch("w1", 5, &["a"], 60_000).to_string();
            let first = request("POST", &format!("/api/v1{FETCH}"), "", &body);
            let mut gone = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            gone.write_all(first.as_bytes()).await.expect("sent");
            until("it reads variables", async || test.blocked().await == 1).await;
            let second = test.long_poll(&fetch("w2", 1, &["a"], 60_000));
            test.until_waiting(1).await;
            drop(gone);
            until("the handler is gone", async || {
                test.engine.services().requests_for_tasks() == 1
            })
            .await;
            sqlx::raw_sql("ROLLBACK")
                .execute(&mut holder)
                .await
                .expect("free");
            // This node looks for tasks only every hour.
            let second = tokio::time::timeout(PATIENT / 2, second).await;
            let found = tasks(&second.expect("at once").expect("an answer"));
            assert_eq!(found[0]["workerId"], "w2");
        })
        .await;
    })
    .await;
}

/// A statement that nobody waits for any more does not keep its locks.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_server_ends_a_fetch_that_takes_too_long() {
    with_server(async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let mut holder = test.hold("LOCK TABLE variable").await;
        let begin = std::time::Instant::now();
        let busy = test.post(FETCH, &fetch("w", 1, &["a"], 0)).await;
        busy.problem(503, "busy");
        until("nothing waits in the server", async || {
            test.blocked().await == 0
        })
        .await;
        // Its own limit for a statement is 30 s.
        assert!(begin.elapsed() < Duration::from_secs(20));
        assert_eq!(test.count("worker_id IS NULL").await, 1);
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
        assert_eq!(test.fetch("w", 1, &["a"]).await.len(), 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn too_many_requests_that_wait_are_refused_but_not_others() {
    let limits = Limits {
        connections: (8, 8),
        long_polls: (3, 2),
        ..Limits::default()
    };
    with_node(limits, async |test| {
        test.deploy(ANY).await;
        let body = fetch("w", 1, &["a"], 60_000);
        let waiting = [test.long_poll(&body), test.long_poll(&body)];
        test.until_waiting(2).await;
        let refused = test.post(FETCH, &body).await;
        refused.problem(503, "too-many-long-polls");
        assert!(refused.head.contains("retry-after: 5"), "{refused:?}");
        // Whoever does not wait is served, and so is one for whom there is a task.
        assert!(test.fetch("w", 1, &["a"]).await.is_empty());
        test.add("b", 0).await;
        let found = test.post(FETCH, &fetch("w", 1, &["b"], 60_000)).await;
        assert_eq!(tasks(&found).len(), 1);
        for request in &waiting {
            request.abort();
        }
        // The places are free again.
        test.until_waiting(0).await;
        test.add("a", 0).await;
        assert_eq!(tasks(&test.post(FETCH, &body).await).len(), 1);
    })
    .await;
}

/// They hold nothing that others need.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn requests_that_wait_leave_everything_to_others() {
    let limits = Limits {
        requests: (30_000, 30_000),
        answers: (100_000, 100_000),
        ..Limits::default()
    };
    with_node(limits, async |test| {
        test.deploy(ANY).await;
        // Together they are longer than the memory for requests.
        let mut body = fetch("w", 1, &["a"], 60_000);
        let names: Vec<_> = (0..100).map(|n| format!("a long name {n:020}")).collect();
        body["topics"][0]["variables"] = names.into();
        assert!(20 * body.to_string().len() > 2 * 30_000);
        let mut waiting = Vec::new();
        for count in 1..=20 {
            waiting.push(test.long_poll(&body));
            test.until_waiting(count).await;
        }
        // All connections are back.
        until("the pool is idle", async || {
            let pool = test.engine.pool();
            pool.num_idle() == usize::try_from(pool.size()).expect("a size")
        })
        .await;
        let large = "x".repeat(10_000);
        let instance = test
            .start(json!({"t": {"value": "b"}, "p": {"value": 0}, "v": {"value": large}}))
            .await;
        let path = format!("/process-instances/{instance}/variables?values=true");
        test.get(&path).await.ok(200);
        test.post_text(&format!("/process-instances/{instance}/cancel"), "")
            .await
            .ok(200);
        for request in waiting {
            request.abort();
        }
        test.until_waiting(0).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_malformed_request_of_a_worker_says_what_is_wrong() {
    with_server(async |test| {
        let good = fetch("w", 1, &["a"], 0);
        let topic = |topic: Value| json!({"workerId": "w", "topics": [topic]});
        let with = |field: &str, value: Value| {
            let mut body = good.clone();
            body[field] = value;
            body
        };
        let many: Vec<_> = (0..101).map(|n| format!("t{n}")).collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        let long: Vec<_> = (0..40).map(|n| format!("{n}{}", "t".repeat(998))).collect();
        let long: Vec<_> = long.iter().map(String::as_str).collect();
        for (body, about) in [
            (json!({"topics": good["topics"]}), "workerId"),
            (with("workerId", " ".into()), "workerId"),
            (with("workerId", "a\u{0}".into()), "workerId"),
            (with("workerId", "w".repeat(256).into()), "workerId"),
            (with("maxTasks", 0.into()), "maxTasks"),
            (with("maxTasks", 101.into()), "maxTasks"),
            (with("waitTimeout", 60_001.into()), "waitTimeout"),
            (with("waitTimeout", (-1).into()), ""),
            (with("numbers", "x".into()), ""),
            (
                with("asyncResponseTimeout", 1.into()),
                "asyncResponseTimeout",
            ),
            (with("topics", json!([])), "topics"),
            (fetch("w", 1, &["a", "a"], 0), "topics"),
            (fetch("w", 1, &many, 0), "topics"),
            (fetch("w", 1, &long, 0), "topics"),
            (topic(json!({"topic": "a"})), "lockDuration"),
            (
                topic(json!({"topic": "a", "lockDuration": 0})),
                "lockDuration",
            ),
            (
                topic(json!({"topic": "a", "lockDuration": 31_536_000_001_u64})),
                "lockDuration",
            ),
            (topic(json!({"topic": "", "lockDuration": 1})), "topic"),
            (
                topic(json!({"topic": "a", "lockDuration": 1, "variables": many})),
                "variables",
            ),
            (
                topic(json!({"topic": "a", "lockDuration": 1, "variables": ["\u{0}"]})),
                "variables",
            ),
        ] {
            let problem = test
                .post(FETCH, &body)
                .await
                .problem(400, "malformed-request");
            assert!(
                text(&problem["detail"]).contains(about),
                "{about}: {problem}"
            );
        }
        for (what, body, about) in [
            ("complete", json!({}), "workerId"),
            ("complete", json!({"workerId": ""}), "workerId"),
            ("failure", json!({"workerId": "w"}), "retries"),
            (
                "failure",
                json!({"workerId": "w", "retries": -1}),
                "retries",
            ),
            (
                "failure",
                json!({"workerId": "w", "retries": 1, "retryTimeout": 31_536_000_001_u64}),
                "retryTimeout",
            ),
            (
                "failure",
                json!({"workerId": "w", "retries": 1, "errorDetails": "a\u{0}"}),
                "errorDetails",
            ),
            ("extend-lock", json!({"workerId": "w"}), "lockDuration"),
            (
                "extend-lock",
                json!({"workerId": "w", "lockDuration": 0}),
                "lockDuration",
            ),
        ] {
            let path = format!("/external-tasks/{NOBODY}/{what}");
            let problem = test
                .post(&path, &body)
                .await
                .problem(400, "malformed-request");
            assert!(
                text(&problem["detail"]).contains(about),
                "{about}: {problem}"
            );
        }
        let twice = json!({"workerId": "w", "variables": {"a": {"type": "x", "value": 1}}});
        for field in ["variables", "localVariables"] {
            let mut body = json!({"workerId": "w"});
            body[field] = twice["variables"].clone();
            let path = format!("/external-tasks/{NOBODY}/complete");
            test.post(&path, &body)
                .await
                .problem(400, "invalid-variable");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_client_leaves_places_for_the_fetches_of_others() {
    let limits = Limits {
        fetches: (2, 1),
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let mut holder = test.hold("LOCK TABLE variable").await;
        let first = test.long_poll(&fetch("w", 1, &["a"], 0));
        until("it reads variables", async || test.blocked().await == 1).await;
        test.post(FETCH, &fetch("w", 1, &["a"], 0))
            .await
            .problem(503, "busy");
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
        assert_eq!(tasks(&first.await.expect("an answer")).len(), 1);
    })
    .await;
}

/// Many changes of one client do not delay those of another one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_client_leaves_places_for_the_changes_of_locks_of_others() {
    let limits = Limits {
        lock_changes: (4, 1),
        wait: Duration::from_millis(50),
        ..Limits::default()
    };
    with_node(limits, async |test| {
        test.deploy(ANY).await;
        test.add("a", 0).await;
        let task = test.fetch_one("w", "a").await;
        let path = |what: &str| format!("/api/v1/external-tasks/{}/{what}", text(&task["id"]));
        let mut holder = test.hold("LOCK TABLE external_task").await;
        let address = test.address;
        let unlock = request("POST", &path("unlock"), "", "");
        let first = tokio::spawn({
            let unlock = unlock.clone();
            async move { raw(address, unlock.as_bytes()).await }
        });
        until("it waits for the table", async || test.blocked().await == 1).await;
        let second = raw(address, unlock.as_bytes()).await;
        second.problem(503, "busy");

        // Another address of this computer is another client.
        let socket = TcpSocket::new_v4().expect("a socket");
        let own = "127.0.0.2:0".parse().expect("an address");
        socket.bind(own).expect("an own address");
        let mut other = socket.connect(address).await.expect("a connection");
        let body = json!({"workerId": "x", "lockDuration": 1}).to_string();
        let extend = request("POST", &path("extend-lock"), "", &body);
        other.write_all(extend.as_bytes()).await.expect("sent");
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("free");
        first.await.expect("an answer").ok(200);
        let mut answer = String::new();
        let read = other.read_to_string(&mut answer);
        read.await.expect("an answer");
        // It had its turn.
        parse(&answer).problem(409, "task-not-locked");
    })
    .await;
}
