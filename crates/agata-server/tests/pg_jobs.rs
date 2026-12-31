//! Jobs behind async boundaries: retries, several nodes, nodes that die, outages and
//! shutting down (ENG-10, JOB-1 to JOB-5, ADR-0066).

mod common;

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agata_engine::runtime::JobOptions;
use agata_engine::{Engine, EngineConfig};
use agata_server::http::limits::Limits;
use agata_store_pg::StoreConfig;
use common::database::{forward, plain_connection, with_schema};
use common::*;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;

/// The schema in which a child process runs jobs.
const CHILD_SCHEMA: &str = "AGATA_TEST_NODE_SCHEMA";

/// Async before and after `A`, and a user task.
const TASK: &str = r#"<bpmn:startEvent id="S" camunda:asyncBefore="true"/>
    <bpmn:manualTask id="A" camunda:asyncBefore="true" camunda:asyncAfter="true"/>
    <bpmn:userTask id="U"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
    <bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="U"/>"#;

/// It goes on only if `x` is more than 1, and names `secret` in a condition. `cycle` is
/// for its attempts.
fn choice(cycle: &str) -> String {
    let cycle = match cycle {
        "" => String::new(),
        cycle => format!(
            "<bpmn:extensionElements><camunda:failedJobRetryTimeCycle>{cycle}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>"
        ),
    };
    format!(
        r#"<bpmn:startEvent id="S"/>
        <bpmn:exclusiveGateway id="G" camunda:asyncBefore="true">{cycle}</bpmn:exclusiveGateway>
        <bpmn:userTask id="U"/>
        <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="G"/>
        <bpmn:sequenceFlow id="f2" sourceRef="G" targetRef="U"><bpmn:conditionExpression>${{x > 1 and secret != "a"}}</bpmn:conditionExpression></bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="U"><bpmn:conditionExpression>${{x > 5}}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    )
}

fn number(x: i32) -> Value {
    json!({"x": {"value": x}, "secret": {"value": SECRET}})
}

/// The settings of a node that never looks for jobs by itself.
fn settings(config: &StoreConfig, max_running: Option<u32>) -> EngineConfig {
    EngineConfig {
        database_url: config.database_url.clone(),
        schema: config.schema.clone(),
        max_connections: 8,
        poll_interval: Duration::from_secs(3600),
        commands: agata_engine::runtime::CommandOptions {
            database_slots: Some(4),
            ..Default::default()
        },
        jobs: JobOptions {
            max_running,
            ..JobOptions::default()
        },
        ..EngineConfig::default()
    }
}

/// `api` is a node that runs no jobs itself.
async fn with_api(test: impl AsyncFnOnce(&StoreConfig, Test)) {
    with_schema(async |config| {
        let api = settings(&config, Some(0));
        run(config.clone(), api, Limits::default(), async |api| {
            test(&config, api).await;
        })
        .await;
    })
    .await;
}

async fn worker(config: &StoreConfig) -> Engine {
    Engine::start(settings(config, None)).await.expect("a node")
}

async fn stop(node: Engine) {
    tokio::time::timeout(PATIENT, node.shutdown())
        .await
        .expect("the node stops");
    node.pool().close().await;
}

impl Test {
    async fn number(&self, statement: &str) -> i64 {
        sqlx::query_scalar(AssertSqlSafe(statement.to_owned()))
            .fetch_one(&self.pool)
            .await
            .expect("a number")
    }

    async fn jobs(&self, condition: &str) -> i64 {
        self.number(&format!("SELECT count(*) FROM job WHERE {condition}"))
            .await
    }

    async fn until_jobs(&self, count: i64, condition: &str) {
        until(condition, async || self.jobs(condition).await == count).await;
    }

    /// The only element of an instance that waits.
    async fn waiting(&self, instance: &str) -> Value {
        let instance = self.instance(instance).await;
        let waiting = instance["waiting"].as_array().expect("a list");
        assert_eq!(waiting.len(), 1, "{instance}");
        waiting[0].clone()
    }

    async fn until_at(&self, instance: &str, element: &str) {
        until("the instance goes on", async || {
            let waiting = self.waiting(instance).await;
            waiting["elementId"] == element && waiting["waitsFor"] == "user"
        })
        .await;
    }

    async fn set_retries(&self, job: &str, body: &str) -> Answer {
        let path = format!("/api/v1/jobs/{job}/retries");
        raw(self.address, request("PUT", &path, "", body).as_bytes()).await
    }

    /// A transaction that has locked a table of the test.
    async fn hold(&self, table: &str) -> PgConnection {
        let schema: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&self.pool)
            .await
            .expect("the schema");
        let mut holder = plain_connection().await;
        let lock = format!("BEGIN; LOCK TABLE {schema}.{table} IN ACCESS EXCLUSIVE MODE");
        sqlx::raw_sql(AssertSqlSafe(lock))
            .execute(&mut holder)
            .await
            .expect("locked");
        holder
    }

    /// Sessions that wait for this table, which [`hold`](Self::hold) has locked.
    async fn blocked(&self, table: &str) -> i64 {
        self.number(&format!(
            "SELECT count(*) FROM pg_locks
             WHERE NOT granted AND locktype = 'relation' AND relation = '{table}'::regclass"
        ))
        .await
    }

    /// Whatever does `event` on a job then waits while a test holds the table `gate`.
    async fn gate(&self, event: &str) {
        self.sql(&format!(
            "CREATE TABLE gate ();
             CREATE FUNCTION wait_at_gate() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 LOCK TABLE gate IN ACCESS SHARE MODE;
                 RETURN coalesce(NEW, OLD);
             END $$;
             CREATE TRIGGER wait_at_gate BEFORE {event} EXECUTE FUNCTION wait_at_gate()"
        ))
        .await;
    }

    /// Keeps every new lease of a job in the table `leased`, in their order.
    async fn note_leases(&self) {
        self.sql(
            "CREATE TABLE leased (n serial, definition uuid, instance uuid);
             CREATE FUNCTION note_lease() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO leased (definition, instance)
                 VALUES (NEW.definition_id, NEW.process_instance_id);
                 RETURN NEW;
             END $$;
             CREATE TRIGGER note_lease BEFORE UPDATE ON job FOR EACH ROW
                 WHEN (NEW.lock_owner IS NOT NULL) EXECUTE FUNCTION note_lease()",
        )
        .await;
    }

    /// Keeps every change of the retries of a job in the table `tried`.
    async fn note_attempts(&self) {
        self.sql(
            "CREATE TABLE tried (job uuid, retries int);
             CREATE FUNCTION note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO tried VALUES (NEW.id, NEW.retries); RETURN NEW;
             END $$;
             CREATE TRIGGER note BEFORE UPDATE ON job FOR EACH ROW
                 WHEN (NEW.retries <> OLD.retries) EXECUTE FUNCTION note()",
        )
        .await;
    }
}

async fn free(holder: PgConnection) {
    holder.close().await.expect("free");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_goes_on_behind_each_async_boundary_by_itself() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let id = test.start(json!({})).await;
        test.until_at(&id, "U").await;
        assert_eq!(test.jobs("true").await, 0);
        let ended = "SELECT count(*) FROM hist_element_instance WHERE element_id IN ('S', 'A')
                     AND state = 'completed'";
        assert_eq!(test.number(ended).await, 2);
    })
    .await;
}

/// JOB-5, ADR-0066: a job stores its cycle when it is created. A node with another
/// setting does not change it, and uses its own only for the jobs that it creates.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_keeps_its_cycle_after_a_restart_with_another_default() {
    with_schema(async |config| {
        let node = |cycle: &str, max_running| {
            let server = agata_server::config::Config {
                default_retry_cycle: cycle.parse().expect("a cycle"),
                ..Default::default()
            };
            let mut node = settings(&config, max_running);
            node.commands.limits = server.engine().commands.limits;
            node
        };
        let old = node("R5/PT1H", Some(0));
        let mut first = None;
        run(config.clone(), old, Limits::default(), async |api| {
            api.deploy(&choice("")).await;
            // No flow is chosen, so the job fails.
            let id = api.start(number(0)).await;
            assert_eq!(api.waiting(&id).await["job"]["retries"], 5);
            first = Some(id);
        })
        .await;
        let first = first.expect("an instance");

        let new = node("R2/PT2H", None);
        run(config.clone(), new, Limits::default(), async |api| {
            let failed = "retries = 4 AND retry_policy = 'R5/PT1H' \
                          AND due_at > now() + interval '59 minutes' \
                          AND due_at < now() + interval '61 minutes'";
            api.until_jobs(1, failed).await;
            assert_eq!(api.waiting(&first).await["job"]["retries"], 4);
            api.start(number(0)).await;
            let failed = "retries = 1 AND retry_policy = 'R2/PT2H' \
                          AND due_at > now() + interval '119 minutes'";
            api.until_jobs(1, failed).await;
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn cancel_deletes_the_jobs_also_while_one_runs() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        let id = api.start(json!({})).await;
        let waiting = api.waiting(&id).await;
        assert_eq!(waiting["elementId"], "S");
        assert_eq!(waiting["waitsFor"], "job");
        assert_eq!(waiting["job"]["retries"], 3);
        assert!(waiting["job"]["nextAttemptAt"].is_string() && waiting["job"]["error"].is_null());
        let path = format!("/process-instances/{id}/cancel");
        api.post(&path, &json!({})).await.ok(200);
        assert_eq!(api.jobs("true").await, 0);

        // The job is leased, and waits for the instance that somebody else has.
        let id = api.start(json!({})).await;
        let holder = api.hold("process_instance").await;
        let node = worker(config).await;
        until("the command waits", async || {
            api.blocked("process_instance").await > 0
        })
        .await;
        let address = api.address;
        let cancel = tokio::spawn(async move {
            let path = format!("/api/v1/process-instances/{id}/cancel");
            raw(address, request("POST", &path, "", "").as_bytes()).await
        });
        until("both wait", async || {
            api.blocked("process_instance").await > 1
        })
        .await;
        free(holder).await;
        cancel.await.expect("an answer").ok(200);
        api.until_jobs(0, "true").await;
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_fails_pauses_as_its_cycle_says_and_stops_until_somebody_sets_its_retries() {
    with_server(async |test| {
        test.deploy(&choice("R3/PT5M")).await;
        let id = test.start(number(1)).await;
        for left in [2, 1] {
            test.until_jobs(1, &format!("retries = {left} AND lock_owner IS NULL"))
                .await;
            let next =
                "due_at BETWEEN now() + interval '4 minutes' AND now() + interval '5 minutes'";
            assert_eq!(test.jobs(next).await, 1);
            let job = &test.waiting(&id).await["job"];
            assert_eq!(job["retries"], left);
            assert!(job["nextAttemptAt"].is_string());
            assert_eq!(job["error"]["code"], "execution-failed");
            test.sql("UPDATE job SET due_at = now()").await;
        }
        test.until_jobs(1, "retries = 0 AND lock_owner IS NULL")
            .await;
        let waiting = test.waiting(&id).await;
        let job = &waiting["job"];
        assert!(job["nextAttemptAt"].is_null(), "{waiting}");
        let message = job["error"]["message"].as_str().expect("a text");
        assert!(
            message.contains('G') && !message.contains(SECRET),
            "{message}"
        );

        // Also when it is due, nobody runs it, while others go on.
        test.sql("UPDATE job SET due_at = now()").await;
        let other = test.start(number(2)).await;
        test.until_at(&other, "U").await;
        assert_eq!(test.jobs("retries = 0 AND lock_owner IS NULL").await, 1);

        test.sql("UPDATE variable SET value = '2' WHERE name = 'x'")
            .await;
        let job = text(&waiting["id"]);
        let set = test.set_retries(&job, r#"{"retries": 2}"#).await.ok(200);
        assert_eq!(
            set,
            json!({"id": job, "processInstanceId": id, "retries": 2})
        );
        test.until_at(&id, "U").await;
        test.set_retries(&job, r#"{"retries": 2}"#)
            .await
            .problem(404, "no-such-job");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_cycle_can_be_a_list_or_an_expression_and_mistakes_are_errors() {
    with_api(async |_, api| {
        for (cycle, value, retries, kept) in [
            ("PT1M,PT2M", Value::Null, 3, "PT1M,PT2M"),
            ("${c}", json!("R7/PT1H"), 7, "R7/PT1H"),
            ("${c}", json!("R99999/PT1M"), 10_000, "R99999/PT1M"),
            ("${c}", json!("R0/PT0S"), 1, "R0/PT0S"),
            ("${c}", Value::Null, 3, "PT10S,PT1M"),
            ("", Value::Null, 3, "PT10S,PT1M"),
        ] {
            api.deploy(&choice(cycle)).await;
            api.start(json!({"c": {"value": value}})).await;
            let found = format!("retries = {retries} AND retry_policy = '{kept}'");
            assert_eq!(api.jobs(&found).await, 1, "{cycle}");
            api.sql("DELETE FROM job").await;
        }
        api.deploy(&choice("${c}")).await;
        for wrong in [json!(SECRET), json!("P366D"), json!(","), json!(5)] {
            let body = json!({"definitionKey": "P", "variables": {"c": {"value": wrong}}});
            let answer = api.post("/process-instances", &body).await;
            assert_eq!(answer.problem(422, "execution-failed")["elementId"], "G");
        }
        let wrong = deployment(&document("P", &choice("R3/tomorrow")));
        assert_eq!(api.post("/deployments", &wrong).await.status, 422);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn setting_retries_refuses_wrong_requests() {
    with_api(async |_, api| {
        api.deploy(TASK).await;
        let id = api.start(json!({})).await;
        let job = text(&api.waiting(&id).await["id"]);
        for body in [
            "",
            "{}",
            r#"{"retries": -1}"#,
            r#"{"retries": 10001}"#,
            r#"{"retries": 1.5}"#,
            r#"{"retries": 1, "x": 1}"#,
        ] {
            let answer = api.set_retries(&job, body).await;
            assert_eq!(answer.status, 400, "{body}: {answer:?}");
        }
        api.set_retries("x", r#"{"retries": 1}"#)
            .await
            .problem(400, "malformed-request");
        api.set_retries(NOBODY, r#"{"retries": 1}"#)
            .await
            .problem(404, "no-such-job");
        api.set_retries(&job, r#"{"retries": 0}"#).await.ok(200);
        assert!(api.waiting(&id).await["job"]["nextAttemptAt"].is_null());
    })
    .await;
}

/// Starts this many instances, several at once.
async fn start_many(test: &Test, count: usize) {
    let mut starting = JoinSet::new();
    for _ in 0..count {
        if starting.len() == 8 {
            starting.join_next().await;
        }
        let address = test.address;
        starting.spawn(async move {
            let body = r#"{"definitionKey": "P"}"#;
            let request = request("POST", "/api/v1/process-instances", "", body);
            raw(address, request.as_bytes()).await.ok(201);
        });
    }
    starting.join_all().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_nodes_do_a_thousand_jobs_once() {
    const ONE: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="U" camunda:asyncBefore="true"/>
        <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="U"/>"#;
    with_api(async |config, api| {
        api.deploy(ONE).await;
        api.note_attempts().await;
        start_many(&api, 1_000).await;
        assert_eq!(api.jobs("true").await, 1_000);
        let (one, two) = tokio::join!(worker(config), worker(config));
        let mut left = 1_000;
        while left > 0 {
            until("another job is done", async || {
                api.jobs("true").await < left
            })
            .await;
            left = api.jobs("true").await;
        }
        let once = "SELECT count(DISTINCT process_instance_id) FROM user_task";
        assert_eq!(api.number(once).await, 1_000);
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 1_000);
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        stop(one).await;
        stop(two).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_thousand_jobs_of_one_instance_do_not_stop_others() {
    let mut body = String::from(
        r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="G"/>
        <bpmn:sequenceFlow id="f" sourceRef="S" targetRef="G"/>"#,
    );
    for n in 0..1_000 {
        body += &format!(
            r#"<bpmn:userTask id="U{n}" camunda:asyncBefore="true"/><bpmn:sequenceFlow id="f{n}" sourceRef="G" targetRef="U{n}"/>"#
        );
    }
    with_api(async |config, api| {
        api.deploy(&body).await;
        api.start(json!({})).await;
        assert_eq!(api.jobs("true").await, 1_000);
        api.deploy(TASK).await;
        api.note_attempts().await;
        let (one, two) = tokio::join!(worker(config), worker(config));
        until("the big instance goes on", async || {
            api.jobs("true").await < 1_000
        })
        .await;
        let small = api.start(json!({})).await;
        api.until_at(&small, "U").await;
        let left = api.jobs("true").await;
        assert!(left > 0, "the other instance had to wait for all jobs");
        // As long as there are fewer and fewer, they go on.
        let mut left = left;
        while left > 0 {
            until("another job is done", async || {
                api.jobs("true").await < left
            })
            .await;
            left = api.jobs("true").await;
        }
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 1_001);
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        stop(one).await;
        stop(two).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_that_hears_nothing_finds_jobs_by_looking() {
    with_schema(async |config| {
        let mut other = settings(&config, None);
        // Its messages have another name.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        tokio::spawn(forward(listener, "LISTEN \"agata\"", "LISTEN \"other\""));
        let target = config.database_url.split('@').nth(1).expect("a host");
        let host = target.split('/').next().expect("a host");
        other.database_url = config
            .database_url
            .replace(host, &format!("127.0.0.1:{port}"));
        other.poll_interval = Duration::from_millis(100);
        let node = Engine::start(other).await.expect("a node");
        let api = settings(&config, Some(0));
        run(config.clone(), api, Limits::default(), async |api| {
            api.deploy(TASK).await;
            let begin = Instant::now();
            let id = api.start(json!({})).await;
            api.until_at(&id, "U").await;
            // After a minute, a node that hears nothing asks whether its connection still
            // works, and looks for jobs then, too.
            assert!(begin.elapsed() < Duration::from_secs(50));
        })
        .await;
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn other_nodes_hear_of_jobs_at_once() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        let node = worker(config).await;
        until("the node listens", async || node.services().is_listening()).await;
        // It never looks by itself, except once when it begins to listen and after a
        // minute without a message.
        let begin = Instant::now();
        for _ in 0..3 {
            let id = api.start(json!({})).await;
            api.until_at(&id, "U").await;
        }
        assert!(
            begin.elapsed() < Duration::from_secs(30),
            "without a message"
        );
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn unknown_kinds_and_higher_formats_are_left_alone() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        for change in ["kind = 'newer'", "compiled_format = 99"] {
            api.start(json!({})).await;
            api.sql(&format!(
                "UPDATE job SET {change} WHERE kind = 'async' AND compiled_format < 99"
            ))
            .await;
        }
        let node = worker(config).await;
        let id = api.start(json!({})).await;
        api.until_at(&id, "U").await;
        assert_eq!(api.jobs("lock_owner IS NULL AND retries = 3").await, 2);
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn shutting_down_finishes_running_jobs_and_gives_back_the_others() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        api.note_attempts().await;
        let ids = [api.start(number(1)).await, api.start(number(1)).await];
        // One loads its instance, and has the only computing slot. So the other one waits
        // for as long as that takes.
        let variables = api.hold("variable").await;
        let mut settings = settings(config, None);
        settings.computing_slots = Some(1);
        let node = Engine::start(settings).await.expect("a node");
        until("one loads", async || api.blocked("variable").await == 1).await;
        api.until_jobs(2, "lock_owner IS NOT NULL").await;

        let stopping = tokio::spawn(stop(node));
        api.until_jobs(1, "lock_owner IS NOT NULL").await;
        assert_eq!(api.blocked("variable").await, 1, "one still runs");
        assert!(!stopping.is_finished());
        // The other one is as before, and due at once.
        let as_before = "lock_owner IS NULL AND put_backs = 0 AND due_at <= now()";
        assert_eq!(api.jobs(as_before).await, 1);
        free(variables).await;
        stopping.await.expect("stopped");
        assert_eq!(api.jobs("lock_owner IS NOT NULL").await, 0);
        let mut elements = Vec::new();
        for id in &ids {
            elements.push(text(&api.waiting(id).await["elementId"]));
        }
        elements.sort();
        assert_eq!(elements, ["A", "S"]);
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        assert_eq!(api.jobs("lost_leases > 0").await, 0);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_outage_of_the_database_takes_no_attempts() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        api.note_attempts().await;
        start_many(&api, 200).await;
        // All sessions of this node go through one address that can go away.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let cuts = Arc::new(AtomicUsize::new(0));
        let proxy = tokio::spawn(outages(listener, cuts.clone()));
        let target = config.database_url.split('@').nth(1).expect("a host");
        let host = target.split('/').next().expect("a host");
        let mut settings = settings(config, None);
        settings.database_url = config
            .database_url
            .replace(host, &format!("127.0.0.1:{port}"));
        settings.poll_interval = Duration::from_millis(200);
        let node = Engine::start(settings).await.expect("a node");
        api.until_jobs(0, "true").await;
        assert_eq!(cuts.load(Ordering::Relaxed), 3, "all while jobs were left");
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 200);
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        proxy.abort();
        node.pool().close().await;
    })
    .await;
}

/// Passes connections on, and cuts all of them three times after some traffic. Counts
/// the times that it has cut connections that were open.
async fn outages(listener: TcpListener, cuts: Arc<AtomicUsize>) {
    let host = database_host();
    let traffic = Arc::new(AtomicUsize::new(0));
    for outage in 1..=4 {
        let mut connections = JoinSet::new();
        loop {
            let Ok(accepted) =
                tokio::time::timeout(Duration::from_millis(5), listener.accept()).await
            else {
                if outage < 4 && traffic.load(Ordering::Relaxed) > outage * 400 {
                    break;
                }
                continue;
            };
            let (mut client, _) = accepted.expect("a connection");
            let (host, traffic) = (host.clone(), traffic.clone());
            connections.spawn(async move {
                let Ok(mut server) = TcpStream::connect(host).await else {
                    return;
                };
                let (mut up, mut down) = (vec![0; 16 * 1024], vec![0; 16 * 1024]);
                loop {
                    tokio::select! {
                        Ok(length @ 1..) = client.read(&mut up) => {
                            traffic.fetch_add(1, Ordering::Relaxed);
                            if server.write_all(&up[..length]).await.is_err() { return; }
                        }
                        Ok(length @ 1..) = server.read(&mut down) => {
                            if client.write_all(&down[..length]).await.is_err() { return; }
                        }
                        else => return,
                    }
                }
            });
        }
        while connections.try_join_next().is_some() {}
        if !connections.is_empty() {
            cuts.fetch_add(1, Ordering::Relaxed);
        }
        connections.shutdown().await;
    }
}

/// Passes connections on. The first one that leases jobs is cut when the server has
/// committed that, before the node hears of it.
async fn lose_an_answer(listener: TcpListener, lost: Arc<AtomicUsize>) {
    let host = database_host();
    while let Ok((mut client, _)) = listener.accept().await {
        let (host, lost) = (host.clone(), lost.clone());
        tokio::spawn(async move {
            let mut server = TcpStream::connect(host).await.expect("the database");
            let (mut up, mut down) = (vec![0; 16 * 1024], vec![0; 16 * 1024]);
            let has = |bytes: &[u8], text: &str| {
                let mut places = bytes.windows(text.len());
                places.any(|place| place == text.as_bytes())
            };
            let mut has_leased = false;
            loop {
                tokio::select! {
                    Ok(length @ 1..) = client.read(&mut up) => {
                        let bytes = &up[..length];
                        has_leased |= has(bytes, "acquired AS (");
                        if server.write_all(bytes).await.is_err() { return; }
                        if has_leased && has(bytes, "COMMIT")
                            && lost.fetch_add(1, Ordering::Relaxed) == 0
                        {
                            let answer = server.read(&mut down).await.expect("an answer");
                            assert!(has(&down[..answer], "COMMIT"));
                            return;
                        }
                    }
                    Ok(length @ 1..) = server.read(&mut down) => {
                        if client.write_all(&down[..length]).await.is_err() { return; }
                    }
                    else => return,
                }
            }
        });
    }
}

/// The host and port of the test database.
fn database_host() -> String {
    let url = common::database::database_url();
    let rest = url.split('@').nth(1).expect("a host");
    rest.split('/').next().expect("a host").to_owned()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jobs_whose_lease_the_node_has_not_heard_of_run_soon() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        // Whoever has lost a lease leaves a trace, also if the job is done.
        api.sql(
            "CREATE TABLE lost (job uuid);
             CREATE FUNCTION note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO lost VALUES (NEW.id); RETURN NEW;
             END $$;
             CREATE TRIGGER note BEFORE UPDATE ON job FOR EACH ROW
                 WHEN (NEW.lost_leases > OLD.lost_leases) EXECUTE FUNCTION note()",
        )
        .await;
        start_many(&api, 3).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let lost = Arc::new(AtomicUsize::new(0));
        let proxy = tokio::spawn(lose_an_answer(listener, lost.clone()));
        let mut settings = settings(config, None);
        settings.database_url = config
            .database_url
            .replace(&database_host(), &format!("127.0.0.1:{port}"));
        settings.poll_interval = Duration::from_millis(200);
        let begin = Instant::now();
        let node = Engine::start(settings).await.expect("a node");
        until("the answer is lost", async || {
            lost.load(Ordering::Relaxed) > 0
        })
        .await;
        api.until_jobs(0, "true").await;
        // A lease has 60 s.
        assert!(begin.elapsed() < Duration::from_secs(30));
        assert_eq!(api.number("SELECT count(*) FROM lost").await, 0);
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 3);
        proxy.abort();
        node.pool().close().await;
    })
    .await;
}

/// The other session stands for a node that works on the instance for a long time.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_whose_instance_is_busy_for_long_says_so_and_goes_on_afterwards() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        api.note_attempts().await;
        let id = api.start(json!({})).await;
        let mut holder = plain_connection().await;
        let lock = format!(
            "BEGIN; SELECT FROM {}.process_instance WHERE id = '{id}' FOR UPDATE",
            config.schema
        );
        sqlx::raw_sql(AssertSqlSafe(lock))
            .execute(&mut holder)
            .await
            .expect("locked");
        let node = worker(config).await;
        api.until_jobs(1, "put_backs = 4 AND lock_owner IS NULL")
            .await;
        assert!(api.waiting(&id).await["job"]["error"].is_null());
        api.until_jobs(1, "put_backs = 6 AND lock_owner IS NULL")
            .await;
        // 50 to 250 ms four times over.
        let pause = "due_at - now() BETWEEN interval '10 ms' AND interval '1 s'";
        assert_eq!(api.jobs(pause).await, 1);
        let job = &api.waiting(&id).await["job"];
        assert_eq!(job["error"]["code"], "busy");
        assert_eq!(job["retries"], 3);
        assert!(job["nextAttemptAt"].is_string());
        free(holder).await;
        api.until_at(&id, "U").await;
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        stop(node).await;
    })
    .await;
}

/// Variables of an instance that takes much of the memory of an [`impatient`] node.
fn large() -> Value {
    json!({"x": {"value": 1}, "text": {"value": "a".repeat(200_000)}})
}

/// The settings of a node whose commands give up after two seconds, and which has little
/// memory.
fn impatient(config: &StoreConfig) -> EngineConfig {
    let mut settings = settings(config, None);
    settings.commands.max_wait = Duration::from_secs(2);
    settings.commands.memory = 4 * 1024 * 1024;
    settings
}

/// A locked table looks like an instance that loads slowly. Only a large one can be the
/// reason.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_a_large_instance_that_takes_too_long_to_load_takes_an_attempt() {
    for (variables, retries, error) in [
        (number(1), 3, Value::Null),
        (large(), 2, json!("instance-too-slow")),
    ] {
        with_api(async |config, api| {
            api.deploy(TASK).await;
            let id = api.start(variables).await;
            let variables = api.hold("variable").await;
            let node = Engine::start(impatient(config)).await.expect("a node");
            // The command has given up, but its session goes on and keeps the job locked.
            until("the end of the lease waits for the session", async || {
                api.number(
                    "SELECT count(*) FROM pg_stat_activity a, pg_locks l
                     WHERE l.pid = ANY(pg_blocking_pids(a.pid)) AND NOT l.granted
                         AND l.locktype = 'relation' AND l.relation = 'variable'::regclass",
                )
                .await
                    > 0
            })
            .await;
            // It stays as it is then.
            api.sql(
                "CREATE FUNCTION wait() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                     NEW.suspended = true; RETURN NEW;
                 END $$;
                 CREATE TRIGGER wait BEFORE UPDATE ON job FOR EACH ROW
                     WHEN (NEW.lock_owner IS NULL) EXECUTE FUNCTION wait()",
            )
            .await;
            free(variables).await;
            api.until_jobs(1, "lock_owner IS NULL").await;
            let job = &api.waiting(&id).await["job"];
            assert_eq!(job["retries"], retries);
            assert_eq!(job["error"]["code"], error);
            let put_backs = format!("put_backs = {}", retries - 2);
            assert_eq!(api.jobs(&put_backs).await, 1);
            api.sql("DROP TRIGGER wait ON job; UPDATE job SET suspended = false")
                .await;
            api.set_retries(&text(&api.waiting(&id).await["id"]), r#"{"retries": 1}"#)
                .await
                .ok(200);
            api.until_at(&id, "U").await;
            stop(node).await;
        })
        .await;
    }
}

/// Passes connections on while `works`, and otherwise keeps them open in silence.
async fn go_silent(listener: TcpListener, works: watch::Receiver<bool>) {
    async fn copy(
        mut from: impl AsyncReadExt + Unpin,
        mut to: impl AsyncWriteExt + Unpin,
        mut works: watch::Receiver<bool>,
    ) {
        let mut bytes = vec![0; 16 * 1024];
        while let Ok(length @ 1..) = from.read(&mut bytes).await {
            if works.wait_for(|works| *works).await.is_err()
                || to.write_all(&bytes[..length]).await.is_err()
            {
                return;
            }
        }
    }
    let host = database_host();
    while let Ok((client, _)) = listener.accept().await {
        let server = TcpStream::connect(&host).await.expect("the database");
        let (from_client, to_client) = client.into_split();
        let (from_server, to_server) = server.into_split();
        tokio::spawn(copy(from_client, to_server, works.clone()));
        tokio::spawn(copy(from_server, to_client, works.clone()));
    }
}

/// If the database does not answer the end of the lease either, the instance is not the
/// reason.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_database_that_answers_nothing_takes_no_attempt() {
    let log = Log::default();
    let _guard = log.keep(tracing::Level::DEBUG);
    with_api(async |config, api| {
        api.deploy(TASK).await;
        api.note_attempts().await;
        let id = api.start(large()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let (works, is_working) = watch::channel(true);
        let proxy = tokio::spawn(go_silent(listener, is_working));
        let mut settings = impatient(config);
        settings.database_url = config
            .database_url
            .replace(&database_host(), &format!("127.0.0.1:{port}"));
        let variables = api.hold("variable").await;
        let node = Engine::start(settings).await.expect("a node");
        until("it loads", async || api.blocked("variable").await == 1).await;
        works.send_replace(false);
        until("the end of the lease fails, too", async || {
            log.text().contains("a job was not given back")
        })
        .await;
        free(variables).await;
        works.send_replace(true);
        api.until_at(&id, "U").await;
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        proxy.abort();
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jobs_that_wait_for_each_other_leave_database_slots_to_commands() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        for _ in 0..4 {
            api.start(number(1)).await;
        }
        // One loads its instance, and has the computing slot of jobs. The others wait for
        // it, as many as there are database slots.
        let variables = api.hold("variable").await;
        let mut node = settings(config, Some(4));
        node.computing_slots = Some(2);
        run(config.clone(), node, Limits::default(), async |node| {
            until("one loads", async || api.blocked("variable").await == 1).await;
            api.until_jobs(4, "lock_owner IS NOT NULL").await;
            node.start(json!({})).await;
            assert_eq!(api.blocked("variable").await, 1, "it still loads");
            free(variables).await;
            api.until_jobs(0, "true").await;
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_counts_the_jobs_that_it_runs_as_turns_of_their_definitions() {
    with_api(async |config, api| {
        const OTHER: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="V" camunda:asyncBefore="true"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="V"/>"#;
        api.deploy(TASK).await;
        let running = api.start(json!({})).await;
        // All others wait until the first one runs, and it stays at its end.
        api.sql(
            "CREATE TABLE waits (); INSERT INTO waits DEFAULT VALUES;
             CREATE FUNCTION wait_for_all() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 NEW.suspended = EXISTS (SELECT FROM waits); RETURN NEW;
             END $$;
             CREATE TRIGGER wait_for_all BEFORE INSERT ON job FOR EACH ROW
                 EXECUTE FUNCTION wait_for_all()",
        )
        .await;
        api.note_leases().await;
        api.gate(&format!(
            "DELETE ON job FOR EACH ROW WHEN (OLD.process_instance_id = '{running}')"
        ))
        .await;
        let gate = api.hold("gate").await;
        let mut settings = settings(config, Some(2));
        settings.poll_interval = Duration::from_millis(50);
        let node = Engine::start(settings).await.expect("a node");
        until("it runs", async || api.blocked("gate").await == 1).await;
        for _ in 0..10 {
            api.start(json!({})).await;
        }
        // A second version of the process is another definition.
        api.deploy(OTHER).await;
        api.start(json!({})).await;
        api.sql("DELETE FROM waits; UPDATE job SET suspended = false WHERE suspended")
            .await;
        until("all others are done", async || {
            api.number("SELECT count(DISTINCT process_instance_id) FROM user_task").await == 11
        })
        .await;
        let second = "SELECT count(*) FROM (SELECT * FROM leased ORDER BY n OFFSET 1 LIMIT 1) l
                      WHERE definition <> (SELECT definition FROM leased WHERE n = 1)";
        assert_eq!(api.number(second).await, 1, "the older ones came first");
        free(gate).await;
        stop(node).await;
    })
    .await;
}

/// Each of three definitions has a backlog, and the fourth has only one job, the last.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_definition_waits_for_one_turn_of_each_other_one() {
    for max_running in [1, 2] {
        with_api(async |config, api| {
            for (definition, jobs) in [6, 6, 6, 1].into_iter().enumerate() {
                api.deploy(&format!(
                    r#"<bpmn:startEvent id="S"/><bpmn:userTask id="U{definition}" camunda:asyncBefore="true"/>
                    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="U{definition}"/>"#
                ))
                .await;
                for _ in 0..jobs {
                    api.start(json!({})).await;
                }
            }
            api.note_leases().await;
            let node = Engine::start(settings(config, Some(max_running))).await;
            let node = node.expect("a node");
            api.until_jobs(0, "true").await;
            // With two places, a definition whose job still runs can miss its second turn.
            let rounds = if max_running == 1 { 2 } else { 1 };
            for round in 0..rounds {
                let first = 4 * round;
                let different = format!(
                    "SELECT count(DISTINCT definition) FROM leased
                     WHERE n > {first} AND n <= {first} + {}",
                    4 - round
                );
                let found = api.number(&different).await;
                assert_eq!(found, 4 - round, "{max_running}: round {round}");
            }
            stop(node).await;
        })
        .await;
    }
}

/// `P` with the job priority `of_process`, and a boundary before `U` with `own`.
fn with_priorities(of_process: &str, own: &str) -> Value {
    let body = format!(
        r#"<bpmn:startEvent id="S"/>
        <bpmn:userTask id="U" camunda:asyncBefore="true" camunda:jobPriority="{own}"/>
        <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="U"/>"#
    );
    let process = format!(r#"<bpmn:process id="P" camunda:jobPriority="{of_process}""#);
    deployment(&document("P", &body).replace(r#"<bpmn:process id="P""#, &process))
}

/// JOB-6, ADR-0075: from the model to the order in which a node runs the jobs.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jobs_run_in_the_order_of_their_priority_and_every_tenth_by_its_age() {
    with_api(async |config, api| {
        // The process has 1 for those whose own priority is `null`.
        let deployed = api
            .post("/deployments", &with_priorities("1", "${x}"))
            .await;
        deployed.ok(201);
        let mut started = Vec::new();
        for x in [json!(-7), Value::Null] {
            started.push(api.start(json!({"x": {"value": x}})).await);
        }
        for x in 0..30 {
            started.push(api.start(json!({"x": {"value": 10 + x % 3}})).await);
        }
        let listed = api.get("/jobs?order=asc&limit=3").await.ok(200);
        let priorities: Vec<_> = (0..3)
            .map(|n| listed["items"][n]["priority"].clone())
            .collect();
        assert_eq!(priorities, [json!(-7), json!(1), json!(10)]);
        let waiting = api.waiting(&started[0]).await;
        assert_eq!(waiting["job"]["priority"], -7);
        let not_set = "SELECT count(*) FROM hist_warning
            WHERE source = 'field_not_set' AND name = 'job_priority' AND expression = '${x}'";
        assert_eq!(api.number(not_set).await, 1);

        api.note_leases().await;
        let node = Engine::start(settings(config, Some(1))).await;
        let node = node.expect("a node");
        api.until_jobs(0, "true").await;
        let order: Vec<String> = sqlx::query_scalar("SELECT instance::text FROM leased ORDER BY n")
            .fetch_all(&api.pool)
            .await
            .expect("the order");
        assert_eq!(order.len(), started.len());
        assert_eq!(order[9], started[0], "the oldest one");
        assert_eq!(order[19], started[1], "then the next one");
        // The others by priority, and equals by their age.
        let others: Vec<_> = order
            .iter()
            .filter(|id| !started[..2].contains(id))
            .collect();
        let expected = [2, 1, 0]
            .into_iter()
            .flat_map(|priority| started[2..].iter().skip(priority).step_by(3));
        // The 30th job is the oldest of those that are left, which is the next one anyway.
        assert_eq!(others, expected.collect::<Vec<_>>());
        stop(node).await;
    })
    .await;
}

impl Test {
    async fn deploy_priorities(&self) {
        let deployment = with_priorities("0", "${x}");
        self.post("/deployments", &deployment).await.ok(201);
    }

    /// Starts an instance whose job has this priority.
    async fn start_with(&self, priority: i32) -> String {
        self.start(json!({"x": {"value": priority}})).await
    }

    /// The places of these instances in the order of the leases, which
    /// [`note_leases`](Self::note_leases) keeps.
    async fn places(&self, instances: &[String]) -> Vec<i64> {
        let mut places = Vec::new();
        for instance in instances {
            let place = format!("SELECT min(n)::bigint FROM leased WHERE instance = '{instance}'");
            places.push(self.number(&place).await);
        }
        places
    }
}

/// ADR-0075 point 3: the count goes on from one look to the next, also with four places.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn with_four_places_every_tenth_job_runs_by_its_age_too() {
    with_api(async |config, api| {
        api.deploy_priorities().await;
        let old = [api.start_with(0).await, api.start_with(0).await];
        for _ in 0..40 {
            api.start_with(5).await;
        }
        api.note_leases().await;
        let node = Engine::start(settings(config, Some(4))).await;
        let node = node.expect("a node");
        api.until_jobs(0, "true").await;
        // One statement can lease four jobs, in any order.
        let places = api.places(&old).await;
        assert!((7..=13).contains(&places[0]), "{places:?}");
        assert!((17..=23).contains(&places[1]), "{places:?}");
        stop(node).await;
    })
    .await;
}

/// Suspects run in turns with the others. They have a tenth turn of their own, so they
/// do not use up that of the others.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn suspects_leave_the_turn_of_the_oldest_job_to_the_others() {
    with_api(async |config, api| {
        api.deploy_priorities().await;
        for _ in 0..25 {
            api.start_with(0).await;
        }
        api.sql("UPDATE job SET lost_leases = 1").await;
        let old = [api.start_with(0).await];
        for _ in 0..30 {
            api.start_with(5).await;
        }
        api.note_leases().await;
        let node = Engine::start(settings(config, Some(1))).await;
        let node = node.expect("a node");
        api.until_jobs(0, "true").await;
        // The tenth of the others, with a suspect between each two.
        assert_eq!(api.places(&old).await, [19]);
        stop(node).await;
    })
    .await;
}

/// More priorities than a look goes through have only jobs of the future.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_does_all_due_jobs_behind_many_priorities_of_the_future() {
    with_api(async |config, api| {
        api.deploy_priorities().await;
        for n in 0..20 {
            api.start_with(n % 3).await;
        }
        api.sql(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at, priority)
             SELECT gen_random_uuid(), 'async', gen_random_uuid(), gen_random_uuid(), 1,
                 now() + interval '1 day', 100 + n FROM generate_series(1, 500) n",
        )
        .await;
        let node = worker(config).await;
        // The node polls once an hour.
        api.until_jobs(0, "due_at <= now()").await;
        assert_eq!(api.jobs("true").await, 500);
        stop(node).await;
    })
    .await;
}

/// While a node goes through many jobs that cannot run, one arrives in front of the
/// place where it is, by priority and by age.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_arrives_behind_the_back_of_a_look_runs_at_once() {
    with_api(async |config, api| {
        api.deploy_priorities().await;
        api.sql(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 due_at, priority)
             SELECT gen_random_uuid(), 'async', gen_random_uuid(), gen_random_uuid(), 30000,
                 now() - interval '1 hour' * CASE WHEN n <= 1000 THEN 3 ELSE 1 END,
                 CASE WHEN n <= 1000 THEN 10 ELSE 0 END
             FROM generate_series(1, 30000) n;
             CREATE FUNCTION is_old() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 NEW.due_at = now() - interval '2 hours'; RETURN NEW;
             END $$;
             CREATE TRIGGER is_old BEFORE INSERT ON job FOR EACH ROW EXECUTE FUNCTION is_old()",
        )
        .await;
        let node = worker(config).await;
        // It goes through 150 windows, with a pause after each look.
        tokio::time::sleep(Duration::from_millis(700)).await;
        let id = api.start_with(5).await;
        api.until_at(&id, "U").await;
        stop(node).await;
    })
    .await;
}

/// The history says which expression was `null`, for the element and for the process.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_priority_that_is_null_is_in_the_history() {
    with_api(async |_, api| {
        let deployment = with_priorities("${null}", "${x}");
        api.post("/deployments", &deployment).await.ok(201);
        api.start(json!({"x": {"value": null}})).await;
        let not_set: Vec<(String, String)> = sqlx::query_as(
            "SELECT name, expression FROM hist_warning WHERE source = 'field_not_set'
             ORDER BY name",
        )
        .fetch_all(&api.pool)
        .await
        .expect("the warnings");
        let expected = [
            ("job_priority", "${x}"),
            ("process_job_priority", "${null}"),
        ];
        assert_eq!(not_set, expected.map(|(name, of)| (name.into(), of.into())));
        assert_eq!(api.jobs("priority = 0").await, 1);
    })
    .await;
}

/// The command that would create the job fails and names the element.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_mistake_in_a_job_priority_is_an_error_of_the_request() {
    with_api(async |_, api| {
        for (of_process, own) in [("1", "often"), ("${missing}", "= null")] {
            let deployed = api
                .post("/deployments", &with_priorities(of_process, own))
                .await;
            deployed.ok(201);
            let body = json!({"definitionKey": "P"});
            let answer = api.post("/process-instances", &body).await;
            answer.problem(422, "execution-failed");
            assert!(answer.body.contains("the job priority"), "{answer:?}");
            assert!(answer.body.contains(r#""elementId":"U""#), "{answer:?}");
            assert_eq!(api.jobs("true").await, 0);
        }
    })
    .await;
}

/// The mistake is found when the job behind the first boundary creates the next one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_cycle_that_fails_behind_a_boundary_keeps_the_job_and_takes_an_attempt() {
    with_api(async |config, api| {
        api.deploy(
            r#"<bpmn:startEvent id="S"/><bpmn:task id="A" camunda:asyncBefore="true"/>
            <bpmn:userTask id="U" camunda:asyncBefore="true"><bpmn:extensionElements>
            <camunda:failedJobRetryTimeCycle>${c}</camunda:failedJobRetryTimeCycle>
            </bpmn:extensionElements></bpmn:userTask>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="A"/>
            <bpmn:sequenceFlow id="f2" sourceRef="A" targetRef="U"/>"#,
        )
        .await;
        let id = api.start(json!({"c": {"value": SECRET}})).await;
        let node = worker(config).await;
        api.until_jobs(1, "retries = 2 AND lock_owner IS NULL")
            .await;
        let waiting = api.waiting(&id).await;
        assert_eq!(waiting["elementId"], "A");
        let error = &waiting["job"]["error"];
        assert_eq!(error["code"], "execution-failed");
        let message = error["message"].as_str().expect("a text");
        assert!(
            message.contains('U') && !message.contains(SECRET),
            "{message}"
        );
        api.sql("UPDATE variable SET value = '\"PT100S\"'").await;
        api.set_retries(&text(&waiting["id"]), r#"{"retries": 1}"#)
            .await
            .ok(200);
        api.until_at(&id, "U").await;
        stop(node).await;
    })
    .await;
}

/// Everything that is logged on this thread.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// Keeps what is logged from now on, until the result is dropped.
    fn keep(&self, level: tracing::Level) -> tracing::subscriber::DefaultGuard {
        let to = self.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(level)
            .with_ansi(false)
            .with_writer(move || to.clone())
            .finish();
        tracing::subscriber::set_default(subscriber)
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("the log").clone()).expect("UTF-8")
    }
}

/// What only the log explains, it names for each instance.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_log_names_a_problem_once_for_all_jobs_of_a_definition() {
    let log = Log::default();
    let _guard = log.keep(tracing::Level::WARN);
    let mut damaged = Vec::new();
    with_api(async |config, api| {
        api.deploy(&choice("R2/PT1S")).await;
        for _ in 0..10 {
            damaged.push(api.start(number(1)).await);
        }
        damaged.truncate(5);
        // Five are damaged, and the leases of all have expired.
        api.sql(
            "UPDATE variable SET type = 'newer' WHERE name = 'x' AND process_instance_id IN
                 (SELECT process_instance_id FROM job ORDER BY process_instance_id LIMIT 5);
             UPDATE job SET lock_owner = 'x', lock_expires_at = now()",
        )
        .await;
        let node = worker(config).await;
        api.until_jobs(10, "retries = 0 AND lock_owner IS NULL")
            .await;
        for (code, jobs) in [("internal-error", 5), ("execution-failed", 5)] {
            let condition = format!("error_code = '{code}'");
            assert_eq!(api.jobs(&condition).await, jobs, "{code}");
        }
        stop(node).await;
    })
    .await;
    let log = log.text();
    let about_jobs = log
        .lines()
        .filter(|line| line.to_lowercase().contains("job"));
    let about_jobs: Vec<_> = about_jobs.collect();
    // The lost leases, a first and a last attempt, and a line for each damaged instance.
    assert_eq!(about_jobs.len(), 8, "{log}");
    for instance in damaged {
        let lines = about_jobs.iter().filter(|line| line.contains(&instance));
        assert_eq!(lines.count(), 1, "{instance}: {log}");
    }
    assert!(!log.contains(SECRET));
}

/// A node in a process of its own, which can be killed.
struct Node(Child);

impl Node {
    fn start(config: &StoreConfig) -> Self {
        let child = Command::new(std::env::current_exe().expect("this program"))
            .args(["--ignored", "--exact", "a_node_in_a_process_of_its_own"])
            .env(CHILD_SCHEMA, &config.schema)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a process");
        Self(child)
    }
}

impl Drop for Node {
    /// Without any chance to clean up.
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Not a test, but the program of [`Node`].
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_in_a_process_of_its_own() {
    let Ok(schema) = std::env::var(CHILD_SCHEMA) else {
        return;
    };
    let config = StoreConfig {
        database_url: common::database::database_url(),
        schema,
        max_connections: 4,
    };
    let mut settings = settings(&config, Some(8));
    settings.max_connections = 20;
    settings.commands.database_slots = Some(12);
    let _node = Engine::start(settings).await.expect("a node");
    // Only if the test that has started it is gone.
    tokio::time::sleep(2 * PATIENT).await;
}

impl Test {
    /// Kills a node whose sessions wait. PostgreSQL ends them itself as soon as they have
    /// waited for too long, and the leases expire; both only take time.
    async fn kill(&self, node: Node, holder: PgConnection) {
        drop(node);
        self.sql(
            "SELECT pg_terminate_backend(l.pid, 10000) FROM pg_locks l
             JOIN pg_class c ON c.oid = l.relation
             WHERE NOT l.granted AND l.locktype = 'relation' AND c.relnamespace = current_schema()::regnamespace",
        )
        .await;
        free(holder).await;
        self.sql("UPDATE job SET lock_expires_at = now() WHERE lock_owner IS NOT NULL")
            .await;
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_effect_is_there_once_whenever_a_node_dies() {
    for moment in ["before", "commit", "after", "failure"] {
        with_api(async |config, api| {
            api.deploy(&choice("R3/PT1S")).await;
            let fails = moment == "failure";
            let id = api.start(number(if fails { 1 } else { 2 })).await;
            let (table, event) = match moment {
                "commit" => ("gate", "DELETE ON job FOR EACH ROW"),
                "failure" => (
                    "gate",
                    "UPDATE ON job FOR EACH ROW WHEN (NEW.retries < OLD.retries)",
                ),
                "after" => ("gate", "TRUNCATE ON job"),
                _ => ("process_instance", "TRUNCATE ON job"),
            };
            api.gate(event).await;
            let holder = api.hold(table).await;
            let node = Node::start(config);
            if moment == "after" {
                api.until_jobs(0, "true").await;
            } else {
                until("the node waits", async || api.blocked(table).await == 1).await;
                assert_eq!(api.jobs("lock_owner IS NOT NULL").await, 1);
            }
            api.kill(node, holder).await;
            if moment != "after" {
                // Nothing of it was stored, and no attempt is lost.
                assert_eq!(api.jobs("retries = 3").await, 1, "{moment}");
                assert_eq!(api.number("SELECT count(*) FROM user_task").await, 0);
            }
            api.sql("UPDATE variable SET value = '2' WHERE name = 'x'")
                .await;

            let node = worker(config).await;
            api.until_at(&id, "U").await;
            stop(node).await;
            for (count, table) in [(1, "user_task"), (0, "job")] {
                let rows = format!("SELECT count(*) FROM {table}");
                assert_eq!(api.number(&rows).await, count, "{moment}: {table}");
            }
            let passed = "SELECT count(*) FROM hist_element_instance WHERE element_id = 'G'";
            assert_eq!(api.number(passed).await, 1, "{moment}");
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_kills_its_nodes_is_stopped_and_seven_others_finish() {
    with_api(async |config, api| {
        api.note_attempts().await;
        api.deploy(&choice("")).await;
        let killer = api.start(number(2)).await;
        // The others are deployed later, so that only the commit of the first one waits.
        api.sql(&format!(
            "CREATE TABLE gate ();
             CREATE FUNCTION kill() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF OLD.process_instance_id = '{killer}' THEN
                     LOCK TABLE gate IN ACCESS SHARE MODE;
                 END IF;
                 RETURN OLD;
             END $$;
             CREATE TRIGGER kill BEFORE DELETE ON job FOR EACH ROW EXECUTE FUNCTION kill()"
        ))
        .await;
        let mut others = Vec::new();
        for _ in 0..7 {
            others.push(api.start(number(2)).await);
        }

        // The first node dies while it runs all of them.
        let all = api.hold("process_instance").await;
        let node = Node::start(config);
        api.until_jobs(8, "lock_owner IS NOT NULL").await;
        until("they wait", async || {
            api.blocked("process_instance").await > 0
        })
        .await;
        api.kill(node, all).await;
        // The next ones run it alone, and die again.
        for lost in 1..4 {
            let gate = api.hold("gate").await;
            let node = Node::start(config);
            until("the job runs", async || api.blocked("gate").await == 1).await;
            let alone = "lock_owner IS NOT NULL";
            assert_eq!(api.jobs(alone).await, 1, "after {lost}");
            api.kill(node, gate).await;
        }

        let node = worker(config).await;
        for other in &others {
            api.until_at(other, "U").await;
        }
        api.until_jobs(1, "retries = 0 AND lock_owner IS NULL")
            .await;
        let job = &api.waiting(&killer).await["job"];
        assert_eq!(job["error"]["code"], "lease-lost");
        let of_others = format!(
            "SELECT count(*) FROM tried WHERE job NOT IN
                 (SELECT id FROM job WHERE process_instance_id = '{killer}')"
        );
        assert_eq!(
            api.number(&of_others).await,
            0,
            "no other one has lost an attempt"
        );
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_job_that_has_lost_a_lease_runs_without_others() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        let mut all = Vec::new();
        for _ in 0..8 {
            all.push(api.start(json!({})).await);
        }
        api.sql(&format!(
            "CREATE TABLE company (others bigint);
             CREATE FUNCTION count_company() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO company SELECT count(*) FROM job
                 WHERE lock_owner IS NOT NULL AND id <> NEW.id
                     AND (lost_leases > 0 OR NEW.lost_leases > 0);
                 RETURN NEW;
             END $$;
             CREATE TRIGGER count_company BEFORE UPDATE ON job FOR EACH ROW
                 WHEN (NEW.lock_owner IS NOT NULL) EXECUTE FUNCTION count_company();
             UPDATE job SET lost_leases = 1 WHERE process_instance_id = '{}'",
            all[4]
        ))
        .await;
        // One of the others takes longer, and the node has a second place.
        let first = &all[0];
        api.gate(&format!(
            "DELETE ON job FOR EACH ROW WHEN (OLD.process_instance_id = '{first}')"
        ))
        .await;
        let gate = api.hold("gate").await;
        let mut settings = settings(config, None);
        settings.poll_interval = Duration::from_millis(20);
        let node = Engine::start(settings).await.expect("a node");
        until("the first one runs", async || {
            api.blocked("gate").await == 1
        })
        .await;
        // Nothing should happen, so there is nothing to wait for. The node could look at
        // the jobs many times now.
        tokio::time::sleep(Duration::from_millis(500)).await;
        api.until_jobs(1, "lock_owner IS NOT NULL").await;
        assert_eq!(api.jobs("lost_leases = 1 AND lock_owner IS NULL").await, 1);
        free(gate).await;
        for instance in &all {
            api.until_at(instance, "U").await;
        }
        let company = "SELECT sum(others)::bigint FROM company";
        assert_eq!(api.number(company).await, 0);
        stop(node).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_that_was_too_slow_changes_nothing() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        api.note_attempts().await;
        let id = api.start(json!({})).await;
        let holder = api.hold("process_instance").await;
        let node = worker(config).await;
        until("the command waits", async || {
            api.blocked("process_instance").await == 1
        })
        .await;
        // Meanwhile another node has the job.
        api.sql("UPDATE job SET lock_owner = 'other', lock_expires_at = now() + interval '1 h'")
            .await;
        free(holder).await;
        // The node has gone on when it has done something else.
        let other = api.start(json!({})).await;
        api.until_at(&other, "U").await;
        stop(node).await;
        assert_eq!(api.waiting(&id).await["elementId"], "S");
        assert_eq!(api.jobs("lock_owner = 'other' AND retries = 3").await, 1);
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
    })
    .await;
}

/// A timer with this event definition, and a user task behind it.
fn timer(definition: &str) -> String {
    format!(
        r#"<bpmn:startEvent id="S"/>
        <bpmn:intermediateCatchEvent id="T">
            <bpmn:timerEventDefinition>{definition}</bpmn:timerEventDefinition>
        </bpmn:intermediateCatchEvent>
        <bpmn:userTask id="U"/>
        <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
        <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="U"/>"#
    )
}

fn duration(text: &str) -> String {
    timer(&format!("<bpmn:timeDuration>{text}</bpmn:timeDuration>"))
}

fn date(text: &str) -> String {
    timer(&format!("<bpmn:timeDate>{text}</bpmn:timeDate>"))
}

/// ENG-6, ADR-0077. The node never looks by itself, so it has slept until the timer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_fires_at_its_time_and_not_before() {
    with_api(async |config, api| {
        let node = worker(config).await;
        api.deploy(&duration("PT1S")).await;
        let id = api.start(json!({})).await;
        let waiting = api.waiting(&id).await;
        assert_eq!(waiting["elementId"], "T");
        assert_eq!(waiting["waitsFor"], "timer");
        assert_eq!(waiting["job"]["kind"], "timer");
        assert_eq!(waiting["job"]["dueAt"], waiting["job"]["nextAttemptAt"]);
        let begin = Instant::now();
        api.until_at(&id, "U").await;
        assert!(begin.elapsed() < Duration::from_secs(20));
        // By the clock of the database, from the start of the event to its end.
        let took = "SELECT count(*) FROM hist_element_instance WHERE element_id = 'T'
                    AND ended_at - started_at BETWEEN interval '900 ms' AND interval '15 s'";
        assert_eq!(api.number(took).await, 1);
        assert_eq!(api.jobs("true").await, 0);
        stop(node).await;
    })
    .await;
}

/// ADR-0077 point 6: a date that has passed is due at once, but keeps its time.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_date_of_the_past_is_due_at_once() {
    with_api(async |config, api| {
        api.deploy(&date("${x}")).await;
        let id = api
            .start(json!({"x": {"value": "2020-01-01T00:00:00Z"}}))
            .await;
        let past = "kind = 'timer' AND planned_at = '2020-01-01T00:00:00Z'
                    AND due_at BETWEEN now() - interval '1 minute' AND now()";
        assert_eq!(api.jobs(past).await, 1);
        let node = worker(config).await;
        api.until_at(&id, "U").await;
        stop(node).await;
    })
    .await;
}

/// ADR-0077: in a loop, a timer that is due at once fires once in a second. The first one
/// fires at once.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_right_after_a_timer_pauses() {
    with_api(async |config, api| {
        api.deploy(
            r#"<bpmn:startEvent id="S"/>
            <bpmn:exclusiveGateway id="G"/>
            <bpmn:intermediateCatchEvent id="T">
                <bpmn:timerEventDefinition><bpmn:timeDate>${x}</bpmn:timeDate></bpmn:timerEventDefinition>
            </bpmn:intermediateCatchEvent>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="G"/>
            <bpmn:sequenceFlow id="f2" sourceRef="G" targetRef="T"/>
            <bpmn:sequenceFlow id="f3" sourceRef="T" targetRef="G"/>"#,
        )
        .await;
        api.start(json!({"x": {"value": "2020-01-01T00:00:00Z"}}))
            .await;
        assert_eq!(api.jobs("due_at <= now()").await, 1);
        let node = worker(config).await;
        let fired = "SELECT count(*) FROM hist_element_instance
                     WHERE element_id = 'T' AND ended_at IS NOT NULL";
        until("two have fired", async || api.number(fired).await >= 2).await;
        stop(node).await;
        // The first one has waited for the node.
        let too_soon = "SELECT count(*) FROM (
                SELECT ended_at - started_at AS took FROM hist_element_instance
                WHERE element_id = 'T' AND ended_at IS NOT NULL ORDER BY started_at OFFSET 1) t
             WHERE took < interval '900 ms'";
        assert_eq!(api.number(too_soon).await, 0);
        let waits = "planned_at = '2020-01-01T00:00:00Z' AND due_at >= created_at + interval '900 ms'";
        assert_eq!(api.jobs(waits).await, 1);
    })
    .await;
}

/// ADR-0077: an attempt that fails moves the next attempt, but not the time of the timer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_that_fails_keeps_its_time() {
    with_api(async |config, api| {
        api.deploy(
            r#"<bpmn:startEvent id="S"/>
            <bpmn:intermediateCatchEvent id="T">
                <bpmn:extensionElements><camunda:failedJobRetryTimeCycle>R2/PT1S</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>
                <bpmn:timerEventDefinition><bpmn:timeDate>2020-01-01T00:00:00Z</bpmn:timeDate></bpmn:timerEventDefinition>
            </bpmn:intermediateCatchEvent>
            <bpmn:exclusiveGateway id="G"/>
            <bpmn:userTask id="U"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
            <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="G"/>
            <bpmn:sequenceFlow id="f3" sourceRef="G" targetRef="U"><bpmn:conditionExpression>${x > 1}</bpmn:conditionExpression></bpmn:sequenceFlow>
            <bpmn:sequenceFlow id="f4" sourceRef="G" targetRef="U"><bpmn:conditionExpression>${x > 5}</bpmn:conditionExpression></bpmn:sequenceFlow>"#,
        )
        .await;
        // Each attempt that has failed: what is left, and whether only the attempt has moved.
        api.sql(
            "CREATE TABLE failed (retries integer, is_right boolean);
             CREATE FUNCTION note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO failed VALUES (NEW.retries, NEW.planned_at = OLD.planned_at
                     AND NEW.due_at >= OLD.due_at + interval '900 ms');
                 RETURN NEW;
             END $$;
             CREATE TRIGGER note BEFORE UPDATE ON job FOR EACH ROW
                 WHEN (NEW.retries < OLD.retries) EXECUTE FUNCTION note()",
        )
        .await;
        let id = api.start(json!({"x": {"value": 1}})).await;
        let node = worker(config).await;
        api.until_jobs(1, "retries = 0 AND lock_owner IS NULL").await;
        for left in [1, 0] {
            let count =
                format!("SELECT count(*) FROM failed WHERE retries = {left} AND is_right");
            assert_eq!(api.number(&count).await, 1, "{left}");
        }
        assert_eq!(api.number("SELECT count(*) FROM failed").await, 2);

        let failed = api.get("/jobs?failed=true").await.ok(200);
        let failed = failed["items"].as_array().expect("a list").clone();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["kind"], "timer");
        assert_eq!(failed[0]["dueAt"], "2020-01-01T00:00:00Z");
        assert_eq!(failed[0]["nextAttemptAt"], Value::Null);
        assert_eq!(failed[0]["error"]["code"], "execution-failed");

        api.sql("UPDATE variable SET value = '2' WHERE name = 'x'")
            .await;
        let job = text(&failed[0]["id"]);
        api.set_retries(&job, r#"{"retries": 1}"#).await.ok(200);
        api.until_at(&id, "U").await;
        stop(node).await;
    })
    .await;
}

/// The time zone of the definition counts, not the one of the server or the database. In
/// Berlin, 29 March 2026 has 23 hours and 25 October has 25.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_has_the_time_zone_of_its_definition() {
    with_zone("Europe/Berlin", async |test| {
        for (local, utc) in [
            ("2099-01-10T12:00:00", "2099-01-10T11:00:00Z"),
            ("2099-07-10T12:00:00", "2099-07-10T10:00:00Z"),
        ] {
            test.deploy(&date(local)).await;
            let id = test.start(json!({})).await;
            assert_eq!(test.waiting(&id).await["job"]["dueAt"], utc, "{local}");
        }
    })
    .await;
}

/// JOB-2: each of many timers that are due at once fires once with two nodes.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_nodes_fire_each_timer_once() {
    with_api(async |config, api| {
        api.deploy(&duration("PT0.3S")).await;
        api.note_attempts().await;
        let (one, two) = tokio::join!(worker(config), worker(config));
        start_many(&api, 200).await;
        until("all have fired", async || api.jobs("true").await == 0).await;
        let once = "SELECT count(DISTINCT process_instance_id) FROM user_task";
        assert_eq!(api.number(once).await, 200);
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 200);
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        stop(one).await;
        stop(two).await;
    })
    .await;
}

/// ADR-0077 point 13: without `NOTIFY`, a timer fires when a node looks.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_that_hears_nothing_fires_timers_by_looking() {
    with_api(async |config, api| {
        // Nobody hears of anything.
        api.sql("CREATE FUNCTION pg_notify(text, text) RETURNS void LANGUAGE sql AS ''")
            .await;
        let mut other = settings(config, None);
        other.poll_interval = Duration::from_millis(200);
        let node = Engine::start(other).await.expect("a node");
        api.deploy(&duration("PT0.5S")).await;
        let begin = Instant::now();
        let id = api.start(json!({})).await;
        api.until_at(&id, "U").await;
        assert!(begin.elapsed() < Duration::from_secs(50));
        stop(node).await;
    })
    .await;
}

/// JOB-3: whenever a node dies that fires a timer, the next one fires it once.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_of_a_killed_node_fires_once() {
    for table in ["process_instance", "gate"] {
        with_api(async |config, api| {
            api.deploy(&duration("PT0.2S")).await;
            let id = api.start(json!({})).await;
            // Before it has begun, and right before its commit.
            api.gate("DELETE ON job FOR EACH ROW").await;
            let holder = api.hold(table).await;
            let node = Node::start(config);
            until("the node waits", async || api.blocked(table).await == 1).await;
            api.kill(node, holder).await;
            assert_eq!(api.jobs("kind = 'timer' AND retries = 3").await, 1);
            assert_eq!(api.number("SELECT count(*) FROM user_task").await, 0);

            let node = worker(config).await;
            api.until_at(&id, "U").await;
            stop(node).await;
            assert_eq!(api.number("SELECT count(*) FROM user_task").await, 1);
            assert_eq!(api.jobs("true").await, 0);
            let fired = "SELECT count(*) FROM hist_element_instance WHERE element_id = 'T'";
            assert_eq!(api.number(fired).await, 1);
        })
        .await;
    }
}

/// The external task `X` with these events, and the user task `N` behind it. The events
/// `B` and `C` lead to the user task `L`.
fn with_events(events: &[(&str, &str, &str)]) -> String {
    let mut body = String::from(
        r#"<bpmn:startEvent id="S"/>
        <bpmn:serviceTask id="X" camunda:type="external" camunda:topic="t"><bpmn:extensionElements><camunda:inputOutput>
            <camunda:inputParameter name="i">1</camunda:inputParameter>
            <camunda:outputParameter name="o">2</camunda:outputParameter>
        </camunda:inputOutput></bpmn:extensionElements></bpmn:serviceTask>
        <bpmn:userTask id="N"/><bpmn:userTask id="L"/>
        <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="X"/>
        <bpmn:sequenceFlow id="f2" sourceRef="X" targetRef="N"/>"#,
    );
    for (id, attributes, time) in events {
        body += &format!(
            r#"<bpmn:boundaryEvent id="{id}" attachedToRef="X" {attributes}><bpmn:timerEventDefinition>{time}</bpmn:timerEventDefinition></bpmn:boundaryEvent>
            <bpmn:sequenceFlow id="f{id}" sourceRef="{id}" targetRef="L"/>"#
        );
    }
    body
}

const IN_AN_HOUR: &str = "<bpmn:timeDuration>PT1H</bpmn:timeDuration>";
const EVERY_DAY: &str = "<bpmn:timeCycle>R/P1D</bpmn:timeCycle>";
const BESIDE: &str = r#"cancelActivity="false""#;

/// The settings of a node that finds the jobs that a test has made due.
async fn looking_worker(config: &StoreConfig) -> Engine {
    let mut looks = settings(config, None);
    looks.poll_interval = Duration::from_millis(100);
    Engine::start(looks).await.expect("a node")
}

impl Test {
    /// A worker gets up to `max` tasks of the topic `t`.
    async fn fetch(&self, max: usize) -> Vec<String> {
        let body = json!({"workerId": "w", "maxTasks": max,
            "topics": [{"topic": "t", "lockDuration": 600_000}]});
        let answer = self.post("/external-tasks/fetch-and-lock", &body).await;
        let tasks = answer.ok(200)["tasks"].as_array().expect("a list").clone();
        tasks.iter().map(|task| text(&task["id"])).collect()
    }

    /// The time of all timers that wait has come.
    async fn timers_are_due(&self) {
        self.sql("UPDATE job SET planned_at = now(), due_at = now() WHERE kind = 'timer'")
            .await;
    }

    /// How many user tasks wait at this element.
    async fn at(&self, element: &str) -> i64 {
        self.number(&format!(
            "SELECT count(*) FROM element_instance WHERE element_id = '{element}'"
        ))
        .await
    }
}

fn complete(address: std::net::SocketAddr, task: &str) -> impl Future<Output = Answer> + use<> {
    let path = format!("/api/v1/external-tasks/{task}/complete");
    let request = request("POST", &path, "", r#"{"workerId": "w"}"#);
    async move { raw(address, request.as_bytes()).await }
}

/// ENG-7, ADR-0079: what waits says at which activity. When the event fires, the task is
/// gone for its worker with all of its rows, and its outputs do not run.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_boundary_timer_takes_the_task_from_its_worker() {
    with_api(async |config, api| {
        api.deploy(&with_events(&[("B", "", IN_AN_HOUR), ("C", BESIDE, EVERY_DAY)]))
            .await;
        let id = api.start(json!({})).await;
        let task = api.fetch(1).await.remove(0);
        let instance = api.instance(&id).await;
        let waiting = instance["waiting"].as_array().expect("a list");
        let shown: Vec<_> = waiting
            .iter()
            .map(|w| (&w["elementId"], &w["elementType"], &w["waitsFor"], &w["attachedTo"]))
            .collect();
        let (activity, none) = (json!(task), Value::Null);
        assert_eq!(
            json!(shown),
            json!([
                ["X", "serviceTask", "worker", none],
                ["B", "boundaryEvent", "timer", activity],
                ["C", "boundaryEvent", "timer", activity],
            ])
        );
        assert!(waiting[1]["job"]["dueAt"].is_string());
        // ADR-0084: a node that does not know boundary events leaves these jobs alone.
        assert_eq!(api.jobs("compiled_format = 7").await, 2);
        let of_events = "SELECT count(*) FROM hist_element_instance WHERE element_id IN ('B', 'C')";
        assert_eq!(api.number(of_events).await, 0);

        api.sql("UPDATE job SET planned_at = now(), due_at = now() WHERE repeat IS NULL")
            .await;
        let node = worker(config).await;
        until("it has fired", async || api.at("L").await == 1).await;
        stop(node).await;
        complete(api.address, &task).await.problem(404, "no-such-task");
        assert_eq!(api.fetch(9).await.len(), 0);
        for table in ["external_task", "job", "variable"] {
            let rows = api.number(&format!("SELECT count(*) FROM {table}")).await;
            assert_eq!(rows, 0, "{table}");
        }
        assert_eq!(api.at("X").await + api.at("B").await + api.at("C").await, 0);
        let history = "SELECT count(*) FROM hist_element_instance
             WHERE (element_id, state) IN (('X', 'canceled'), ('B', 'completed'), ('C', 'canceled'))";
        assert_eq!(api.number(history).await, 2);
        assert_eq!(api.number(of_events).await, 1);
    })
    .await;
}

/// ADR-0077: the reminder comes every day at the same time, until the task is done.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_reminder_comes_every_day_until_the_task_is_done() {
    with_api(async |config, api| {
        api.deploy(&with_events(&[("B", BESIDE, EVERY_DAY)])).await;
        api.start(json!({})).await;
        let node = looking_worker(config).await;
        for day in 1..=3 {
            // One day passes: everything that is stored is one day older.
            api.sql(
                "UPDATE job SET repeat_from = repeat_from - interval '1 day',
                     planned_at = planned_at - interval '1 day', due_at = due_at - interval '1 day',
                     priority = 7, retry_policy = 'R9/PT5S'",
            )
            .await;
            until("a reminder", async || api.at("L").await == day).await;
            let next = "kind = 'timer' AND retries = 9 AND priority = 7 AND repeat = 'R/P1D'
                AND planned_at = due_at AND planned_at - repeat_from = make_interval(days => ";
            let next = format!("{next}{day} + 1) AND planned_at > now() + interval '23 hours'");
            assert_eq!(api.jobs(&next).await, 1, "day {day}");
        }
        let task = api.fetch(1).await.remove(0);
        complete(api.address, &task).await.ok(200);
        assert_eq!(api.jobs("true").await, 0);
        assert_eq!(
            (api.at("B").await, api.at("N").await, api.at("L").await),
            (0, 1, 3)
        );
        stop(node).await;
    })
    .await;
}

/// The path behind the event fails until no attempts are left: the cycle waits, and no
/// repetition is lost. ADR-0077: new retries continue it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_path_that_fails_behind_a_boundary_event_holds_its_cycle_until_new_retries() {
    with_api(async |config, api| {
        let model = with_events(&[("B", BESIDE, EVERY_DAY)]);
        let condition = "<bpmn:conditionExpression>${go}</bpmn:conditionExpression>";
        let model = model.replace(
            r#"sourceRef="B" targetRef="L"/>"#,
            &format!(
                r#"sourceRef="B" targetRef="G"/><bpmn:exclusiveGateway id="G"/>
                <bpmn:sequenceFlow id="fG" sourceRef="G" targetRef="L">{condition}</bpmn:sequenceFlow>
                <bpmn:sequenceFlow id="fH" sourceRef="G" targetRef="N">{condition}</bpmn:sequenceFlow>"#
            ),
        );
        api.deploy(&model).await;
        let id = api.start(json!({"go": {"value": false}})).await;
        let job = "SELECT count(*) FROM element_instance e JOIN job j USING (id) WHERE e.element_id = 'B'";
        api.sql("UPDATE job SET retries = 1").await;
        api.timers_are_due().await;
        let node = worker(config).await;
        api.until_jobs(1, "retries = 0 AND error_code = 'execution-failed'")
            .await;
        // Only the job that has failed is there, with its cycle.
        assert_eq!(api.jobs("true").await, 1);
        assert_eq!(api.jobs("repeat = 'R/P1D' AND repeat_from IS NOT NULL").await, 1);
        assert_eq!((api.at("L").await, api.number(job).await), (0, 1));

        api.sql("UPDATE variable SET value = 'true' WHERE name = 'go'").await;
        let waiting = api.instance(&id).await["waiting"].clone();
        let event = waiting.as_array().expect("a list").iter().find(|w| w["elementId"] == "B");
        let failed = text(&event.expect("the event waits")["id"]);
        api.set_retries(&failed, r#"{"retries": 3}"#).await.ok(200);
        until("the path goes on", async || api.at("L").await == 1).await;
        let next = format!(
            "id <> '{failed}' AND kind = 'timer' AND repeat = 'R/P1D' AND repeat_from IS NOT NULL
             AND planned_at > now() + interval '23 hours'"
        );
        assert_eq!((api.jobs(&next).await, api.jobs("true").await), (1, 1));
        stop(node).await;
    })
    .await;
}

/// A cycle that no version wrote is a failed attempt, and the task can still be done.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_damaged_cycle_of_a_boundary_event_fails_and_hurts_nothing() {
    with_api(async |config, api| {
        api.deploy(&with_events(&[("B", BESIDE, EVERY_DAY)])).await;
        let id = api.start(json!({})).await;
        for damage in [
            "repeat = 'secret'",
            "planned_at = 'infinity'",
            "repeat_from = '-infinity'",
            "repeat_from = NULL",
            "repeat = NULL",
        ] {
            api.sql("UPDATE job SET repeat = 'R/P1D', repeat_from = now(), retries = 1, error_code = NULL")
            .await;
            api.timers_are_due().await;
            api.sql(&format!("UPDATE job SET {damage}")).await;
            let node = worker(config).await;
            api.until_jobs(1, "retries = 0 AND error_code = 'execution-failed'")
                .await;
            stop(node).await;
            assert_eq!(api.jobs("last_error LIKE '%secret%'").await, 0);
            assert_eq!(api.at("L").await, 0, "{damage}");
        }
        let waiting = api.instance(&id).await["waiting"].clone();
        assert_eq!(waiting.as_array().map(Vec::len), Some(2));

        // Repaired, it goes on with new retries, and the next repetition has the cycle.
        api.timers_are_due().await;
        api.sql("UPDATE job SET repeat = 'R/P1D', repeat_from = now()").await;
        let job = text(&waiting[1]["id"]);
        let node = worker(config).await;
        api.set_retries(&job, r#"{"retries": 1}"#).await.ok(200);
        until("it has fired", async || api.at("L").await == 1).await;
        stop(node).await;
        let next = "retries > 0 AND repeat = 'R/P1D' AND planned_at > now()";
        assert_eq!((api.jobs(next).await, api.jobs("true").await), (1, 1));

        let task = api.fetch(1).await.remove(0);
        complete(api.address, &task).await.ok(200);
        assert_eq!((api.at("N").await, api.jobs("true").await), (1, 0));
    })
    .await;
}

/// Starts instances and gives their tasks to the worker.
async fn started_and_fetched(api: &Test, count: usize) -> Vec<String> {
    start_many(api, count).await;
    let tasks = api.fetch(count).await;
    assert_eq!(tasks.len(), count);
    tasks
}

/// The timer and the completion at the same time, 1,000 times with two nodes: exactly one
/// path goes on, and the worker hears which one. Nothing here depends on who is faster.
/// Only two rounds are sure: in the first one the timer is first, in the last one the
/// worker. In the others, the timers are due one after another while the tasks are
/// completed, so that both are likely to meet, but no assertion says how often.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_timer_and_the_completion_at_once_let_one_path_go_on() {
    const EACH: usize = 100;
    with_api(async |config, api| {
        api.deploy(&with_events(&[("B", "", IN_AN_HOUR)])).await;
        api.note_attempts().await;
        let (one, two) = tokio::join!(looking_worker(config), looking_worker(config));
        let (mut done, mut late) = (0, 0);
        for round in 0..10 {
            let tasks = started_and_fetched(&api, EACH).await;
            if round == 0 {
                api.timers_are_due().await;
                until("all have fired", async || api.jobs("true").await == 0).await;
            } else if round < 9 {
                api.sql(
                    "UPDATE job SET planned_at = d.at, due_at = d.at
                     FROM (SELECT id, now() + random() * interval '300 ms' AS at FROM job) d
                     WHERE d.id = job.id AND kind = 'timer'",
                )
                .await;
            }
            let mut completing = JoinSet::new();
            let mut answers = Vec::new();
            for task in &tasks {
                if completing.len() == 8 {
                    answers.extend(completing.join_next().await);
                }
                completing.spawn(complete(api.address, task));
            }
            answers.extend(completing.join_all().await.into_iter().map(Ok));
            let mut completed = 0;
            for answer in answers {
                let answer = answer.expect("an answer");
                if answer.status == 200 {
                    completed += 1;
                } else {
                    answer.problem(404, "no-such-task");
                }
            }
            until("no timer is left", async || api.jobs("true").await == 0).await;
            let (n, l) = (api.at("N").await, api.at("L").await);
            assert_eq!(n + l, EACH as i64 * (round + 1), "exactly one path each");
            assert_eq!(n - done, completed, "the worker hears who was first");
            if round == 0 {
                assert_eq!((n, l), (0, EACH as i64));
            }
            (done, late) = (n, l);
        }
        assert!(done >= EACH as i64 && late >= EACH as i64);
        let twice = "SELECT count(*) FROM (SELECT FROM element_instance
             GROUP BY process_instance_id HAVING count(*) <> 1) i";
        assert_eq!(api.number(twice).await, 0);
        // The task is completed where `N` waits, and canceled where `L` waits.
        let wrong = "SELECT count(*) FROM element_instance e
             JOIN hist_element_instance h USING (process_instance_id)
             WHERE h.element_id = 'X'
                 AND h.state <> CASE e.element_id WHEN 'N' THEN 'completed' ELSE 'canceled' END";
        assert_eq!(api.number(wrong).await, 0);
        assert_eq!(api.number("SELECT count(*) FROM external_task").await, 0);
        // Whoever comes second has not failed.
        assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        stop(one).await;
        stop(two).await;
    })
    .await;
}

/// Two nodes fire two events of one task: if one interrupts, the other one is gone or was
/// first; if none does, both have a path.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_boundary_timers_at_once_fire_as_the_model_says() {
    for (first, second, least, most) in [("", "", 1, 1), ("", BESIDE, 1, 2), (BESIDE, BESIDE, 2, 2)]
    {
        with_api(async |config, api| {
            api.deploy(&with_events(&[
                ("B", first, IN_AN_HOUR),
                ("C", second, IN_AN_HOUR),
            ]))
            .await;
            api.note_attempts().await;
            start_many(&api, 100).await;
            api.timers_are_due().await;
            let (one, two) = tokio::join!(worker(config), worker(config));
            until("all have fired", async || api.jobs("true").await == 0).await;
            stop(one).await;
            stop(two).await;
            let paths = format!(
                "SELECT count(*) FROM (SELECT FROM element_instance WHERE element_id = 'L'
                 GROUP BY process_instance_id HAVING count(*) BETWEEN {least} AND {most}) i"
            );
            assert_eq!(api.number(&paths).await, 100);
            let tasks = if first.is_empty() { 0 } else { 100 };
            assert_eq!(api.at("X").await, tasks);
            assert_eq!(api.number("SELECT count(*) FROM tried").await, 0);
        })
        .await;
    }
}

/// JOB-3: the end of a repetition and its next one are one transaction.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_boundary_cycle_of_a_killed_node_goes_on_once() {
    with_api(async |config, api| {
        api.deploy(&with_events(&[("B", BESIDE, EVERY_DAY)])).await;
        api.start(json!({})).await;
        api.timers_are_due().await;
        api.gate("DELETE ON job FOR EACH ROW").await;
        let holder = api.hold("gate").await;
        let node = Node::start(config);
        until("the node waits", async || api.blocked("gate").await == 1).await;
        api.kill(node, holder).await;
        assert_eq!(api.jobs("repeat = 'R/P1D' AND retries = 3").await, 1);
        assert_eq!(api.at("L").await, 0);

        let node = worker(config).await;
        until("it has fired", async || api.at("L").await == 1).await;
        stop(node).await;
        assert_eq!(api.jobs("repeat = 'R/P1D' AND due_at > now()").await, 1);
        assert_eq!(api.at("B").await, 1);
    })
    .await;
}

/// ADR-0077 point 11, through the API.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn new_retries_do_not_fire_a_timer_of_tomorrow() {
    with_api(async |config, api| {
        api.deploy(&duration("P1D")).await;
        let node = worker(config).await;
        let id = api.start(json!({})).await;
        // The job has the ID of what waits.
        let waiting = api.waiting(&id).await;
        let (job_id, job) = (text(&waiting["id"]), waiting["job"].clone());
        let set = api.set_retries(&job_id, r#"{"retries": 9}"#).await;
        set.ok(200);
        let after = api.waiting(&id).await["job"].clone();
        assert_eq!(after["retries"], 9);
        assert_eq!(after["dueAt"], job["dueAt"]);
        assert_eq!(after["nextAttemptAt"], job["nextAttemptAt"]);
        // One that has failed is due at once.
        api.sql(
            "UPDATE job SET retries = 0, planned_at = now() - interval '1 hour',
                 due_at = now() + interval '1 hour'",
        )
        .await;
        let set = api.set_retries(&job_id, r#"{"retries": 1}"#).await;
        set.ok(200);
        api.until_at(&id, "U").await;
        stop(node).await;
    })
    .await;
}

/// ADR-0084 points 3 and 4: this node leaves alone what only a later version knows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_of_a_later_version_is_an_error_that_says_so() {
    with_api(async |_, api| {
        api.deploy(&duration("P1D")).await;
        let id = api.start(json!({})).await;
        let job = text(&api.waiting(&id).await["id"]);
        let row = "SELECT hashtext(string_agg(j::text || i::text, ''))::bigint
                   FROM job j, process_instance i";
        api.sql("UPDATE process_instance SET required_format = 99")
            .await;
        api.sql("UPDATE job SET compiled_format = 99").await;
        let before = api.number(row).await;
        let cancel = format!("/process-instances/{id}/cancel");
        for refused in [
            api.post(&cancel, &json!({})).await,
            api.set_retries(&job, r#"{"retries": 1}"#).await,
        ] {
            refused.problem(503, "node-cannot-run");
        }
        assert_eq!(api.number(row).await, before);
        api.sql("UPDATE process_instance SET required_format = NULL")
            .await;
        api.post(&cancel, &json!({})).await.ok(200);
        assert_eq!(api.jobs("true").await, 0);
    })
    .await;
}

/// ADR-0084 point 4: what an instance writes has the format that the instance needs, which
/// can be higher than the one of its definition.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jobs_carry_the_format_of_their_instance() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        api.start(json!({})).await;
        assert_eq!(api.jobs("compiled_format < 5").await, 1);
        api.sql("UPDATE process_instance SET required_format = 5")
            .await;
        // The job behind `S` creates the one in front of `A`, which stays.
        api.sql(
            "CREATE FUNCTION wait() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 NEW.suspended = true; RETURN NEW;
             END $$;
             CREATE TRIGGER wait BEFORE INSERT ON job FOR EACH ROW EXECUTE FUNCTION wait()",
        )
        .await;
        let node = worker(config).await;
        api.until_jobs(1, "suspended AND compiled_format = 5").await;
        stop(node).await;
    })
    .await;
}

// ---- Timers that start processes (#197) ----

/// The process `key`, which this timer starts, with `next` behind the start.
fn scheduled(key: &str, timer: &str, next: &str) -> Value {
    let body = format!(
        r#"<bpmn:startEvent id="S">
            <bpmn:extensionElements><camunda:failedJobRetryTimeCycle>R1/PT1S</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>
            <bpmn:timerEventDefinition>{timer}</bpmn:timerEventDefinition>
        </bpmn:startEvent>
        {next}<bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="U"/>"#
    );
    deployment(&document(key, &body))
}

const USER_TASK: &str = r#"<bpmn:userTask id="U"/>"#;

fn cycle(text: &str) -> String {
    format!("<bpmn:timeCycle>{text}</bpmn:timeCycle>")
}

/// The start whose time has come, and the job that carries the cycle.
const START: &str = "kind = 'timer_start' AND repeat IS NULL";
const SCHEDULE: &str = "kind = 'timer_start' AND repeat IS NOT NULL";
const INSTANCES: &str = "SELECT count(*) FROM process_instance";

impl Test {
    /// Deploys `P` with a user task and this cycle, and returns the ID of the definition.
    async fn schedule(&self, text: &str) -> String {
        let body = scheduled("P", &cycle(text), USER_TASK);
        let deployed = self.post("/deployments", &body).await.ok(201);
        common::text(&deployed["definitions"][0]["id"])
    }

    /// The next time of each schedule is now.
    async fn make_due(&self) {
        self.sql(&format!(
            "UPDATE job SET planned_at = date_trunc('milliseconds', now()), due_at = now()
             WHERE {SCHEDULE}"
        ))
        .await;
    }

    /// As if the schedules had begun an hour earlier.
    async fn an_hour_later(&self) {
        self.sql(&format!(
            "UPDATE job SET repeat_from = repeat_from - interval '1 hour',
                 planned_at = planned_at - interval '1 hour', due_at = now() WHERE {SCHEDULE}"
        ))
        .await;
    }

    /// Copies the job of the schedule `count` times as earlier starts without attempts. The
    /// first one is the oldest.
    async fn add_failed_starts(&self, count: i32) {
        self.sql(&format!(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 planned_at, due_at, payload, retries, retry_policy, error_code, last_error)
             SELECT gen_random_uuid(), kind, gen_random_uuid(), definition_id, compiled_format,
                 now() - interval '1 day' + n * interval '1 second', now(), payload, 0,
                 retry_policy, 'execution-failed', 'n' || n
             FROM job, generate_series(1, {count}) n WHERE {SCHEDULE}"
        ))
        .await;
    }

    /// No new instance can be stored until the table `works` is there.
    async fn break_starts(&self) {
        self.sql(
            "CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF to_regclass('works') IS NULL THEN RAISE 'on purpose'; END IF;
                 RETURN NEW;
             END $$;
             CREATE TRIGGER fail BEFORE INSERT ON process_instance FOR EACH ROW
                 EXECUTE FUNCTION fail()",
        )
        .await;
    }
}

/// ENG-2, ENG-20, criterion 1 of #197: the node sleeps until each time, and hears of the
/// deployment.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_process_with_a_timer_can_be_started_by_hand_too() {
    with_api(async |_, api| {
        let definition = api.schedule("R/PT5H").await;
        let path = format!("/process-definitions/{definition}");
        let next = api.get(&path).await.ok(200)["nextStartAt"].clone();
        assert!(next.is_string());
        for body in [
            json!({"definitionKey": "P"}),
            json!({"definitionId": definition}),
        ] {
            api.post("/process-instances", &body).await.ok(201);
        }
        assert_eq!(api.number(INSTANCES).await, 2);
        assert_eq!(api.get(&path).await.ok(200)["nextStartAt"], next);
    })
    .await;
}

/// The node sleeps until each time. It may be late and then leaves a time out, so the end of a
/// cycle is in the next test.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_starts_its_process_again_and_again() {
    with_api(async |config, api| {
        let node = worker(config).await;
        api.schedule("R/PT1S").await;
        until("two have started", async || {
            api.number(INSTANCES).await >= 2
        })
        .await;
        stop(node).await;
        assert_eq!(api.jobs(SCHEDULE).await, 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_cycle_with_a_number_ends() {
    let log = Log::default();
    let _guard = log.keep(tracing::Level::INFO);
    with_api(async |config, api| {
        let definition = api.schedule("R2/PT1H").await;
        let path = format!("/process-definitions/{definition}");
        for round in 1..=2 {
            let before = api.get(&path).await.ok(200);
            assert!(before["nextStartAt"].is_string(), "{before}");
            api.an_hour_later().await;
            let node = worker(config).await;
            until("it has started", async || {
                api.number(INSTANCES).await == round && api.jobs(START).await == 0
            })
            .await;
            stop(node).await;
        }
        assert_eq!(api.jobs("true").await, 0);
        let after = api.get(&path).await.ok(200);
        assert_eq!(after["nextStartAt"], Value::Null);
        assert_eq!(after["removedStarts"], 0);
        assert_eq!(after["key"], "P");
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 2);
    })
    .await;
    let log = log.text();
    let ended = log
        .lines()
        .filter(|line| line.contains("schedule has ended"));
    assert_eq!(ended.count(), 1, "{log}");
}

/// The lists have the order of the IDs, and whoever reads them goes on behind the last one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_instance_of_a_timer_comes_behind_those_that_started_before_it() {
    with_api(async |config, api| {
        api.schedule("R/PT1H").await;
        let body = json!({"definitionKey": "P"});
        let by_hand = api.post("/process-instances", &body).await.ok(201);
        let by_hand = text(&by_hand["id"]);
        api.make_due().await;
        let node = worker(config).await;
        until("it has started", async || api.number(INSTANCES).await == 2).await;
        stop(node).await;
        let list = api.get("/process-instances?order=asc").await.ok(200);
        assert_eq!(text(&list["items"][0]["id"]), by_hand);
        assert_eq!(list["items"].as_array().map(Vec::len), Some(2), "{list}");
    })
    .await;
}

/// Nobody has started the process, and it goes on in a job of its own.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_timer_starts_a_process_with_an_async_boundary_and_an_initiator() {
    with_api(async |config, api| {
        let body = scheduled("P", &cycle("R/PT1H"), USER_TASK)
            .to_string()
            .replace(
                r#"id=\"S\""#,
                r#"id=\"S\" camunda:asyncBefore=\"true\" camunda:initiator=\"who\""#,
            );
        assert!(body.contains("initiator"));
        let body: Value = serde_json::from_str(&body).expect("JSON");
        api.post("/deployments", &body).await.ok(201);
        api.make_due().await;
        api.note_leases().await;
        let node = worker(config).await;
        until("it is at the user task", async || {
            api.number("SELECT count(*) FROM user_task").await == 1
        })
        .await;
        stop(node).await;
        let jobs = "SELECT count(DISTINCT instance) FROM leased";
        assert_eq!(api.number(jobs).await, 2, "the start and the boundary");
        let who = "SELECT count(*) FROM variable WHERE name = 'who'";
        assert_eq!(api.number(who).await, 1);
        assert_eq!(api.jobs("true").await, 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_date_and_a_duration_start_a_process_once() {
    with_api(async |config, api| {
        let node = worker(config).await;
        let timers = [
            ("A", "<bpmn:timeDate>2020-01-01T00:00:00Z</bpmn:timeDate>"),
            ("B", "<bpmn:timeDuration>PT0.3S</bpmn:timeDuration>"),
        ];
        for (key, timer) in timers {
            let body = scheduled(key, timer, USER_TASK);
            api.post("/deployments", &body).await.ok(201);
        }
        until("both have started", async || {
            api.number(INSTANCES).await == 2 && api.jobs("true").await == 0
        })
        .await;
        stop(node).await;
    })
    .await;
}

/// ADR-0077 point 5: the outage has taken the starts 1 to 5 of the cycle.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn after_an_outage_a_process_starts_once_and_then_at_its_next_time() {
    with_api(async |config, api| {
        api.schedule("R/PT1M").await;
        api.sql(
            "UPDATE job SET repeat_from = date_trunc('second', now()) - interval '330 seconds',
                 planned_at = date_trunc('second', now()) - interval '270 seconds',
                 due_at = now() - interval '270 seconds'",
        )
        .await;
        let node = worker(config).await;
        until("it has started", async || {
            api.jobs(START).await == 0 && api.number(INSTANCES).await > 0
        })
        .await;
        stop(node).await;
        assert_eq!(api.number(INSTANCES).await, 1);
        let next = "repeat = 'R/PT1M' AND planned_at = repeat_from + interval '6 minutes'
                    AND due_at = planned_at AND retries = 1";
        assert_eq!(api.jobs(next).await, 1);
        assert_eq!(api.jobs("true").await, 1);
    })
    .await;
}

/// ADR-0077 point 8. Cron and `R` count from the deployment again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_the_latest_version_has_a_schedule() {
    let log = Log::default();
    let _guard = log.keep(tracing::Level::WARN);
    with_api(async |_, api| {
        let first = api.schedule("R/PT1H").await;
        api.add_failed_starts(5).await;
        let other = scheduled("Q", &cycle("0 0 9 * * MON"), USER_TASK);
        api.post("/deployments", &other).await.ok(201);
        assert_eq!(api.jobs(SCHEDULE).await, 2);
        // Two were due, and no server has got to them.
        api.sql("UPDATE job SET retries = 1 WHERE last_error IN ('n1', 'n2')")
            .await;

        let second = api.schedule("R/PT2H").await;
        let of_second = format!("definition_id = '{second}' AND repeat = 'R/PT2H'");
        assert_eq!(api.jobs(&of_second).await, 1);
        let of_first = format!("definition_id = '{first}'");
        assert_eq!(api.jobs(&of_first).await, 0, "nor its failed starts");
        let first = api.get(&format!("/process-definitions/{first}")).await;
        assert_eq!(first.ok(200)["nextStartAt"], Value::Null);

        api.deploy(TASK).await;
        assert_eq!(api.jobs("true").await, 1, "that of the other process");
    })
    .await;
    let log = log.text();
    let removed: Vec<_> = log
        .lines()
        .filter(|line| line.contains("has removed starts of timers"))
        .collect();
    assert_eq!(removed.len(), 1, "{log}");
    assert!(removed[0].contains("failed_starts=3"), "{log}");
    assert!(removed[0].contains("waiting_starts=2"), "{log}");
}

/// A node of an earlier version deploys, and does not know of schedules.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_jobs_of_a_version_that_is_not_the_latest_only_end() {
    for has_cycle in [true, false] {
        with_api(async |config, api| {
            api.schedule("R/PT1H").await;
            if !has_cycle {
                api.sql("UPDATE job SET repeat = NULL, repeat_from = NULL")
                    .await;
            }
            api.sql(
                "INSERT INTO process_definition (id, resource_id, key, version, compiled,
                     compiled_format, deployment_id)
                 SELECT gen_random_uuid(), resource_id, key, version + 1, compiled,
                     compiled_format, deployment_id FROM process_definition;
                 UPDATE job SET due_at = now(), planned_at = now()",
            )
            .await;
            let node = worker(config).await;
            api.until_jobs(0, "true").await;
            stop(node).await;
            assert_eq!(api.number(INSTANCES).await, 0);
        })
        .await;
    }
}

/// Whoever stores an instance finds no later version, whatever happens at the same time.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn deployments_and_starts_on_two_nodes_leave_one_schedule() {
    with_api(async |config, api| {
        api.sql(
            "CREATE TABLE late (id uuid);
             CREATE FUNCTION note_late() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO late SELECT NEW.id FROM process_definition d
                 WHERE d.id = NEW.definition_id AND d.version <
                     (SELECT max(l.version) FROM process_definition l WHERE l.key = d.key);
                 RETURN NEW;
             END $$;
             CREATE TRIGGER note_late BEFORE INSERT ON process_instance FOR EACH ROW
                 EXECUTE FUNCTION note_late()",
        )
        .await;
        let (one, two) = tokio::join!(worker(config), worker(config));
        let body = scheduled("P", &cycle("* * * * * *"), USER_TASK);
        for _ in 0..15 {
            let (a, b) = tokio::join!(
                api.post("/deployments", &body),
                api.post("/deployments", &body)
            );
            a.ok(201);
            b.ok(201);
            assert_eq!(api.jobs(SCHEDULE).await, 1);
            tokio::time::sleep(Duration::from_millis(130)).await;
        }
        let latest = "definition_id = (SELECT id FROM process_definition
                                       ORDER BY version DESC LIMIT 1)";
        let of_latest = format!("SELECT count(*) FROM process_instance WHERE {latest}");
        until("it goes on", async || api.number(&of_latest).await >= 2).await;
        stop(one).await;
        stop(two).await;
        assert_eq!(api.jobs(SCHEDULE).await, 1);
        assert_eq!(api.jobs(&format!("NOT {latest}")).await, 0);
        assert_eq!(api.number("SELECT count(*) FROM late").await, 0);
    })
    .await;
}

/// JOB-2: with two nodes, each repetition starts one instance.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_nodes_start_each_repetition_once() {
    with_api(async |config, api| {
        for key in ["P", "Q", "R"] {
            let body = scheduled(key, &cycle("R3/PT1H"), USER_TASK);
            api.post("/deployments", &body).await.ok(201);
        }
        for round in 1..=3 {
            api.an_hour_later().await;
            let (one, two) = tokio::join!(worker(config), worker(config));
            until("all have started", async || {
                api.number(INSTANCES).await == 3 * round && api.jobs(START).await == 0
            })
            .await;
            stop(one).await;
            stop(two).await;
        }
        assert_eq!(api.jobs("true").await, 0);
        assert_eq!(api.number(INSTANCES).await, 9);
        assert_eq!(api.number("SELECT count(*) FROM user_task").await, 9);
    })
    .await;
}

/// Criterion 7 of #197.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_start_that_fails_does_not_stop_the_schedule_and_can_be_tried_again() {
    with_api(async |config, api| {
        let definition = api.schedule("R/PT1H").await;
        api.break_starts().await;
        api.make_due().await;
        let node = worker(config).await;
        api.until_jobs(1, "retries = 0 AND repeat IS NULL AND lock_owner IS NULL")
            .await;
        let next = format!("{SCHEDULE} AND retries = 1 AND planned_at > now()");
        assert_eq!(api.jobs(&next).await, 1);

        let failed = api.get("/jobs?failed=true").await.ok(200);
        let failed = failed["items"][0].clone();
        assert_eq!(failed["kind"], "timer_start");
        assert_eq!(failed["processInstanceId"], Value::Null);
        assert_eq!(failed["elementId"], "S");
        assert_eq!(failed["definition"]["id"], definition.as_str());
        assert!(failed["dueAt"].is_string() && failed["error"]["code"].is_string());

        // In vain, and then with success. The schedule stays one.
        let job = text(&failed["id"]);
        api.note_attempts().await;
        let set = api.set_retries(&job, r#"{"retries": 2}"#).await.ok(200);
        assert_eq!(set["processInstanceId"], Value::Null);
        until("it has failed again", async || {
            api.number("SELECT count(*) FROM tried WHERE retries = 1")
                .await
                == 1
        })
        .await;
        assert_eq!(api.jobs("kind = 'timer_start'").await, 2);
        api.sql("CREATE TABLE works ()").await;
        api.set_retries(&job, r#"{"retries": 1}"#).await.ok(200);
        until("it has started", async || api.number(INSTANCES).await == 1).await;
        api.until_jobs(1, "true").await;
        assert_eq!(api.jobs(&next).await, 1);
        assert_eq!(api.number(INSTANCES).await, 1);
        api.set_retries(&job, r#"{"retries": 1}"#)
            .await
            .problem(404, "no-such-job");
        stop(node).await;
    })
    .await;
}

/// ADR-0077 point 9.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_schedule_keeps_ten_failed_starts_and_counts_the_others() {
    with_api(async |config, api| {
        let definition = api.schedule("R/PT1H").await;
        api.add_failed_starts(12).await;
        for (round, extra, removed) in [(1, 0, 2), (2, 1, 3), (3, 0, 3)] {
            api.add_failed_starts(extra).await;
            api.make_due().await;
            let node = worker(config).await;
            until("it has started", async || {
                api.number(INSTANCES).await == round
            })
            .await;
            stop(node).await;
            assert_eq!(api.jobs("retries = 0").await, 10, "{round}");
            if round == 1 {
                let oldest = "last_error IN ('n1', 'n2')";
                assert_eq!(api.jobs(oldest).await, 0);
            }
            let path = format!("/process-definitions/{definition}");
            let shown = api.get(&path).await.ok(200);
            assert_eq!(shown["removedStarts"], removed);
        }
    })
    .await;
}

/// Also if the schedule is over, so no repetition comes that could remove one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_last_start_of_a_schedule_that_fails_removes_the_oldest_one() {
    let last_error = [
        ("execution-failed", "SELECT"),
        (
            "lease-lost",
            "UPDATE job SET repeat = NULL, lost_leases = 3, lock_owner = 'x',
                 lock_expires_at = now() WHERE repeat IS NOT NULL",
        ),
    ];
    for (code, change) in last_error {
        with_api(async |config, api| {
            let definition = api.schedule("R1/PT1H").await;
            api.add_failed_starts(10).await;
            api.break_starts().await;
            api.an_hour_later().await;
            api.sql(change).await;
            let node = worker(config).await;
            let removed = "SELECT removed_starts::bigint FROM process_definition";
            until("one is removed", async || api.number(removed).await == 1).await;
            stop(node).await;
            assert_eq!(api.jobs("retries = 0").await, 10, "{code}");
            assert_eq!(api.jobs("last_error = 'n1'").await, 0, "{code}");
            let path = format!("/process-definitions/{definition}");
            assert_eq!(api.get(&path).await.ok(200)["removedStarts"], 1);
        })
        .await;
    }
}

/// Criterion 6 of #197: before, between and after the two steps.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_schedule_goes_on_whenever_a_node_dies() {
    for moment in ["before", "first", "between", "second", "after"] {
        with_api(async |config, api| {
            api.schedule("R/PT1H").await;
            api.make_due().await;
            let (table, event) = match moment {
                "before" => ("process_definition", "TRUNCATE ON job"),
                "first" => (
                    "gate",
                    "UPDATE ON job FOR EACH ROW WHEN (OLD.repeat IS NOT NULL AND NEW.repeat IS NULL)",
                ),
                "between" => ("process_instance", "TRUNCATE ON job"),
                "second" => ("gate", "DELETE ON job FOR EACH ROW"),
                _ => ("gate", "TRUNCATE ON job"),
            };
            api.gate(event).await;
            let holder = api.hold(table).await;
            let node = Node::start(config);
            if moment == "after" {
                until("it has started", async || api.number(INSTANCES).await == 1).await;
            } else {
                until("the node waits", async || api.blocked(table).await == 1).await;
            }
            api.kill(node, holder).await;
            let is_first_done = !matches!(moment, "before" | "first");
            let jobs = match moment {
                "before" | "first" | "after" => 1,
                _ => 2,
            };
            assert_eq!(api.jobs("true").await, jobs, "{moment}");
            let next = format!("{SCHEDULE} AND planned_at > now()");
            assert_eq!(api.jobs(&next).await, i64::from(is_first_done), "{moment}");

            let node = worker(config).await;
            until("it has started", async || {
                api.number(INSTANCES).await == 1 && api.jobs("true").await == 1
            })
            .await;
            stop(node).await;
            assert_eq!(api.jobs(&next).await, 1, "{moment}");
            assert_eq!(api.jobs("retries = 1").await, 1, "{moment}");
            assert_eq!(api.number(INSTANCES).await, 1, "{moment}");
        })
        .await;
    }
}

/// Criteria 6 and 9 of #197.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn lost_leases_stop_a_start_but_not_its_schedule() {
    with_api(async |config, api| {
        api.schedule("R/PT1H").await;
        api.make_due().await;
        let lost = "UPDATE job SET lost_leases = 9, lock_owner = 'x', lock_expires_at = now()";
        api.sql(lost).await;
        let node = worker(config).await;
        until("it has started", async || api.number(INSTANCES).await == 1).await;
        stop(node).await;
        assert_eq!(
            api.jobs(&format!("{SCHEDULE} AND lost_leases = 0")).await,
            1
        );

        // Another one has lost its last lease as it was about to start.
        api.make_due().await;
        api.sql(
            "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
                 planned_at, retries, lost_leases, lock_owner, lock_expires_at)
             SELECT gen_random_uuid(), kind, gen_random_uuid(), definition_id, compiled_format,
                 now() - interval '1 hour', 1, 3, 'x', now() FROM job",
        )
        .await;
        let node = worker(config).await;
        until("the other one has started", async || {
            api.number(INSTANCES).await == 2
        })
        .await;
        stop(node).await;
        assert_eq!(
            api.jobs("retries = 0 AND error_code = 'lease-lost'").await,
            1
        );
        assert_eq!(
            api.jobs(&format!("{SCHEDULE} AND planned_at > now()"))
                .await,
            1
        );
    })
    .await;
}

/// A start that ends with an error has not taken its node down either.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_start_that_fails_by_itself_clears_the_suspicion() {
    with_api(async |config, api| {
        api.schedule("R/PT1H").await;
        api.break_starts().await;
        api.make_due().await;
        api.sql("UPDATE job SET lost_leases = 1").await;
        let node = worker(config).await;
        api.until_jobs(1, "retries = 0 AND repeat IS NULL AND lock_owner IS NULL")
            .await;
        stop(node).await;
        let next = format!("{SCHEDULE} AND planned_at > now()");
        assert_eq!(api.jobs(&next).await, 1);
        assert_eq!(api.jobs(&format!("{next} AND lost_leases = 0")).await, 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_schedule_without_attempts_pauses_until_it_gets_new_ones() {
    with_api(async |config, api| {
        let definition = api.schedule("R/PT1H").await;
        let path = format!("/process-definitions/{definition}");
        let job = "SELECT id::text FROM job";
        let job: String = sqlx::query_scalar(job)
            .fetch_one(&api.pool)
            .await
            .expect("the job of the schedule");
        api.set_retries(&job, r#"{"retries": 0}"#).await.ok(200);
        assert_eq!(api.get(&path).await.ok(200)["nextStartAt"], Value::Null);

        // The job of another process shows that the node has looked.
        let other = scheduled("Other", &cycle("R/PT1H"), USER_TASK);
        api.post("/deployments", &other).await.ok(201);
        api.make_due().await;
        let node = worker(config).await;
        until("the other one has started", async || {
            api.number(INSTANCES).await == 1
        })
        .await;
        api.until_jobs(1, &format!("{SCHEDULE} AND retries = 0"))
            .await;

        api.set_retries(&job, r#"{"retries": 1}"#).await.ok(200);
        until("it goes on", async || api.number(INSTANCES).await == 2).await;
        stop(node).await;
        assert!(api.get(&path).await.ok(200)["nextStartAt"].is_string());
    })
    .await;
}

/// ADR-0077 point 8: the schedule does not need the definition.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_schedule_goes_on_if_no_node_can_load_its_definition() {
    with_api(async |config, api| {
        api.schedule("R/PT1H").await;
        api.sql("UPDATE process_definition SET compiled = '?'")
            .await;
        api.make_due().await;
        let node = worker(config).await;
        api.until_jobs(1, &format!("{START} AND unusable_since IS NOT NULL"))
            .await;
        assert_eq!(
            api.jobs(&format!("{SCHEDULE} AND planned_at > now()"))
                .await,
            1
        );
        stop(node).await;
        // For more than a day.
        api.make_due().await;
        api.sql("UPDATE job SET unusable_since = now() - interval '25 hours', due_at = now()")
            .await;
        let node = worker(config).await;
        api.until_jobs(2, &format!("{START} AND retries = 0")).await;
        stop(node).await;
        let next = format!("{SCHEDULE} AND planned_at > now() AND retries = 1");
        assert_eq!(api.jobs(&next).await, 1);
        assert_eq!(api.number(INSTANCES).await, 0);
    })
    .await;
}

/// Nobody has written such a job, but it must not be lost without a word.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_damaged_schedule_is_a_failed_job_until_the_next_deployment() {
    for damage in [
        "repeat = 'x'",
        "repeat_from = NULL",
        "payload = '[]'",
        "definition_id = NULL",
    ] {
        with_api(async |config, api| {
            api.schedule("R/PT1H").await;
            api.make_due().await;
            api.sql(&format!("UPDATE job SET {damage}")).await;
            let node = worker(config).await;
            api.until_jobs(1, "retries = 0 AND error_code = 'schedule-damaged'")
                .await;
            stop(node).await;
            let listed = api.get("/jobs").await.ok(200);
            assert_eq!(
                listed["items"].as_array().map(Vec::len),
                Some(1),
                "{damage}"
            );
            assert_eq!(api.number(INSTANCES).await, 0);
            api.schedule("R/PT1H").await;
            let good = format!("{SCHEDULE} AND planned_at > now() AND retries = 1");
            assert_eq!(api.jobs(&good).await, 1, "{damage}");
        })
        .await;
    }
}

/// Criterion 8 of #197: a page has at most 100 places.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn failed_starts_are_no_failed_instances() {
    with_api(async |config, api| {
        api.schedule("R/PT1H").await;
        api.add_failed_starts(250).await;
        api.post(
            "/deployments",
            &deployment(&document("F", &choice("R1/PT1S"))),
        )
        .await
        .ok(201);
        let mut ids = Vec::new();
        for _ in 0..3 {
            let body = json!({"definitionKey": "F", "variables": number(0)});
            let started = api.post("/process-instances", &body).await.ok(201);
            ids.push(text(&started["id"]));
        }
        let node = worker(config).await;
        api.until_jobs(3, "kind = 'async' AND retries = 0").await;
        stop(node).await;
        for order in ["asc", "desc"] {
            let path = format!("/process-instances?failed=true&limit=100&order={order}");
            let page = api.get(&path).await.ok(200);
            let items = page["items"].as_array().expect("a list");
            let mut found: Vec<_> = items.iter().map(|item| text(&item["id"])).collect();
            found.sort();
            assert_eq!(found, ids, "{order}");
            assert!(page.get("next").is_none(), "{page}");
        }
        let jobs = api.get("/jobs?failed=true&limit=100").await.ok(200);
        assert_eq!(jobs["items"].as_array().map(Vec::len), Some(100));
        assert!(jobs["next"].is_string());
    })
    .await;
}

/// Criterion 9 of #197: the first look takes all of them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn schedules_and_other_jobs_run_next_to_each_other() {
    with_api(async |config, api| {
        api.deploy(TASK).await;
        for _ in 0..2 {
            api.start(json!({})).await;
        }
        for key in ["A", "B"] {
            let body = scheduled(key, &cycle("R/PT1H"), USER_TASK);
            api.post("/deployments", &body).await.ok(201);
        }
        api.make_due().await;
        api.note_leases().await;
        let node = Engine::start(settings(config, Some(4)))
            .await
            .expect("a node");
        until("all have come to the user task", async || {
            api.number("SELECT count(*) FROM user_task").await == 4
        })
        .await;
        stop(node).await;
        // The first four leases, before the jobs that came later.
        let first = "SELECT count(DISTINCT instance) FROM leased WHERE n <= 4";
        assert_eq!(api.number(first).await, 4);
        assert_eq!(api.jobs(SCHEDULE).await, 2);
        assert_eq!(api.jobs("true").await, 2);
    })
    .await;
}
