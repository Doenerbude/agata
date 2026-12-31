//! Requests with an `Idempotency-Key` (ADR-0068 point 5).

mod common;

use std::time::Duration;

use agata_engine::EngineConfig;
use agata_server::http::limits::Limits;
use agata_store_pg::StoreConfig;
use common::database::{forward, with_options, with_schema};
use common::*;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::JoinSet;

const START: &str = "/process-instances";
const DEPLOY: &str = "/deployments";

/// A user task `T`, and then the end.
const TASK: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
    <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="E"/>"#;

const EXTERNAL: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:serviceTask id="X" camunda:type="external" camunda:topic="t"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="X"/>
    <bpmn:sequenceFlow id="f2" sourceRef="X" targetRef="E"/>"#;

/// Waits for `T`, and then needs the variable `ok`.
const CONDITION: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T"/><bpmn:exclusiveGateway id="G"/>
    <bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
    <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="G"/>
    <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="E"><bpmn:conditionExpression>=ok</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="f4" sourceRef="G" targetRef="E"><bpmn:conditionExpression>=false</bpmn:conditionExpression></bpmn:sequenceFlow>"#;

fn node(config: &StoreConfig) -> EngineConfig {
    EngineConfig {
        database_url: config.database_url.clone(),
        schema: config.schema.clone(),
        max_connections: 10,
        ..EngineConfig::default()
    }
}

/// Two servers with one database.
async fn with_two(test: impl AsyncFnOnce(&Test, &Test)) {
    with_schema(async |config| {
        let (one, other) = (node(&config), node(&config));
        run(config.clone(), one, Limits::default(), async |one| {
            run(config.clone(), other, Limits::default(), async |other| {
                test(&one, &other).await;
            })
            .await;
        })
        .await;
    })
    .await;
}

fn keyed(path: &str, key: &str, body: &str) -> String {
    let header = format!("Idempotency-Key: {key}\r\n");
    request("POST", &format!("/api/v1{path}"), &header, body)
}

impl Test {
    async fn with_key(&self, path: &str, key: &str, body: &Value) -> Answer {
        let request = keyed(path, key, &body.to_string());
        raw(self.address, request.as_bytes()).await
    }

    async fn count(&self, table: &str) -> i64 {
        let count = format!("SELECT count(*) FROM {table}");
        sqlx::query_scalar(AssertSqlSafe(count))
            .fetch_one(&self.pool)
            .await
            .expect("a count")
    }

    /// The task that the instance waits for.
    async fn waiting(&self, instance: &str) -> String {
        text(&self.instance(instance).await["waiting"][0]["id"])
    }

    /// Whether so many statements wait for another transaction with the same key.
    async fn keys_wait(&self, count: i64) -> bool {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity a JOIN pg_locks l ON l.pid = a.pid
             WHERE NOT l.granted AND a.query LIKE 'INSERT INTO idempotency_key%'
                 AND a.pid IN (SELECT pid FROM pg_locks WHERE relation = to_regclass('idempotency_key'))",
        )
        .fetch_one(&self.pool)
        .await
        .expect("a count");
        waiting == count
    }
}

/// Uses a key for a request that nobody else sends.
async fn write_key(transaction: &mut PgConnection, key: &str) {
    sqlx::query(
        "INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
         VALUES ('anonymous', $1, '', 200, '', now() + interval '1 h')",
    )
    .bind(key)
    .execute(transaction)
    .await
    .expect("written");
}

/// Sends the same request many times at the same moment to both servers. Returns the only
/// answer. Few deployments can wait, so some are `busy` and try again.
async fn at_once(one: &Test, other: &Test, path: &str, body: &Value) -> Answer {
    let mut requests = JoinSet::new();
    for n in 0..24 {
        let address = if n % 2 == 0 { one } else { other }.address;
        let request = keyed(path, "at-once", &body.to_string());
        requests.spawn(async move {
            loop {
                let answer = raw(address, request.as_bytes()).await;
                if answer.status != 503 {
                    return answer;
                }
                answer.problem(503, "busy");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
    }
    let answers = requests.join_all().await;
    let first = answers[0].body.clone();
    for answer in &answers {
        assert!(answer.status < 300, "{answer:?}");
        assert_eq!(answer.body, first);
        assert_eq!(answer.status, answers[0].status);
    }
    answers.into_iter().next().expect("the first one")
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_same_request_at_once_and_later_has_one_effect() {
    with_two(async |one, other| {
        let deploy = deployment(&document("P", TASK));
        let deployed = at_once(one, other, DEPLOY, &deploy).await;
        assert_eq!(deployed.ok(201)["definitions"][0]["version"], 1);
        assert_eq!(one.count("deployment").await, 1);
        assert_eq!(one.count("process_definition").await, 1);

        one.sql("DELETE FROM idempotency_key").await;
        let start = json!({"definitionKey": "P", "businessKey": "b"});
        let started = at_once(one, other, START, &start).await;
        assert_eq!(one.count("process_instance").await, 1);
        let later = other.with_key(START, "at-once", &start).await;
        assert_eq!((later.status, &later.body), (201, &started.body));
        assert!(later.head.contains("content-type: application/json"));
        assert_eq!(one.count("process_instance").await, 1);

        one.sql("DELETE FROM idempotency_key").await;
        let instance = text(&started.json()["id"]);
        let complete = format!("/user-tasks/{}/complete", one.waiting(&instance).await);
        let done = at_once(one, other, &complete, &json!({})).await;
        assert_eq!(done.ok(200)["state"], "completed");
        // The task and the instance are gone.
        let later = one.with_key(&complete, "at-once", &json!({})).await;
        assert_eq!((later.status, later.body), (200, done.body));
        for key in ["another", "another"] {
            other
                .with_key(&complete, key, &json!({}))
                .await
                .problem(404, "no-such-task");
        }
        assert_eq!(one.count("idempotency_key").await, 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_external_task_is_completed_once() {
    with_two(async |one, other| {
        one.deploy(EXTERNAL).await;
        one.start(json!({})).await;
        let fetch = json!({"workerId": "w", "maxTasks": 1, "topics": [{"topic": "t", "lockDuration": 60_000}]});
        let fetched = one.post("/external-tasks/fetch-and-lock", &fetch).await.ok(200);
        let complete = format!("/external-tasks/{}/complete", text(&fetched["tasks"][0]["id"]));
        // A failed request does not use up the key.
        one.with_key(&complete, "at-once", &json!({"workerId": "other"}))
            .await
            .problem(409, "task-not-locked");
        let body = json!({"workerId": "w", "variables": {"x": {"value": SECRET}}});
        let done = at_once(one, other, &complete, &body).await;
        assert_eq!(done.ok(200)["state"], "completed");
        let stored: String = sqlx::query_scalar("SELECT k::text FROM idempotency_key k")
            .fetch_one(&one.pool)
            .await
            .expect("one key");
        assert!(!stored.contains(SECRET), "only a hash of the request");
    })
    .await;
}

/// MSG-5: who is slower finds nobody any more, and still gets the first answer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_is_received_once() {
    with_two(async |one, other| {
        let receive = r#"<bpmn:startEvent id="S"/><bpmn:receiveTask id="A" messageRef="M"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>"#;
        let process = "<bpmn:process ";
        let message = format!(r#"<bpmn:message id="M" name="paid"/>{process}"#);
        let model = deployment(&document("P", receive).replace(process, &message));
        one.post(DEPLOY, &model).await.ok(201);
        let body = json!({"name": "paid", "variables": {"x": {"value": SECRET}}});
        // A failed request does not use up the key.
        one.with_key("/messages", "at-once", &body)
            .await
            .problem(404, "no-receiver");
        for _ in 0..10 {
            one.sql("DELETE FROM idempotency_key").await;
            one.start(json!({})).await;
            let received = at_once(one, other, "/messages", &body).await;
            assert_eq!(received.ok(200)["state"], "completed");
            // Another instance that waits does not get the old message.
            let id = one.start(json!({})).await;
            let again = one.with_key("/messages", "at-once", &body).await;
            assert_eq!((again.status, again.body), (200, received.body));
            assert_eq!(one.instance(&id).await["state"], "active");
            one.with_key("/messages", "another", &body).await.ok(200);
        }
    })
    .await;
}

/// The other transaction has written the key, and ends only when this request waits for it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn who_loses_the_race_changes_nothing() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let start = json!({"definitionKey": "P"});
        let first = test.with_key(START, "k", &start).await;
        first.ok(201);
        test.sql("CREATE TABLE saved AS SELECT * FROM idempotency_key").await;
        for (commits, is_same) in [(true, true), (true, false), (false, true)] {
            test.sql("DELETE FROM idempotency_key").await;
            let before = test.count("process_instance").await;
            let mut other = test.pool.begin().await.expect("a transaction");
            let hash = if is_same { "request_hash" } else { "sha256('')" };
            let insert = format!(
                "INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
                 SELECT principal, key, {hash}, status, answer, expires_at FROM saved"
            );
            sqlx::raw_sql(AssertSqlSafe(insert))
                .execute(&mut *other)
                .await
                .expect("written");
            let end = async {
                until("it waits for the key", async || test.keys_wait(1).await).await;
                if commits {
                    other.commit().await.expect("stored");
                } else {
                    other.rollback().await.expect("rolled back");
                }
            };
            let (answer, ()) = tokio::join!(test.with_key(START, "k", &start), end);
            let after = test.count("process_instance").await;
            match (commits, is_same) {
                (true, true) => assert_eq!((answer.status, &answer.body), (201, &first.body)),
                (true, false) => {
                    answer.problem(422, "idempotency-key-reused");
                }
                (false, _) => assert_ne!(answer.ok(201)["id"], first.json()["id"]),
            }
            assert_eq!(after - before, i64::from(!commits));
        }
    })
    .await;
}

/// The same for the other commands: whatever they have written is rolled back.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_deployment_and_a_completion_that_lose_the_race_are_rolled_back() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let instance = test.start(json!({})).await;
        let task = test.waiting(&instance).await;
        let complete = format!("/user-tasks/{task}/complete");
        let deploy = deployment(&document("P", TASK));
        for (path, body) in [(DEPLOY, &deploy), (&*complete, &json!({}))] {
            let mut other = test.pool.begin().await.expect("a transaction");
            write_key(&mut other, "k").await;
            let end = async {
                until("it waits for the key", async || test.keys_wait(1).await).await;
                other.commit().await.expect("stored");
            };
            let (answer, ()) = tokio::join!(test.with_key(path, "k", body), end);
            answer.problem(422, "idempotency-key-reused");
            test.sql("DELETE FROM idempotency_key").await;
        }
        assert_eq!(test.count("deployment").await, 1);
        assert_eq!(test.count("process_definition").await, 1);
        assert_eq!(test.waiting(&instance).await, task);
        // Nothing is left behind, not even a lock.
        test.with_key(&complete, "k", &json!({})).await.ok(200);
        test.with_key(DEPLOY, "k2", &deploy).await.ok(201);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_key_is_only_for_the_same_request() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let start = json!({"definitionKey": "P"});
        let started = test.with_key(START, SECRET, &start).await;
        started.ok(201);
        let same = start.to_string();
        let instance = text(&started.json()["id"]);
        let complete = format!("/user-tasks/{}/complete", test.waiting(&instance).await);
        for (path, body) in [
            (START, r#"{"definitionKey": "P"}"#),
            (START, r#"{"definitionKey":"P","businessKey":"b"}"#),
            ("/process-instances?x=1", &*same),
            (&*complete, "{}"),
            (&*complete, ""),
        ] {
            let request = keyed(path, SECRET, body);
            raw(test.address, request.as_bytes())
                .await
                .problem(422, "idempotency-key-reused");
        }
        assert_eq!(test.count("process_instance").await, 1);
        assert_eq!(test.count("user_task").await, 1);
        // Without a key, and with another one, everything is new.
        test.post(START, &start).await.ok(201);
        test.with_key(START, "other", &start).await.ok(201);
        assert_eq!(test.count("process_instance").await, 3);
        assert_eq!(test.count("idempotency_key").await, 2);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_failed_request_does_not_use_up_its_key() {
    with_server(async |test| {
        let start = json!({"definitionKey": "P"});
        let request = async |status, code| {
            test.with_key(START, "k", &start)
                .await
                .problem(status, code);
        };
        request(404, "no-such-definition").await;
        test.deploy(CONDITION).await;
        let started = test.with_key(START, "k", &start).await.ok(201);

        let complete = format!(
            "/user-tasks/{}/complete",
            test.waiting(&text(&started["id"])).await
        );
        test.with_key(&complete, "c", &json!({}))
            .await
            .problem(422, "execution-failed");
        assert_eq!(test.count("idempotency_key").await, 1);
        // Even with another body.
        let body = json!({"variables": {"ok": {"value": true}}});
        let done = test.with_key(&complete, "c", &body).await;
        assert_eq!(done.ok(200)["state"], "completed");

        let broken = deployment("<no-bpmn/>");
        test.with_key(DEPLOY, "d", &broken)
            .await
            .problem(422, "invalid-model");
        let good = deployment(&document("Q", TASK));
        test.with_key(DEPLOY, "d", &good).await.ok(201);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_expired_key_can_be_used_again_and_is_deleted_in_the_end() {
    with_schema(async |config| {
        let engine = EngineConfig {
            // So it looks for expired keys every 1.2 s.
            poll_interval: Duration::from_millis(100),
            ..node(&config)
        };
        run(config, engine, Limits::default(), async |test| {
            test.deploy(TASK).await;
            let start = json!({"definitionKey": "P"});
            let first = test.with_key(START, "k", &start).await.ok(201);
            test.sql("UPDATE idempotency_key SET expires_at = now() - interval '1 ms'")
                .await;
            let body = json!({"definitionKey": "P", "businessKey": "b"});
            let second = test.with_key(START, "k", &body).await;
            assert_ne!(second.ok(201)["id"], first["id"]);
            let again = test.with_key(START, "k", &body).await;
            assert_eq!(again.body, second.body);

            // More than one batch.
            test.sql(
                "INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
                 SELECT 'anonymous', 'old-' || n, '', 200, '', now() - interval '1 h'
                 FROM generate_series(1, 2500) n",
            )
            .await;
            until("only the valid one is left", async || {
                test.count("idempotency_key").await == 1
            })
            .await;
            assert_eq!(test.with_key(START, "k", &body).await.body, second.body);
        })
        .await;
    })
    .await;
}

/// The connection to the database breaks during `COMMIT`. Whoever repeats the request with
/// its key needs not look before.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn after_an_unknown_result_the_same_request_is_safe() {
    with_schema(async |config| {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = listener.local_addr().expect("an address");
        let forwarding = tokio::spawn(forward(listener, "COMMIT", "CUMMIT"));
        let direct = node(&config);
        run(config.clone(), direct, Limits::default(), async |direct| {
            direct.deploy(TASK).await;
            let options = format!("host={}&port={}", address.ip(), address.port());
            let broken = EngineConfig {
                database_url: with_options(&config.database_url, &options),
                auto_migrate: false,
                ..node(&config)
            };
            run(config.clone(), broken, Limits::default(), async |broken| {
                let start = json!({"definitionKey": "P"});
                broken
                    .with_key(START, "k", &start)
                    .await
                    .problem(503, "unknown-result");
                let started = direct.with_key(START, "k", &start).await;
                started.ok(201);
                // Now it is there, so this one has nothing to store.
                let again = broken.with_key(START, "k", &start).await;
                assert_eq!((again.status, again.body), (201, started.body));
                assert_eq!(direct.count("process_instance").await, 1);
            })
            .await;
        })
        .await;
        forwarding.abort();
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_key_has_1_to_255_visible_characters_and_only_some_requests_can_have_one() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let start = json!({"definitionKey": "P"}).to_string();
        let long = "k".repeat(256);
        for key in [
            "",
            "a b",
            "a\tb",
            "ä",
            &long,
            "a\r\nIdempotency-Key: b",
            "a\r\nIdempotency-Key: a",
        ] {
            let answer = raw(test.address, keyed(START, key, &start).as_bytes()).await;
            answer.problem(400, "invalid-idempotency-key");
        }
        assert_eq!(test.count("process_instance").await, 0);
        for key in [&long[1..], "!", "~", r#""quoted""#] {
            let request = keyed(START, key, &start);
            let answer = raw(test.address, request.as_bytes()).await;
            answer.ok(201);
            let again = raw(test.address, request.as_bytes()).await;
            assert_eq!(again.body, answer.body);
        }
        assert_eq!(test.count("process_instance").await, 4);

        let document: Value = serde_json::from_str(&agata_server::api::openapi()).expect("JSON");
        let mut with_key = Vec::new();
        for (path, methods) in document["paths"].as_object().expect("paths") {
            for (method, described) in methods.as_object().expect("methods") {
                let parameters = described["parameters"].as_array();
                let is_described = parameters.is_some_and(|all| {
                    all.iter()
                        .any(|p| p["name"] == "Idempotency-Key" && p["in"] == "header")
                });
                let request = request(
                    &method.to_uppercase(),
                    &path.replace("{id}", NOBODY),
                    "Idempotency-Key: k\r\n",
                    "no JSON",
                );
                let answer = raw(test.address, request.as_bytes()).await;
                if is_described {
                    answer.problem(400, "malformed-request");
                    with_key.push(path.clone());
                } else {
                    answer.problem(400, "idempotency-key-not-supported");
                }
            }
        }
        with_key.sort();
        assert_eq!(
            with_key,
            [
                "/api/v1/deployments",
                "/api/v1/external-tasks/{id}/complete",
                "/api/v1/messages",
                "/api/v1/process-instances",
                "/api/v1/user-tasks/{id}/complete",
            ]
        );
        let lost = request("GET", "/api/v1/none", "Idempotency-Key: k\r\n", "");
        raw(test.address, lost.as_bytes())
            .await
            .problem(400, "idempotency-key-not-supported");
    })
    .await;
}

/// An answer that is too long to be read without room for it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_long_answer_is_repeated_byte_for_byte() {
    with_server(async |test| {
        let processes: String = (0..500)
            .map(|n| {
                format!(
                    r#"<bpmn:process id="{}{n}" isExecutable="true"><bpmn:startEvent id="S{n}"/></bpmn:process>"#,
                    "p".repeat(200)
                )
            })
            .collect();
        let xml = format!(
            r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">{processes}</bpmn:definitions>"#
        );
        let body = deployment(&xml);
        let first = test.with_key(DEPLOY, "k", &body).await;
        first.ok(201);
        assert!(first.body.len() > 100_000, "{}", first.body.len());
        let again = test.with_key(DEPLOY, "k", &body).await;
        assert!(again.status == 201 && again.body == first.body);
        assert_eq!(test.count("deployment").await, 1);
    })
    .await;
}

/// The answer waits for room in memory, and is not lost if there is none.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_long_answer_without_room_is_busy_and_then_the_same() {
    const LARGE: usize = 16 * 1024 * 1024;
    let limits = Limits {
        wait: Duration::from_secs(1),
        answers: (LARGE + LARGE / 2, LARGE + LARGE / 2),
        ..Limits::default()
    };
    with_schema(async |config| {
        run(config.clone(), node(&config), limits, async |test| {
            test.deploy(TASK).await;
            let start = json!({"definitionKey": "P"});
            test.with_key(START, "k", &start).await.ok(201);
            // More than the buffers of a connection take.
            test.sql(&format!(
                "UPDATE idempotency_key SET answer = repeat('x', {LARGE})"
            ))
            .await;
            let mut slow = TcpStream::connect(test.address)
                .await
                .expect("a connection");
            let request = keyed(START, "k", &start.to_string());
            slow.write_all(request.as_bytes()).await.expect("sent");
            let mut head = [0; 100];
            slow.read_exact(&mut head).await.expect("a start");

            test.with_key(START, "k", &start).await.problem(503, "busy");
            // A short one needs no room.
            test.with_key(START, "short", &start).await.ok(201);
            test.with_key(START, "short", &start).await.ok(201);

            let mut rest = Vec::new();
            slow.read_to_end(&mut rest).await.expect("the rest");
            let whole = String::from_utf8([&head[..], &rest].concat()).expect("UTF-8");
            let first = parse(&whole);
            let again = test.with_key(START, "k", &start).await;
            assert_eq!((first.status, first.body.len()), (201, LARGE));
            assert!(again.status == 201 && again.body == first.body);
            assert_eq!(test.count("process_instance").await, 2);
        })
        .await;
    })
    .await;
}

/// Whatever the loser has written is rolled back, and its worker still has the task.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_external_task_that_loses_the_race_stays_locked() {
    with_server(async |test| {
        test.deploy(EXTERNAL).await;
        let instance = test.start(json!({"old": {"value": 1}})).await;
        let fetch = json!({"workerId": "w", "maxTasks": 1, "topics": [{"topic": "t", "lockDuration": 60_000}]});
        let fetched = test.post("/external-tasks/fetch-and-lock", &fetch).await.ok(200);
        let task = text(&fetched["tasks"][0]["id"]);
        let complete = format!("/external-tasks/{task}/complete");
        let state = async || -> Vec<String> {
            sqlx::query_scalar(
                "SELECT t::text FROM external_task t UNION ALL SELECT v::text FROM variable v ORDER BY 1",
            )
            .fetch_all(&test.pool)
            .await
            .expect("rows")
        };
        let before = state().await;
        assert_eq!(before.len(), 2, "{before:?}");

        let mut other = test.pool.begin().await.expect("a transaction");
        write_key(&mut other, "k").await;
        let end = async {
            until("it waits for the key", async || test.keys_wait(1).await).await;
            other.commit().await.expect("stored");
        };
        let body = json!({"workerId": "w", "variables": {"new": {"value": 2}}});
        let (answer, ()) = tokio::join!(test.with_key(&complete, "k", &body), end);
        answer.problem(422, "idempotency-key-reused");
        assert_eq!(state().await, before);
        assert_eq!(test.waiting(&instance).await, task);

        let done = test.with_key(&complete, "k2", &body).await;
        assert_eq!(done.ok(200)["state"], "completed");
    })
    .await;
}

/// Somebody holds the key and does not end. The request gives up long before its other
/// limits, changes nothing and frees its connection.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_key_that_is_held_for_long_is_busy() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let instance = test.start(json!({})).await;
        let task = test.waiting(&instance).await;
        let complete = format!("/user-tasks/{task}/complete");
        let deploy = deployment(&document("P", TASK));
        let start = json!({"definitionKey": "P"});
        let mut other = test.pool.begin().await.expect("a transaction");
        write_key(&mut other, "k").await;
        let nothing = json!({});
        let begin = std::time::Instant::now();
        let (deployed, started, completed) = tokio::join!(
            test.with_key(DEPLOY, "k", &deploy),
            test.with_key(START, "k", &start),
            test.with_key(&complete, "k", &nothing),
        );
        let waited = begin.elapsed();
        for answer in [deployed, started, completed] {
            answer.problem(503, "busy");
        }
        assert!(waited > Duration::from_secs(4), "{waited:?}");
        assert!(waited < Duration::from_secs(20), "{waited:?}");
        assert!(test.keys_wait(0).await);
        other.rollback().await.expect("rolled back");
        assert_eq!(test.count("deployment").await, 1);
        assert_eq!(test.count("process_instance").await, 1);
        test.with_key(&complete, "k", &json!({})).await.ok(200);
    })
    .await;
}

/// The looks of one client for stored answers run one after another here, and others can
/// read meanwhile. A change that runs does not count.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_client_does_not_fill_the_queue_with_its_keys() {
    let limits = Limits {
        wait: Duration::from_secs(60),
        stored_answers: (4, 1),
        ..Limits::default()
    };
    with_schema(async |config| {
        let engine = EngineConfig {
            // Enough for two places for reading.
            max_connections: 20,
            ..node(&config)
        };
        run(config, engine, limits, async |test| {
            test.deploy(TASK).await;
            let start = json!({"definitionKey": "P"});

            // It waits for the key within its change.
            let mut holder = test.pool.begin().await.expect("a transaction");
            write_key(&mut holder, "held").await;
            let end = async {
                until("it waits for the key", async || test.keys_wait(1).await).await;
                test.with_key(START, "free", &start).await.ok(201);
                assert!(test.keys_wait(1).await, "the change still runs");
                holder.rollback().await.expect("rolled back");
            };
            let (answer, ()) = tokio::join!(test.with_key(START, "held", &start), end);
            answer.ok(201);

            let mut locked = test.pool.begin().await.expect("a transaction");
            sqlx::raw_sql("LOCK TABLE idempotency_key IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *locked)
                .await
                .expect("locked");
            let waiting = async || -> i64 {
                sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
                     WHERE NOT granted AND relation = 'idempotency_key'::regclass
                         AND a.query LIKE 'SELECT request_hash%'",
                )
                .fetch_one(&test.pool)
                .await
                .expect("a number")
            };
            let mut clients = Vec::new();
            for n in 0..6 {
                let mut client = TcpStream::connect(test.address)
                    .await
                    .expect("a connection");
                let request = keyed(START, &format!("k{n}"), &start.to_string());
                client.write_all(request.as_bytes()).await.expect("sent");
                clients.push(client);
            }
            until("a key is looked up", async || waiting().await >= 1).await;
            for _ in 0..2 {
                let socket = TcpSocket::new_v4().expect("a socket");
                let address = "127.0.0.2:0".parse().expect("an address");
                socket.bind(address).expect("an address");
                let mut other = socket.connect(test.address).await.expect("a connection");
                let list = request("GET", "/api/v1/process-definitions", "", "");
                other.write_all(list.as_bytes()).await.expect("sent");
                let mut answer = String::new();
                other.read_to_string(&mut answer).await.expect("an answer");
                parse(&answer).ok(200);
                assert_eq!(waiting().await, 1, "one look at a time");
            }
            // Those that are gone leave nothing behind.
            clients.truncate(3);
            locked.rollback().await.expect("free");
            for mut client in clients {
                let mut answer = String::new();
                client.read_to_string(&mut answer).await.expect("an answer");
                parse(&answer).ok(201);
            }
        })
        .await;
    })
    .await;
}

/// The oldest keys take so long to delete that a batch of 10 of them reaches the time
/// limit. Deleting goes on with fewer at a time, and later with more again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn expired_keys_that_are_slow_to_delete_do_not_stop_the_others() {
    with_schema(async |config| {
        let engine = EngineConfig {
            poll_interval: Duration::from_millis(100),
            ..node(&config)
        };
        run(config, engine, Limits::default(), async |test| {
            test.sql(
                "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS
                     $$ BEGIN PERFORM pg_sleep(0.3); RETURN OLD; END $$;
                 CREATE TRIGGER slow BEFORE DELETE ON idempotency_key
                     FOR EACH ROW WHEN (OLD.key LIKE 'slow-%') EXECUTE FUNCTION slow();
                 INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
                 SELECT 'anonymous', 'slow-' || n, '', 200, '', now() - interval '2 h'
                 FROM generate_series(1, 40) n;
                 INSERT INTO idempotency_key (principal, key, request_hash, status, answer, expires_at)
                 SELECT 'anonymous', 'old-' || n, '', 200, '', now() - interval '1 h'
                 FROM generate_series(1, 2500) n",
            )
            .await;
            let begin = std::time::Instant::now();
            until("some are deleted", async || {
                test.count("idempotency_key").await < 2540
            })
            .await;
            let waited = begin.elapsed();
            assert!(waited < Duration::from_secs(12), "{waited:?}");
            until("all are deleted", async || {
                test.count("idempotency_key").await == 0
            })
            .await;
        })
        .await;
    })
    .await;
}
