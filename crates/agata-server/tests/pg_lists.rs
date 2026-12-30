//! The lists of the REST API (API-2, ADR-0068 point 3).

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use agata_engine::EngineConfig;
use agata_engine::runtime::CommandOptions;
use agata_engine::services::{Caller, LockChange};
use agata_server::http::limits::Limits;
use agata_store_pg::StoreConfig;
use common::database::with_schema;
use common::*;
use serde_json::{Value, json};
use sqlx::Connection;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpSocket;

/// One path for each kind of element that waits: a user task `U` for `ann`, one `N` for
/// nobody, an external task `W`, a job at `A`, and a join that misses the others.
const ALL_KINDS: &str = r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="G"/>
    <bpmn:userTask id="U" name="Check" camunda:assignee="ann"/><bpmn:userTask id="N"/>
    <bpmn:userTask id="C" camunda:candidateGroups="sales"/>
    <bpmn:serviceTask id="W" camunda:type="external" camunda:topic="mail"/>
    <bpmn:task id="A" camunda:asyncBefore="true"/>
    <bpmn:parallelGateway id="J"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="s" sourceRef="S" targetRef="G"/>
    <bpmn:sequenceFlow id="g1" sourceRef="G" targetRef="U"/>
    <bpmn:sequenceFlow id="g2" sourceRef="G" targetRef="N"/>
    <bpmn:sequenceFlow id="g3" sourceRef="G" targetRef="W"/>
    <bpmn:sequenceFlow id="g4" sourceRef="G" targetRef="A"/>
    <bpmn:sequenceFlow id="g5" sourceRef="G" targetRef="C"/>
    <bpmn:sequenceFlow id="g6" sourceRef="G" targetRef="J"/>
    <bpmn:sequenceFlow id="j1" sourceRef="U" targetRef="J"/>
    <bpmn:sequenceFlow id="j2" sourceRef="N" targetRef="J"/>
    <bpmn:sequenceFlow id="j3" sourceRef="W" targetRef="J"/>
    <bpmn:sequenceFlow id="j4" sourceRef="A" targetRef="J"/>
    <bpmn:sequenceFlow id="j5" sourceRef="C" targetRef="J"/>
    <bpmn:sequenceFlow id="e" sourceRef="J" targetRef="E"/>"#;

const TASK: &str = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" name="Check"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="T"/>
    <bpmn:sequenceFlow id="f2" sourceRef="T" targetRef="E"/>"#;

const WORK: &str = r#"<bpmn:startEvent id="S"/>
    <bpmn:serviceTask id="W" camunda:type="external" camunda:topic="mail"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="W"/>
    <bpmn:sequenceFlow id="f2" sourceRef="W" targetRef="E"/>"#;

/// The join gets one of two paths, so it never goes on.
const STUCK: &str = r#"<bpmn:startEvent id="S"/><bpmn:exclusiveGateway id="X" default="a"/>
    <bpmn:parallelGateway id="J"/><bpmn:endEvent id="E"/>
    <bpmn:sequenceFlow id="s" sourceRef="S" targetRef="X"/>
    <bpmn:sequenceFlow id="a" sourceRef="X" targetRef="J"/>
    <bpmn:sequenceFlow id="b" sourceRef="X" targetRef="J"><bpmn:conditionExpression>=false</bpmn:conditionExpression></bpmn:sequenceFlow>
    <bpmn:sequenceFlow id="e" sourceRef="J" targetRef="E"/>"#;

const LISTS: [&str; 4] = [
    "/process-instances",
    "/user-tasks",
    "/external-tasks",
    "/jobs",
];

fn ids(page: &Value) -> Vec<String> {
    let items = page["items"].as_array().expect("a list");
    items.iter().map(|item| text(&item["id"])).collect()
}

fn with(path: &str, more: &str) -> String {
    let mark = if path.contains('?') { '&' } else { '?' };
    format!("{path}{mark}{more}")
}

impl Test {
    async fn list(&self, path: &str) -> Vec<Value> {
        let page = self.get(path).await.ok(200);
        assert_eq!(page.get("next"), None, "{path}");
        page["items"].as_array().expect("a list").clone()
    }

    /// The IDs of all pages of this size.
    async fn pages(&self, path: &str, limit: usize) -> Vec<String> {
        let (mut all, mut after) = (Vec::new(), String::new());
        loop {
            let page = with(path, &format!("limit={limit}{after}"));
            let page = self.get(&page).await.ok(200);
            all.append(&mut ids(&page));
            match page.get("next") {
                Some(next) => after = format!("&after={}", text(next)),
                None => return all,
            }
        }
    }

    async fn deploy_as(&self, key: &str, body: &str) -> String {
        let body = deployment(&document(key, body));
        text(&self.post("/deployments", &body).await.ok(201)["definitions"][0]["id"])
    }

    async fn start_as(&self, key: &str, business_key: Option<&str>) -> String {
        let secret = json!({"secret": {"value": SECRET}});
        let body = json!({"definitionKey": key, "businessKey": business_key, "variables": secret});
        let started = self.post("/process-instances", &body).await.ok(201);
        text(&started["id"])
    }

    async fn put(&self, path: &str, body: &str) -> Answer {
        let request = request("PUT", &format!("/api/v1{path}"), "", body);
        raw(self.address, request.as_bytes()).await
    }

    /// Lets the user tasks of an instance end, and so also an instance of [`TASK`].
    async fn complete(&self, instance: &str) {
        for waiting in self.instance(instance).await["waiting"]
            .as_array()
            .expect("a list")
        {
            let path = format!("/user-tasks/{}/complete", text(&waiting["id"]));
            self.post_text(&path, "").await.ok(200);
        }
    }

    async fn cancel(&self, instance: &str) {
        let path = format!("/process-instances/{instance}/cancel");
        self.post_text(&path, "").await.ok(200);
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn instances_are_found_by_what_has_become_of_them() {
    with_server(async |test| {
        let old = test.deploy_as("task", TASK).await;
        let first = test.start_as("task", Some("order 1")).await;
        let new = test.deploy_as("task", TASK).await;
        test.deploy_as("work", WORK).await;
        test.deploy_as("stuck", STUCK).await;
        let ended = test.start_as("task", Some("order 1")).await;
        let canceled = test.start_as("task", Some("order 1")).await;
        let other = test.start_as("task", Some("order 2")).await;
        let failed = test.start_as("work", None).await;
        let works = test.start_as("work", None).await;
        let stuck = test.start_as("stuck", None).await;
        test.complete(&ended).await;
        test.cancel(&canceled).await;
        test.sql(&format!(
            "UPDATE external_task SET retries = CASE WHEN process_instance_id = '{failed}'
             THEN 0 ELSE 1 END"
        ))
        .await;

        let all = [&first, &ended, &canceled, &other, &failed, &works, &stuck];
        for (query, expected) in [
            ("", &all[..]),
            ("state=active", &[&first, &other, &failed, &works, &stuck]),
            ("state=completed", &[&ended]),
            ("state=terminated", &[&canceled]),
            ("failed=true", &[&failed]),
            ("stuck=true", &[&stuck]),
            ("definitionKey=task", &[&first, &ended, &canceled, &other]),
            ("definitionKey=task&state=active", &[&first, &other]),
            ("definitionKey=task&state=terminated", &[&canceled]),
            ("definitionKey=nobody", &[]),
            (&format!("definitionId={old}"), &[&first]),
            (&format!("definitionId={new}"), &[&ended, &canceled, &other]),
            (&format!("definitionId={new}&state=completed"), &[&ended]),
            (&format!("definitionId={NOBODY}"), &[]),
            ("businessKey=order%201", &[&first, &ended, &canceled]),
            ("businessKey=order%201&state=active", &[&first]),
            ("businessKey=order%201&state=completed", &[&ended]),
            ("businessKey=order", &[]),
        ] {
            let mut expected: Vec<_> = expected.iter().map(|id| (*id).clone()).collect();
            for limit in [1, 2, 100] {
                let path = with("/process-instances?order=asc", query);
                assert_eq!(
                    test.pages(&path, limit).await,
                    expected,
                    "{query} by {limit}"
                );
            }
            expected.reverse();
            for limit in [1, 2, 100] {
                let path = with("/process-instances", query);
                assert_eq!(
                    test.pages(&path, limit).await,
                    expected,
                    "{query} by {limit}"
                );
            }
        }

        // Every field is as in the single instance, without what it waits for.
        for item in test.list("/process-instances").await {
            let mut single = test.instance(&text(&item["id"])).await;
            let single = single.as_object_mut().expect("an object");
            single.remove("waiting");
            single.remove("moreWaiting");
            assert_eq!(&item, &json!(single));
        }

        // An instance is failed once, however many tasks and jobs of it have failed.
        test.deploy_as("all", ALL_KINDS).await;
        let both = test.start_as("all", None).await;
        until("the job is done", async || {
            test.list("/jobs").await.is_empty()
        })
        .await;
        let again = test.start_as("all", None).await;
        until("both jobs are done", async || {
            test.list("/jobs").await.is_empty()
        })
        .await;
        test.sql(
            "UPDATE external_task SET retries = 0 WHERE element_id = 'W';
             INSERT INTO job (id, kind, process_instance_id, retries)
             SELECT gen_random_uuid(), 'other', process_instance_id, 0 FROM external_task,
                 generate_series(1, 3)",
        )
        .await;
        let expected = [&again, &both, &works, &failed].map(String::clone);
        for limit in [1, 3, 4] {
            let failed = test.pages("/process-instances?failed=true", limit).await;
            assert_eq!(failed, expected);
        }
    })
    .await;
}

/// Tasks and jobs of the same moment, and what is shown of them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn tasks_and_jobs_are_found_by_what_they_need() {
    with_server(async |test| {
        test.deploy_as("all", ALL_KINDS).await;
        // The job stays, because no node knows this kind.
        test.sql(
            "ALTER TABLE job ADD COLUMN real_kind text;
             CREATE FUNCTION stop() RETURNS trigger LANGUAGE plpgsql AS
                 'BEGIN NEW.kind = ''later''; RETURN NEW; END';
             CREATE TRIGGER stop BEFORE INSERT ON job FOR EACH ROW EXECUTE FUNCTION stop()",
        )
        .await;
        let one = test.start_as("all", Some("order 1")).await;
        let two = test.start_as("all", None).await;
        let waiting = test.instance(&one).await["waiting"].clone();
        let waiting = waiting.as_array().expect("a list");
        let id_of = |element: &str| {
            let found = waiting.iter().find(|w| w["elementId"] == element);
            text(&found.expect("it waits")["id"])
        };

        // Every element that waits is in the list for what it waits for, except a join.
        let of_one = format!("processInstanceId={one}");
        let mut listed = BTreeSet::new();
        for (list, waits_for) in [
            ("/user-tasks", "user"),
            ("/external-tasks", "worker"),
            ("/jobs", "job"),
        ] {
            for item in test.list(&with(list, &of_one)).await {
                assert_eq!(item["processInstanceId"], json!(one));
                assert_eq!(item["definition"]["key"], "all");
                let found = waiting.iter().find(|w| w["id"] == item["id"]);
                let found = found.expect("it waits");
                assert_eq!(found["waitsFor"], waits_for);
                assert_eq!(found["elementId"], item["elementId"]);
                listed.insert(text(&item["elementId"]));
            }
        }
        assert_eq!(listed, ["A", "C", "N", "U", "W"].map(str::to_owned).into());

        let elements = async |path: &str| -> Vec<String> {
            let items = test.list(path).await;
            items.iter().map(|item| text(&item["elementId"])).collect()
        };
        assert_eq!(elements("/user-tasks?unassigned=true").await, ["N", "N"]);
        assert_eq!(elements("/user-tasks?assignee=ann").await, ["U", "U"]);
        assert!(elements("/user-tasks?assignee=bob").await.is_empty());
        assert_eq!(test.list("/user-tasks").await.len(), 6);
        for item in test.list("/user-tasks").await {
            let path = format!("/user-tasks/{}", text(&item["id"]));
            assert_eq!(item, test.get(&path).await.ok(200));
        }

        assert!(test.list("/external-tasks?failed=true").await.is_empty());
        assert!(test.list("/jobs?failed=true").await.is_empty());
        let (task, job) = (id_of("W"), id_of("A"));
        test.sql(&format!(
            "UPDATE external_task SET retries = 0, worker_id = 'w', error_message = 'no paper'
             WHERE id = '{task}';
             UPDATE job SET retries = 0, error_code = 'execution-failed', last_error = 'why'
             WHERE id = '{job}'"
        ))
        .await;
        for (path, expected) in [
            ("/external-tasks?failed=true", &task),
            ("/external-tasks?failed=true&topic=mail", &task),
            (&format!("/external-tasks?failed=true&{of_one}"), &task),
            ("/jobs?failed=true", &job),
            (&format!("/jobs?failed=true&{of_one}"), &job),
        ] {
            assert_eq!(
                ids(&test.get(path).await.ok(200)),
                std::slice::from_ref(expected),
                "{path}"
            );
        }
        let of_two = format!("processInstanceId={two}");
        for path in [
            "/external-tasks?failed=true&topic=fax",
            &format!("/external-tasks?failed=true&{of_two}"),
            &format!("/jobs?failed=true&{of_two}"),
        ] {
            assert!(test.list(path).await.is_empty(), "{path}");
        }
        let failed = &test.list("/external-tasks?failed=true").await[0];
        assert!(text(&failed["createdAt"]).ends_with('Z'));
        for (field, expected) in [
            ("topic", json!("mail")),
            ("businessKey", json!("order 1")),
            ("priority", json!(0)),
            ("retries", json!(0)),
            ("workerId", json!("w")),
            ("lockExpiresAt", Value::Null),
            ("errorMessage", json!("no paper")),
            ("notSet", json!([])),
        ] {
            assert_eq!(failed[field], expected, "{field}");
        }
        let failed = &test.list("/jobs?failed=true").await[0];
        let mut of_instance = waiting.iter().find(|w| w["id"] == json!(job)).cloned();
        of_instance.as_mut().expect("the job")["job"] = json!({
            "retries": 0, "priority": 0, "nextAttemptAt": null,
            "error": {"code": "execution-failed", "message": "why"},
        });
        for field in ["retries", "priority", "nextAttemptAt", "error"] {
            let expected = &of_instance.as_ref().expect("the job")["job"][field];
            assert_eq!(&failed[field], expected, "{field}");
        }

        // No list has a value of a variable.
        for list in LISTS {
            let answer = test.get(list).await;
            assert_eq!(answer.status, 200);
            assert!(!answer.body.contains(SECRET), "{answer:?}");
        }
    })
    .await;
}

/// While pages are read, instances start, end and are canceled, and so their tasks and jobs
/// come and go. All of them say that they were created at the same moment.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn pages_have_everything_once_while_entries_come_and_go() {
    with_server(async |test| {
        test.deploy_as("all", ALL_KINDS).await;
        test.deploy_as("task", TASK).await;
        test.sql(
            "CREATE FUNCTION same() RETURNS trigger LANGUAGE plpgsql AS
                 'BEGIN NEW.created_at = ''2026-01-01Z''; RETURN NEW; END';
             CREATE FUNCTION started() RETURNS trigger LANGUAGE plpgsql AS
                 'BEGIN NEW.started_at = ''2026-01-01Z''; RETURN NEW; END';
             CREATE FUNCTION later() RETURNS trigger LANGUAGE plpgsql AS
                 'BEGIN NEW.kind = ''later''; NEW.created_at = ''2026-01-01Z'';
                  RETURN NEW; END';
             CREATE TRIGGER same BEFORE INSERT ON user_task
                 FOR EACH ROW EXECUTE FUNCTION same();
             CREATE TRIGGER same BEFORE INSERT ON external_task
                 FOR EACH ROW EXECUTE FUNCTION same();
             CREATE TRIGGER later BEFORE INSERT ON job FOR EACH ROW EXECUTE FUNCTION later();
             CREATE TRIGGER started BEFORE INSERT ON process_instance
                 FOR EACH ROW EXECUTE FUNCTION started()",
        )
        .await;
        for list in LISTS {
            for order in ["asc", "desc"] {
                let (mut stay, mut go) = (Vec::new(), Vec::new());
                for _ in 0..6 {
                    stay.push(test.start_as("all", None).await);
                    go.push(test.start_as("all", None).await);
                }
                // An instance that ends stays in the list of instances.
                let ends = test.start_as("task", None).await;
                let path = format!("{list}?order={order}");
                let there: BTreeSet<_> = test.pages(&path, 100).await.into_iter().collect();
                let (mut seen, mut after) = (Vec::new(), String::new());
                let mut started = 0;
                loop {
                    let page = format!("{path}&limit=3{after}");
                    let page = test.get(&page).await.ok(200);
                    seen.append(&mut ids(&page));
                    let Some(next) = page.get("next") else { break };
                    after = format!("&after={}", text(next));
                    if let Some(instance) = go.pop() {
                        test.cancel(&instance).await;
                    }
                    if started == 1 {
                        test.complete(&ends).await;
                    }
                    if started < 5 {
                        started += 1;
                        test.start_as("all", None).await;
                    }
                }
                let once: BTreeSet<_> = seen.iter().cloned().collect();
                assert_eq!(once.len(), seen.len(), "{path}: none twice");
                let mut sorted = seen.clone();
                sorted.sort_unstable();
                if order == "desc" {
                    sorted.reverse();
                }
                assert_eq!(seen, sorted, "{path}: in order");
                let now: BTreeSet<_> = test.pages(&path, 100).await.into_iter().collect();
                let lost = there.intersection(&now).filter(|id| !once.contains(*id));
                let lost: Vec<_> = lost.collect();
                assert!(lost.is_empty(), "{path}: {lost:?} were there all the time");
                assert!(there.intersection(&now).count() >= 6, "{path}");
                for instance in stay.into_iter().chain(go) {
                    test.cancel(&instance).await;
                }
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_cursor_belongs_to_its_list_order_and_filters() {
    with_server(async |test| {
        test.deploy_as("task", TASK).await;
        for _ in 0..3 {
            test.start_as("task", Some(SECRET)).await;
        }
        let path = format!("/process-instances?limit=1&businessKey={SECRET}");
        let next = text(&test.get(&path).await.ok(200)["next"]);
        assert!(!next.contains(SECRET));
        assert!(next.bytes().all(|b| b.is_ascii_alphanumeric()), "{next}");
        // Another size of the page is allowed.
        let rest = format!("/process-instances?limit=2&businessKey={SECRET}&after={next}");
        assert_eq!(ids(&test.get(&rest).await.ok(200)).len(), 2);

        let mut wrong: Vec<String> = [
            "/process-instances?businessKey=other",
            "/process-instances",
            "/process-instances?definitionKey=task",
            &format!("/process-instances?businessKey={SECRET}&order=asc"),
            &format!("/process-instances?businessKey={SECRET}&state=active"),
            "/user-tasks",
            "/external-tasks",
            "/jobs",
        ]
        .iter()
        .map(|path| with(path, &format!("after={next}")))
        .collect();
        let mut old = next.clone();
        // The first two digits are the version.
        old.replace_range(..2, "00");
        let mut end = next.clone();
        end.truncate(next.len() - 2);
        for after in [
            "",
            "0",
            SECRET,
            "ä",
            "%00",
            NOBODY,
            &old,
            &end,
            &format!("{next}00"),
            &next.to_uppercase(),
            &format!("+{}", &next[1..]),
        ] {
            let after = after.replace('+', "%2B").replace('ä', "%C3%A4");
            wrong.push(format!("{path}&after={after}"));
        }
        for path in wrong {
            let problem = test.get(&path).await.problem(400, "invalid-cursor");
            assert!(!problem.to_string().contains(&next), "{path}");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn only_filters_that_an_index_can_answer_are_allowed() {
    with_server(async |test| {
        let id = NOBODY;
        for (path, name) in [
            ("/process-instances?failed=true&stuck=true".into(), "stuck"),
            (
                "/process-instances?failed=true&state=active".into(),
                "state",
            ),
            (
                "/process-instances?stuck=true&definitionKey=a".into(),
                "definitionKey",
            ),
            (
                "/process-instances?businessKey=a&definitionKey=a".into(),
                "businessKey",
            ),
            (
                format!("/process-instances?definitionId={id}&definitionKey=a"),
                "definitionKey",
            ),
            (
                format!("/user-tasks?assignee=a&processInstanceId={id}"),
                "assignee",
            ),
            (
                "/user-tasks?assignee=a&unassigned=true".into(),
                "unassigned",
            ),
            (
                format!("/external-tasks?failed=true&topic=a&processInstanceId={id}"),
                "topic",
            ),
            ("/external-tasks?topic=a".into(), "failed"),
        ] {
            let problem = test.get(&path).await.problem(400, "filters-not-supported");
            assert!(text(&problem["detail"]).contains(name), "{path}: {problem}");
        }
        let long = "a".repeat(1_025);
        for query in [
            "limit=0",
            "limit=101",
            "limit=-1",
            "limit=1&limit=2",
            "order=newest",
            "failed=false",
            "failed=",
            "unknown=1",
            "processInstanceId=1",
        ] {
            for list in LISTS {
                test.get(&format!("{list}?{query}"))
                    .await
                    .problem(400, "malformed-request");
            }
        }
        for path in [
            "/process-instances?state=ended".into(),
            "/process-instances?stuck=false".into(),
            "/process-instances?definitionId=1".into(),
            "/process-instances?businessKey=".into(),
            "/process-instances?businessKey=a%00".into(),
            format!("/process-instances?businessKey={long}"),
            format!("/process-instances?definitionKey={long}"),
            "/user-tasks?unassigned=false".into(),
            format!("/user-tasks?assignee={long}"),
            "/user-tasks?assignee=%00".into(),
            format!("/external-tasks?failed=true&topic={long}"),
        ] {
            let answer = test.get(&path).await;
            let problem = answer.problem(400, "malformed-request");
            assert!(problem.to_string().len() < 500, "{problem}");
        }
    })
    .await;
}

/// A damaged row is left out, and the pages go on behind it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_damaged_row_does_not_hide_others() {
    with_server(async |test| {
        test.deploy_as("all", ALL_KINDS).await;
        test.sql(
            "CREATE FUNCTION stop() RETURNS trigger LANGUAGE plpgsql AS
                 'BEGIN NEW.kind = ''later''; RETURN NEW; END';
             CREATE TRIGGER stop BEFORE INSERT ON job FOR EACH ROW EXECUTE FUNCTION stop()",
        )
        .await;
        let mut instances = Vec::new();
        for _ in 0..3 {
            instances.push(test.start_as("all", None).await);
        }
        let middle = &instances[1];
        let whole = [
            test.pages("/user-tasks", 1).await.len(),
            test.pages("/external-tasks", 1).await.len(),
            test.pages("/jobs", 1).await.len(),
        ];
        assert_eq!(whole, [9, 3, 3]);
        test.sql(&format!(
            "UPDATE user_task SET not_set = '{{NULL}}' WHERE process_instance_id = '{middle}';
             UPDATE external_task SET not_set = '{{NULL}}', definition_id = '{NOBODY}'
             WHERE process_instance_id = '{middle}';
             UPDATE job SET definition_id = '{NOBODY}', element_instance_id = NULL
             WHERE process_instance_id = '{middle}'"
        ))
        .await;
        for limit in [1, 2, 100] {
            assert_eq!(test.pages("/user-tasks", limit).await.len(), 6);
            assert_eq!(test.pages("/external-tasks", limit).await.len(), 2);
            // A job can be without a definition and an element.
            assert_eq!(test.pages("/jobs", limit).await.len(), 3);
        }
        let jobs = test
            .list(&format!("/jobs?processInstanceId={middle}"))
            .await;
        assert_eq!(jobs[0]["definition"], Value::Null);
        assert_eq!(jobs[0]["elementId"], Value::Null);
        // A time that is none.
        test.sql(&format!(
            "UPDATE job SET created_at = 'infinity' WHERE process_instance_id = '{middle}';
             UPDATE process_instance SET started_at = 'infinity' WHERE id = '{middle}'"
        ))
        .await;
        for limit in [1, 2, 100] {
            for (list, expected) in [("/jobs", 2), ("/process-instances", 2)] {
                assert_eq!(test.pages(list, limit).await.len(), expected, "{list}");
            }
        }
        // A page can be empty and still have a next one.
        let page = test.get("/external-tasks?limit=1").await.ok(200);
        let next = format!("/external-tasks?limit=1&after={}", text(&page["next"]));
        let page = test.get(&next).await.ok(200);
        assert_eq!(page["items"], json!([]));
        assert!(page["next"].is_string());
    })
    .await;
}

/// Tasks with many candidates come in pages that end early.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_page_of_tasks_ends_before_it_gets_too_large() {
    with_server(async |test| {
        test.deploy_as("task", TASK).await;
        for _ in 0..6 {
            test.start_as("task", None).await;
        }
        // 600 KB for each task, but the oldest has 2 MB alone.
        test.sql(
            "UPDATE user_task SET candidate_users =
                 ARRAY(SELECT lpad(n::text, 1000, 'u') FROM generate_series(1, 600) n);
             UPDATE user_task SET candidate_groups =
                 ARRAY(SELECT lpad(n::text, 1000, 'g') FROM generate_series(1, 1400) n)
             WHERE id = (SELECT min(id::text)::uuid FROM user_task)",
        )
        .await;
        for order in ["asc", "desc"] {
            let path = format!("/user-tasks?order={order}");
            let page = test.get(&path).await.ok(200);
            assert_eq!(ids(&page).len(), 1, "{order}");
            let expected = if order == "asc" { 1_400 } else { 0 };
            let task = &page["items"][0];
            assert_eq!(task["candidateUsers"].as_array().expect("users").len(), 600);
            let groups = task["candidateGroups"].as_array().expect("groups");
            assert_eq!(groups.len(), expected);
            let all: BTreeSet<_> = test.pages(&path, 100).await.into_iter().collect();
            assert_eq!(all.len(), 6);
        }
    })
    .await;
}

/// The lists of one client run one after another, so others can read, too. A list that
/// takes too long ends, also in PostgreSQL.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn one_client_cannot_take_all_places_for_reading() {
    let limits = Limits {
        // The others have waited that long when the first list ends.
        wait: Duration::from_secs(60),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy_as("task", TASK).await;
        let instance = test.start_as("task", None).await;
        let mut holder = test.pool.acquire().await.expect("a connection");
        let mut held = holder.begin().await.expect("a transaction");
        sqlx::raw_sql("LOCK TABLE user_task IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *held)
            .await
            .expect("locked");
        let waiting = async || -> i64 {
            sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
                 WHERE NOT l.granted AND c.relname = 'user_task'
                     AND c.relnamespace = current_schema()::regnamespace",
            )
            .fetch_one(&test.pool)
            .await
            .expect("a number")
        };
        let list = request("GET", "/api/v1/user-tasks", "", "");
        let mut clients = Vec::new();
        for _ in 0..6 {
            let mut client = tokio::net::TcpStream::connect(test.address)
                .await
                .expect("a connection");
            client.write_all(list.as_bytes()).await.expect("sent");
            clients.push(client);
        }
        until("a list waits", async || waiting().await == 1).await;
        // Another client reads meanwhile.
        for _ in 0..5 {
            let socket = TcpSocket::new_v4().expect("a socket");
            socket
                .bind("127.0.0.2:0".parse().expect("an address"))
                .expect("an address");
            let mut other = socket.connect(test.address).await.expect("a connection");
            let read = format!("/api/v1/process-instances/{instance}/variables");
            let read = request("GET", &read, "", "");
            other.write_all(read.as_bytes()).await.expect("sent");
            let mut answer = String::new();
            other.read_to_string(&mut answer).await.expect("an answer");
            assert_eq!(parse(&answer).status, 200);
            assert_eq!(waiting().await, 1, "one list at a time");
        }
        // The first one gives up in time. PostgreSQL ends its statement, too.
        let mut first = String::new();
        clients[0]
            .read_to_string(&mut first)
            .await
            .expect("an answer");
        parse(&first).problem(503, "busy");
        until("the next one waits", async || waiting().await == 1).await;
        held.rollback().await.expect("free");
        for mut client in clients.into_iter().skip(1) {
            let mut answer = String::new();
            client.read_to_string(&mut answer).await.expect("an answer");
            assert_eq!(ids(&parse(&answer).ok(200)).len(), 1);
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn new_retries_bring_a_failed_task_back_to_the_workers() {
    // The node looks for tasks by itself only once an hour.
    with_node(
        |node| node.poll_interval = Duration::from_secs(3600),
        async |test| {
            until("the node listens", async || {
                test.engine.services().is_listening()
            })
            .await;
            test.deploy_as("work", WORK).await;
            let instance = test.start_as("work", None).await;
            let fetch = |worker: &str, wait: u64| {
                json!({"workerId": worker, "waitTimeout": wait,
                   "topics": [{"topic": "mail", "lockDuration": 600_000}]})
            };
            let fetched = test
                .post("/external-tasks/fetch-and-lock", &fetch("a", 0))
                .await;
            let task = text(&fetched.ok(200)["tasks"][0]["id"]);
            let retries = format!("/external-tasks/{task}/retries");

            // A worker that has the task keeps it.
            let changed = test.put(&retries, r#"{"retries": 5}"#).await.ok(200);
            assert_eq!(changed["processInstanceId"], json!(instance));
            assert_eq!(changed["retries"], 5);
            assert!(changed["lockExpiresAt"].is_string());
            let failure = json!({"workerId": "a", "retries": 0, "errorMessage": "no paper"});
            test.post(&format!("/external-tasks/{task}/failure"), &failure)
                .await
                .ok(200);
            assert_eq!(test.list("/external-tasks?failed=true").await.len(), 1);

            // Another worker waits for it.
            let body = fetch("b", 50_000);
            let waits = test.post("/external-tasks/fetch-and-lock", &body);
            let services = test.engine.services();
            let sets = async {
                until("a request waits", async || services.waiting_requests() == 1).await;
                let changed = test.put(&retries, r#"{"retries": 3}"#).await.ok(200);
                assert_eq!(changed["lockExpiresAt"], Value::Null);
            };
            let (fetched, ()) = tokio::join!(waits, sets);
            // Without being woken, it would have no task at the end of its time.
            let fetched = fetched.ok(200);
            assert_eq!(fetched["tasks"][0]["id"], json!(task));
            assert_eq!(fetched["tasks"][0]["retries"], 3);
            assert_eq!(fetched["tasks"][0]["errorMessage"], "no paper");
            assert!(test.list("/external-tasks?failed=true").await.is_empty());

            for wrong in [r#"{"retries": -1}"#, r#"{"retries": 10001}"#, "{}", "", "3"] {
                let answer = test.put(&retries, wrong).await;
                assert_eq!(answer.status / 100, 4, "{answer:?}");
            }
            // One number needs no large body.
            let long = format!("{{\"retries\": 1{}}}", " ".repeat(2_000));
            test.put(&retries, &long)
                .await
                .problem(413, "request-too-large");
            test.put(
                &format!("/external-tasks/{NOBODY}/retries"),
                r#"{"retries": 1}"#,
            )
            .await
            .problem(404, "no-such-task");
            // With 0, nobody gets it.
            test.put(&retries, r#"{"retries": 0}"#).await.ok(200);
            assert_eq!(test.list("/external-tasks?failed=true").await.len(), 1);
        },
    )
    .await;
}

/// A pause after a failure goes on with new retries. A task of an instance that has ended or
/// was canceled is gone.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn new_retries_change_only_the_retries() {
    with_server(async |test| {
        test.deploy_as("work", WORK).await;
        let fetch = async |worker: &str| {
            let body =
                json!({"workerId": worker, "topics": [{"topic": "mail", "lockDuration": 600_000}]});
            let fetched = test.post("/external-tasks/fetch-and-lock", &body).await;
            fetched.ok(200)["tasks"].as_array().expect("tasks").clone()
        };
        let retries_of = |task: &str| format!("/external-tasks/{task}/retries");
        let three = r#"{"retries": 3}"#;

        test.start_as("work", None).await;
        let task = text(&fetch("a").await[0]["id"]);
        let failure = json!({"workerId": "a", "retries": 0, "retryTimeout": 600_000});
        let path = format!("/external-tasks/{task}/failure");
        let paused = test.post(&path, &failure).await.ok(200)["lockExpiresAt"].clone();
        assert!(paused.is_string());
        let set = test.put(&retries_of(&task), three).await.ok(200);
        assert_eq!(
            (&set["retries"], &set["lockExpiresAt"]),
            (&json!(3), &paused)
        );
        assert!(fetch("b").await.is_empty());

        // Whoever uses the engine without the API gets the nearest number that is allowed.
        let id = task.parse().expect("an ID");
        for (wanted, given) in [(-5, 0), (i32::MAX, 10_000)] {
            let set = test.engine.services().change_lock(
                Caller::ANONYMOUS,
                id,
                LockChange::SetRetries(wanted),
                (),
            );
            assert_eq!(set.await.expect("set").retries, Some(given));
        }

        let complete = json!({"workerId": "a"});
        test.post(&format!("/external-tasks/{task}/complete"), &complete)
            .await
            .ok(200);
        test.put(&retries_of(&task), three)
            .await
            .problem(404, "no-such-task");
        let canceled = test.start_as("work", None).await;
        let task = text(&fetch("a").await[0]["id"]);
        test.cancel(&canceled).await;
        test.put(&retries_of(&task), three)
            .await
            .problem(404, "no-such-task");
    })
    .await;
}

/// The settings of a node, with changes.
async fn with_node(change: impl FnOnce(&mut EngineConfig), test: impl AsyncFnOnce(Test)) {
    with_schema(async |config| {
        let mut node = node(&config);
        change(&mut node);
        run(config, node, Limits::default(), test).await;
    })
    .await;
}

fn node(config: &StoreConfig) -> EngineConfig {
    EngineConfig {
        database_url: config.database_url.clone(),
        schema: config.schema.clone(),
        ..EngineConfig::default()
    }
}

/// A list has the beginning of a long name, and the task itself all of it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn long_names_are_cut_in_a_list() {
    with_server(async |test| {
        // Each character has two bytes, and the limit is in the middle of one.
        let long = format!("x{}", "ä".repeat(30_000));
        let model = TASK.replace("name=\"Check\"", &format!("name=\"{long}\""));
        test.deploy_as("long", &model).await;
        for _ in 0..100 {
            test.start_as("long", None).await;
        }
        let page = test.get("/user-tasks?limit=100").await;
        assert!(page.body.len() < 1024 * 1024, "{}", page.body.len());
        let page = page.ok(200);
        assert_eq!(ids(&page).len(), 100);
        for item in page["items"].as_array().expect("a list") {
            let name = text(&item["name"]);
            assert!(name.len() <= 1024 && name.len() > 1000, "{}", name.len());
            let start = name.strip_suffix('…').expect("a mark");
            assert!(long.starts_with(start));
        }
        let task = format!("/user-tasks/{}", ids(&page)[0]);
        assert_eq!(test.get(&task).await.ok(200)["name"], long.as_str());
    })
    .await;
}

/// ADR-0073: a name with expressions belongs to the task. Every node shows it, also one that
/// cannot read the model.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn evaluated_names_are_stored_with_the_task() {
    with_schema(async |config| {
        let model = r#"<bpmn:startEvent id="S"/>
            <bpmn:userTask id="Juel" name="Approve ${n}"/>
            <bpmn:userTask id="Feel" name="= string join(for i in 1..n return &quot;ab&quot;)"/>
            <bpmn:userTask id="Null" name="${none}"/>
            <bpmn:userTask id="Fails" name="Pay ${missing}"/>
            <bpmn:userTask id="Plain" name="Check"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="Juel"/>
            <bpmn:sequenceFlow id="f2" sourceRef="S" targetRef="Feel"/>
            <bpmn:sequenceFlow id="f3" sourceRef="S" targetRef="Null"/>
            <bpmn:sequenceFlow id="f4" sourceRef="S" targetRef="Fails"/>
            <bpmn:sequenceFlow id="f5" sourceRef="S" targetRef="Plain"/>"#;
        let long = format!("{}…", "ab".repeat(510) + "a");
        let names = async |test: &Test| {
            let tasks = test.list("/user-tasks?order=asc").await;
            for task in &tasks {
                let path = format!("/user-tasks/{}", text(&task["id"]));
                assert_eq!(test.get(&path).await.ok(200), *task);
                let not_set = if task["elementId"] == "Null" {
                    json!(["name"])
                } else {
                    json!([])
                };
                assert_eq!(task["notSet"], not_set);
            }
            let name = |task: &Value| (text(&task["elementId"]), task["name"].clone());
            tasks.iter().map(name).collect::<Vec<_>>()
        };
        let expected = |fails: Value, plain: Value| {
            [
                ("Juel", json!("Approve 1000")),
                ("Feel", json!(long)),
                ("Null", Value::Null),
                ("Fails", fails),
                ("Plain", plain),
            ]
            .map(|(element, name)| (element.to_owned(), name))
        };
        let of_model = || expected(json!("Pay ${missing}"), json!("Check"));
        run(config.clone(), node(&config), Limits::default(), async |test| {
            test.deploy_as("names", model).await;
            let variables = json!({"n": {"value": 1000}, "none": {"value": null}});
            let body = json!({"definitionKey": "names", "variables": variables});
            test.post("/process-instances", &body).await.ok(201);
            assert_eq!(names(&test).await, of_model());
            // Plain names are not stored twice.
            let stored: Vec<String> = sqlx::query_scalar(
                "SELECT element_id FROM user_task WHERE name IS NOT NULL ORDER BY id",
            )
            .fetch_all(&test.pool)
            .await
            .expect("tasks");
            assert_eq!(stored, ["Juel", "Feel"]);
            // The reason is in the history, without values.
            let warnings: Vec<(String, String, String, String)> = sqlx::query_as(
                "SELECT element_id, source, name, message FROM hist_warning
                 WHERE message IS NOT NULL ORDER BY id",
            )
            .fetch_all(&test.pool)
            .await
            .expect("warnings");
            assert_eq!(warnings.len(), 2, "{warnings:?}");
            for (element, source, name, _) in &warnings {
                assert_eq!((&**element, &**source, &**name), ("Fails", "field", "name"));
            }
            let first = "the task has the name of the model: the expression reads a variable that does not exist";
            assert_eq!(warnings[0].3, first);
            assert!(warnings[1].3.contains("missing"), "{warnings:?}");
        })
        .await;
        // Another node, which has loaded nothing yet.
        run(config.clone(), node(&config), Limits::default(), async |test| {
            assert_eq!(names(&test).await, of_model());
        })
        .await;
        // An older or damaged one: a newer version has stored the model.
        run(config.clone(), node(&config), Limits::default(), async |test| {
            test.sql("UPDATE process_definition SET compiled_format = 30000")
                .await;
            assert_eq!(names(&test).await, expected(Value::Null, Value::Null));
        })
        .await;
    })
    .await;
}

/// ADR-0073: rows and definitions of the versions before show what they showed there.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn older_tasks_and_definitions_keep_the_name_of_the_model() {
    with_schema(async |config| {
        let model = TASK.replace("\"Check\"", "\"Approve ${secret}\"");
        let only_name = async |test: &Test| {
            let tasks = test.list("/user-tasks").await;
            assert_eq!(tasks.len(), 1);
            text(&tasks[0]["name"])
        };
        run(config.clone(), node(&config), Limits::default(), async |test| {
            test.deploy_as("task", &model).await;
            let format = "SELECT compiled_format FROM process_definition";
            let format: i16 = sqlx::query_scalar(format).fetch_one(&test.pool).await.expect("one");
            assert_eq!(format, 3);
            let instance = test.start_as("task", None).await;
            assert_eq!(only_name(&test).await, format!("Approve {SECRET}"));
            // As older versions write the row.
            test.sql("UPDATE user_task SET name = NULL").await;
            assert_eq!(only_name(&test).await, "Approve ${secret}");
            test.cancel(&instance).await;
            // As they have stored the definition.
            test.sql(
                r#"UPDATE process_definition SET compiled_format = 1, compiled = convert_to(replace(
                    convert_from(compiled, 'UTF8'), '"userTask":{"name":0}', '"userTask":{}'), 'UTF8')"#,
            )
            .await;
        })
        .await;
        run(config.clone(), node(&config), Limits::default(), async |test| {
            test.start_as("task", None).await;
            assert_eq!(only_name(&test).await, "Approve ${secret}");
            // Until it is deployed again.
            test.deploy_as("task", &model).await;
            test.start_as("task", None).await;
            let tasks = test.list("/user-tasks").await;
            assert_eq!(tasks[0]["name"], format!("Approve {SECRET}"));
            assert_eq!(tasks[1]["name"], "Approve ${secret}");
        })
        .await;
    })
    .await;
}

/// A page needs the definitions only for the names of its tasks. It does not wait long for
/// them, and it is there without them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_page_of_tasks_does_not_need_their_definitions() {
    with_schema(async |config| {
        let count = 14;
        run(
            config.clone(),
            node(&config),
            Limits::default(),
            async |test| {
                for n in 0..count {
                    let key = format!("task{n}");
                    test.deploy_as(&key, TASK).await;
                    test.start_as(&key, None).await;
                }
            },
        )
        .await;
        let named = async |test: &Test| {
            let tasks = test.list("/user-tasks").await;
            assert_eq!(tasks.len(), count);
            tasks.iter().filter(|task| task["name"] == "Check").count()
        };
        // Other nodes, which have no definition yet. For this one, they cannot be read.
        run(
            config.clone(),
            node(&config),
            Limits::default(),
            async |test| {
                test.sql("ALTER TABLE process_definition RENAME COLUMN compiled TO away")
                    .await;
                assert_eq!(named(&test).await, 0);
                test.sql("ALTER TABLE process_definition RENAME COLUMN away TO compiled")
                    .await;
                // Each page loads a few.
                let first = named(&test).await;
                assert!((1..count).contains(&first), "{first}");
                until("all names are there", async || named(&test).await == count).await;
            },
        )
        .await;
        // For this one, reading each of them takes long.
        run(
            config.clone(),
            node(&config),
            Limits::default(),
            async |test| {
                test.sql(
                    "ALTER TABLE process_definition RENAME COLUMN compiled TO away;
                 ALTER TABLE process_definition RENAME TO stored;
                 CREATE SEQUENCE begun; CREATE SEQUENCE ended;
                 CREATE FUNCTION slowly(bytea) RETURNS bytea STABLE LANGUAGE plpgsql AS
                     'BEGIN
                         PERFORM nextval(''begun''); PERFORM pg_sleep(6);
                         PERFORM nextval(''ended''); RETURN $1;
                     END';
                 CREATE VIEW process_definition AS
                     SELECT s.*, once.compiled FROM stored s
                         CROSS JOIN LATERAL (SELECT slowly(s.away) AS compiled OFFSET 0) once",
                )
                .await;
                assert_eq!(named(&test).await, 0);
                // The page leaves the one behind that it waited for, and starts no others.
                until("the first one is read", async || {
                    sqlx::query_scalar("SELECT is_called FROM ended")
                        .fetch_one(&test.pool)
                        .await
                        .expect("a sequence")
                })
                .await;
                let begun: i64 = sqlx::query_scalar("SELECT last_value FROM begun")
                    .fetch_one(&test.pool)
                    .await
                    .expect("a sequence");
                assert_eq!(begun, 1);
            },
        )
        .await;
    })
    .await;
}

/// The turn of a client is free again when nobody waits for its list any more.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_client_that_is_gone_does_not_keep_its_turn() {
    let limits = Limits {
        wait: Duration::from_secs(60),
        ..Limits::default()
    };
    with_limits(limits, CommandOptions::default(), async |test| {
        test.deploy_as("task", TASK).await;
        test.start_as("task", None).await;
        let mut holder = test.pool.acquire().await.expect("a connection");
        let mut held = holder.begin().await.expect("a transaction");
        sqlx::raw_sql("LOCK TABLE user_task IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *held)
            .await
            .expect("locked");
        // One reads, and the others wait for the turn.
        let list = request("GET", "/api/v1/user-tasks", "", "");
        let mut clients = Vec::new();
        for _ in 0..4 {
            let mut client = tokio::net::TcpStream::connect(test.address)
                .await
                .expect("a connection");
            client.write_all(list.as_bytes()).await.expect("sent");
            clients.push(client);
        }
        until("a list waits", async || {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE NOT granted
                     AND relation = 'user_task'::regclass",
            )
            .fetch_one(&test.pool)
            .await
            .expect("a number");
            waiting == 1
        })
        .await;
        drop(clients);
        held.rollback().await.expect("free");
        assert_eq!(test.list("/user-tasks").await.len(), 1);
        assert_eq!(test.list("/jobs").await.len(), 0);
    })
    .await;
}
