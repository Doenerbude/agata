//! `agata deploy`, `start`, `instances`, `instance` and `tasks` with a real server
//! (API-9, ADR-0076). `cli_server.rs` has the servers that fail.

mod common;

use std::path::PathBuf;
use std::process::{Output, Stdio};

use common::{Test, document, text, with_server};
use serde_json::{Value, json};
use tokio::process::Command;

const TASK: &str = r#"<bpmn:startEvent id="S"/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
<bpmn:userTask id="T" name="Approve" camunda:assignee="${owner}"/>"#;

async fn agata(test: &Test, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agata"))
        .args(args)
        .args(["--server", &format!("http://{}", test.address)])
        .stdin(Stdio::null())
        .env("AGATA_DATABASE_URL", "postgres://127.0.0.1:1/none")
        .output()
        .await
        .expect("it runs")
}

#[track_caller]
fn stdout(output: &Output, code: i32) -> String {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    String::from_utf8(output.stdout.clone()).expect("UTF-8")
}

#[track_caller]
fn json_of(output: &Output, code: i32) -> Value {
    let json: Value = serde_json::from_str(&stdout(output, code)).expect("JSON");
    assert_eq!(json["version"], 1);
    json
}

fn file(test: &str, name: &str, content: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    std::fs::create_dir_all(&dir).expect("a folder");
    let path = dir.join(name);
    std::fs::write(&path, content).expect("a file");
    path.to_str().expect("UTF-8").to_owned()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_process_runs_from_the_command_line() {
    with_server(async |test| {
        let one = file("pg-run", "one.bpmn", &document("P", TASK));
        let two = file("pg-run", "two.bpmn", &document("Q", TASK));
        let output = agata(&test, &["deploy", &one, &two]).await;
        let deployed = stdout(&output, 0);
        assert!(
            deployed.starts_with("deployed 'P' version 1 from 'one.bpmn' (definition "),
            "{deployed}"
        );
        assert_eq!(deployed.lines().count(), 2, "{deployed}");

        let args = ["start", "P", "--business-key", "A 1", "--json"];
        let vars = ["--var", "owner=ada", "--var", "n:number=12.50"];
        let more = ["--var", "d:date=2026-01-02", "--var", "l:json=[1,\"a\"]"];
        let output = agata(&test, &[&args[..], &vars, &more].concat()).await;
        let started = json_of(&output, 0);
        assert_eq!(started["instance"]["state"], "active");
        let id = text(&started["instance"]["id"]);
        let path = format!("/process-instances/{id}/variables?values=true");
        let stored = test.get(&path).await.ok(200);
        let stored = &stored["variables"];
        assert_eq!(stored["owner"], json!({"type": "string", "value": "ada"}));
        assert_eq!(stored["n"]["value"], json!(12.5));
        assert_eq!(stored["d"], json!({"type": "date", "value": "2026-01-02"}));
        assert_eq!(stored["l"], json!({"type": "json", "value": [1, "a"]}));

        let shown = stdout(&agata(&test, &["instance", &id]).await, 0);
        assert!(shown.starts_with(&format!("instance {id}: active\n")));
        assert!(shown.contains("business key: 'A 1'\n"), "{shown}");
        assert!(
            shown.contains("waits at 'T' (userTask) for user, id "),
            "{shown}"
        );
        let shown = json_of(&agata(&test, &["instance", &id, "--json"]).await, 0);
        assert_eq!(shown["instance"], test.instance(&id).await);

        let output = agata(&test, &["tasks", "--assignee", "ada", "--json"]).await;
        let tasks = json_of(&output, 0);
        assert_eq!(tasks["tasks"][0]["processInstanceId"], *id);
        assert_eq!(tasks["next"], Value::Null);
        let shown = stdout(&agata(&test, &["tasks", "--instance", &id]).await, 0);
        assert!(
            shown.contains("'Approve' at 'T' of 'P' version 1"),
            "{shown}"
        );
        let args = ["instances", "--state", "completed", "--key", "P"];
        assert_eq!(
            stdout(&agata(&test, &args).await, 0),
            "no process instances\n"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_long_list_comes_in_pages() {
    with_server(async |test| {
        test.deploy(TASK).await;
        let mut ids = Vec::new();
        for _ in 0..105 {
            ids.push(test.start(json!({"owner": {"value": "ada"}})).await);
        }
        ids.reverse();
        let listed = |json: &Value| -> Vec<String> {
            let items = json["instances"].as_array().expect("a list");
            items.iter().map(|item| text(&item["id"])).collect()
        };
        let args = ["instances", "--state", "active", "--json"];
        let output = agata(&test, &[&args[..], &["--limit", "103"]].concat()).await;
        let first = json_of(&output, 0);
        let next = text(&first["next"]);
        let output = agata(&test, &[&args[..], &["--after", &next]].concat()).await;
        let second = json_of(&output, 0);
        assert_eq!(second["next"], Value::Null);
        assert_eq!([listed(&first), listed(&second)].concat(), ids);
        // In the text output, too, the value for the next page can be copied.
        let output = agata(&test, &["instances", "--limit", "1"]).await;
        assert!(stdout(&output, 0).contains("--after "), "{output:?}");
        // A place in another list.
        let output = agata(&test, &["tasks", "--json", "--after", &next]).await;
        assert_eq!(json_of(&output, 1)["error"]["code"], "invalid-cursor");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_same_key_starts_and_deploys_only_once() {
    with_server(async |test| {
        let model = file("pg-key", "p.bpmn", &document("P", TASK));
        let deploy = ["deploy", &model, "--json", "--idempotency-key", "d1"];
        let first = stdout(&agata(&test, &deploy).await, 0);
        assert_eq!(stdout(&agata(&test, &deploy).await, 0), first);

        let start = ["start", "P", "--var", "owner=ada", "--json"];
        let with_key = [&start[..], &["--idempotency-key", "s1"]].concat();
        let first = stdout(&agata(&test, &with_key).await, 0);
        assert_eq!(stdout(&agata(&test, &with_key).await, 0), first);
        let list = json_of(&agata(&test, &["instances", "--json"]).await, 0);
        assert_eq!(list["instances"].as_array().map(Vec::len), Some(1));
        assert_eq!(list["instances"][0]["definition"]["version"], 1);

        let other = ["start", "P", "--var", "owner=bob", "--json"];
        let other = [&other[..], &["--idempotency-key", "s1"]].concat();
        let error = json_of(&agata(&test, &other).await, 1);
        assert_eq!(error["error"]["code"], "idempotency-key-reused");
        assert_eq!(error["error"]["earlierRunMayHaveWorked"], true);
        // That would contradict it.
        let message = error["error"]["message"].as_str().unwrap_or_default();
        assert!(!message.contains("Nothing has changed"), "{message}");
        // Without the option, each run starts another one.
        stdout(&agata(&test, &start).await, 0);
        let list = json_of(&agata(&test, &["instances", "--json"]).await, 0);
        assert_eq!(list["instances"].as_array().map(Vec::len), Some(2));
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn errors_of_a_real_server_have_their_codes() {
    with_server(async |test| {
        let error = async |args: &[&str], code: &str| {
            let output = agata(&test, &[args, &["--json"]].concat()).await;
            let json = json_of(&output, 1);
            assert_eq!(json["error"]["code"], code, "{json}");
            json["error"].clone()
        };
        error(&["instance", common::NOBODY], "no-such-instance").await;
        error(&["start", "Nothing"], "no-such-definition").await;
        error(&["instances", "--state", "asleep"], "malformed-request").await;
        let bad = file(
            "pg-errors",
            "bad.bpmn",
            &document(
                "P",
                r#"<bpmn:userTask id="U" camunda:assignee="${nope(1)}"/>"#,
            ),
        );
        let refused = error(&["deploy", &bad], "invalid-model").await;
        assert_eq!(refused["diagnostics"][0]["file"], "bad.bpmn");
        let output = agata(&test, &["deploy", &bad]).await;
        let shown = String::from_utf8(output.stderr).expect("UTF-8");
        assert!(shown.starts_with("error[invalid-model]: "), "{shown}");
        assert!(shown.contains(" in 'bad.bpmn': "), "{shown}");
        test.deploy(TASK).await;
        error(&["start", "P", "--var", "d:date=today"], "invalid-variable").await;
    })
    .await;
}
