//! `agata deploy`, `start`, `message`, `instances`, `instance` and `tasks` against small servers
//! that answer as a test wants (API-9, NFR-15; ADR-0076). `pg_cli.rs` has the real one.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};

const ID: &str = "019b0000-0000-7000-8000-000000000001";

enum Reply {
    /// Reads the request and sends this.
    Text(String),
    /// Reads the request and closes the connection.
    Drop,
    /// Closes the connection without reading the request.
    HangUp,
    /// Reads the request and says nothing until the client has gone.
    Silence,
    /// Sends this, and then one byte after the other forever, as fast as it can.
    Endless(String),
    /// Sends this, and then a byte every 50 ms.
    Drip(String),
}

/// Has one reply for each connection. Then nobody listens any more.
struct Fake {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn new(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        thread::spawn(move || {
            let mut listener = Some(listener);
            let mut replies = replies.into_iter().peekable();
            while let Some(reply) = replies.next() {
                let (mut stream, _) = listener.as_ref().unwrap().accept().unwrap();
                let request = match reply {
                    Reply::HangUp => String::new(),
                    _ => read_request(&mut stream),
                };
                seen.lock().unwrap().push(request);
                if replies.peek().is_none() {
                    // Before the answer, so the next connection is refused for sure.
                    listener = None;
                }
                answer(&mut stream, reply);
            }
        });
        Self { address, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn run(&self, args: &[&str]) -> Output {
        agata(&format!("http://{}", self.address), args)
    }
}

fn read_request(stream: &mut impl Read) -> String {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let text = String::from_utf8_lossy(&bytes);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(": ")?;
                (name.eq_ignore_ascii_case("content-length")).then(|| value.parse::<usize>())
            });
            if body.len() >= length.map_or(0, Result::unwrap) {
                return text.into_owned();
            }
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return String::from_utf8_lossy(&bytes).into_owned(),
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
        }
    }
}

fn answer(stream: &mut TcpStream, reply: Reply) {
    match reply {
        Reply::Text(text) => {
            let _ = stream.write_all(text.as_bytes());
        }
        Reply::Drop | Reply::HangUp => {}
        Reply::Silence => {
            let _ = stream.read_to_end(&mut Vec::new());
        }
        Reply::Endless(text) => {
            let _ = stream.write_all(text.as_bytes());
            while stream.write_all(&[b' '; 4096]).is_ok() {}
        }
        Reply::Drip(text) => {
            let _ = stream.write_all(text.as_bytes());
            while stream.write_all(b" ").is_ok() {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn http(status: u16, kind: &str, extra: &str, body: &str) -> Reply {
    let length = body.len();
    Reply::Text(format!(
        "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n{extra}\r\n{body}"
    ))
}

fn ok(status: u16, body: &Value) -> Reply {
    http(status, "application/json", "", &body.to_string())
}

fn problem(status: u16, code: &str, detail: &str) -> Reply {
    let body = json!({"status": status, "code": code, "title": "T", "detail": detail});
    let kind = "application/problem+json";
    http(status, kind, "Retry-After: 0\r\n", &body.to_string())
}

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agata"));
    // No test may reach a real server or database.
    command
        .stdin(Stdio::null())
        .env("AGATA_SERVER", "http://127.0.0.1:1")
        .env_remove("AGATA_CA_FILE")
        .env("AGATA_DATABASE_URL", "postgres://127.0.0.1:1/none");
    command
}

fn agata(server: &str, args: &[&str]) -> Output {
    let mut command = command();
    command.args(args).args(["--server", server]);
    command.output().unwrap()
}

/// The exit code, stdout and stderr.
#[track_caller]
fn parts(output: &Output) -> (i32, &str, &str) {
    (
        output.status.code().unwrap(),
        std::str::from_utf8(&output.stdout).unwrap(),
        std::str::from_utf8(&output.stderr).unwrap(),
    )
}

#[track_caller]
fn prints(output: &Output, stdout: &str) {
    assert_eq!(parts(output), (0, stdout, ""));
}

/// Fails with `code`, these texts on stderr and nothing on stdout.
#[track_caller]
fn fails(output: &Output, code: i32, messages: &[&str]) {
    let (found, stdout, stderr) = parts(output);
    assert_eq!((found, stdout), (code, ""), "{stderr}");
    for message in messages {
        assert!(stderr.contains(message), "no {message:?} in {stderr}");
    }
}

/// The error in the JSON output.
#[track_caller]
fn json_error(output: &Output, code: i32, name: &str) -> Value {
    let (found, stdout, stderr) = parts(output);
    assert_eq!((found, stderr), (code, ""), "{stdout}");
    let json: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["error"]["code"], name, "{stdout}");
    json["error"].clone()
}

fn dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn file(test: &str, name: &str, content: impl AsRef<[u8]>) -> String {
    let path = dir(test).join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_owned()
}

fn started() -> Reply {
    ok(
        201,
        &json!({"id": ID, "definitionId": ID, "state": "active", "stuck": false}),
    )
}

fn received() -> Reply {
    let answer = json!({
        "result": "received", "processInstanceId": ID, "state": "active", "stuck": false,
    });
    ok(200, &answer)
}

fn instance(id: &str) -> Value {
    json!({
        "id": id, "definition": {"id": ID, "key": "order", "version": 3},
        "state": "active", "startedAt": "2026-12-30T08:00:00Z", "stuck": false,
    })
}

/// The method, the path, the value of a header, and the body.
fn line(request: &str) -> &str {
    let line = request.lines().next().unwrap();
    line.strip_suffix(" HTTP/1.1").unwrap()
}

fn header<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    let (head, _) = request.split_once("\r\n\r\n").unwrap();
    head.lines().find_map(|line| {
        let (found, value) = line.split_once(": ")?;
        found.eq_ignore_ascii_case(name).then_some(value)
    })
}

fn body(request: &str) -> &str {
    request.split_once("\r\n\r\n").unwrap().1
}

// What is sent and printed

#[test]
fn deploy_sends_all_files_in_one_request() {
    let answer = json!({
        "id": ID,
        "definitions": [{"id": ID, "key": "order", "version": 3, "file": "a.bpmn"}],
        "warnings": [{
            "file": "b.bpmn", "severity": "warning", "code": "ignored-extension",
            "message": "it is ignored", "elementId": "T", "line": 5, "column": 7,
        }],
        "later": 1,
    });
    let server = Fake::new(vec![ok(201, &answer)]);
    let a = file("deploy", "a.bpmn", "<a>ä\"\n</a>");
    let b = file("deploy", "b.bpmn", "<b/>");
    let output = server.run(&["deploy", &a, &b]);
    prints(
        &output,
        &format!(
            "deployed 'order' version 3 from 'a.bpmn' (definition {ID})\n\
             warning[ignored-extension] at 5:7 (element 'T') in 'b.bpmn': it is ignored\n"
        ),
    );
    let requests = server.requests();
    assert_eq!(line(&requests[0]), "POST /api/v1/deployments");
    assert_eq!(
        header(&requests[0], "host"),
        Some(&*server.address.to_string())
    );
    assert_eq!(
        header(&requests[0], "content-type"),
        Some("application/json")
    );
    assert!(header(&requests[0], "idempotency-key").is_some_and(|key| key.len() >= 32));
    let sent: Value = serde_json::from_str(body(&requests[0])).unwrap();
    assert_eq!(
        sent,
        json!({"name": "a.bpmn", "files": [
            {"name": "a.bpmn", "content": "<a>ä\"\n</a>"},
            {"name": "b.bpmn", "content": "<b/>"},
        ]})
    );

    let server = Fake::new(vec![ok(201, &answer)]);
    let output = server.run(&["deploy", "--json", "--name", "Friday", &a]);
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 0);
    // The object of the API as it is, also with fields that this version does not know.
    assert_eq!(
        serde_json::from_str::<Value>(stdout).unwrap(),
        json!({"version": 1, "error": null, "deployment": answer})
    );
    let sent: Value = serde_json::from_str(body(&server.requests()[0])).unwrap();
    assert_eq!(sent["name"], "Friday");
}

#[test]
fn deploy_checks_the_files_before_it_connects() {
    let deploy = |args: &[&str]| agata("http://127.0.0.1:1", &[&["deploy"], args].concat());
    fails(&deploy(&[]), 2, &["<FILE>"]);
    fails(&deploy(&["nowhere.bpmn"]), 3, &["nowhere.bpmn"]);
    let a = file("files", "a.bpmn", "<a/>");
    let same = file("files", "other/a.bpmn", "<a/>");
    fails(&deploy(&[&a, &same]), 2, &["two files", "a.bpmn"]);
    let binary = file("files", "binary.bpmn", [0xff, 0xfe, 0]);
    fails(&deploy(&[&binary]), 1, &["not-utf8", "binary.bpmn"]);
    let output = deploy(&["--json", &binary]);
    json_error(&output, 1, "not-utf8");
    let large = file("files", "large.bpmn", vec![b' '; 16 * 1024 * 1024 + 1]);
    fails(&deploy(&[&large]), 1, &["request-too-large"]);
    // Each line break needs two bytes in the request.
    let lines = file("files", "lines.bpmn", vec![b'\n'; 9 * 1024 * 1024]);
    fails(&deploy(&[&lines]), 1, &["request-too-large"]);
}

#[test]
fn start_sends_variables_with_their_types() {
    let server = Fake::new(vec![started()]);
    let vars = file(
        "vars",
        "vars.json",
        r#"{"exact": 12345678901234567890.123, "list": [1, "a"]}"#,
    );
    let output = server.run(&[
        "start",
        "order",
        "--business-key",
        "A 1",
        "--var",
        "plain=5",
        "--var",
        "empty=",
        "--var",
        "eq=a=b:c",
        "--var",
        "amount:number=-1.50",
        "--var",
        "paid:bool=true",
        "--var",
        "due:date=2026-01-02",
        "--var",
        "tags:json=[\"x\"]",
        "--vars-file",
        &vars,
    ]);
    prints(&output, &format!("started {ID}: active\n"));
    let requests = server.requests();
    assert_eq!(line(&requests[0]), "POST /api/v1/process-instances");
    // Compared as text, because numbers must keep their digits.
    assert_eq!(
        body(&requests[0]),
        concat!(
            r#"{"definitionKey":"order","businessKey":"A 1","variables":{"#,
            r#""exact":{"value":12345678901234567890.123},"list":{"value":[1, "a"]},"#,
            r#""plain":{"type":"string","value":"5"},"empty":{"type":"string","value":""},"#,
            r#""eq":{"type":"string","value":"a=b:c"},"amount":{"type":"number","value":-1.50},"#,
            r#""paid":{"type":"bool","value":true},"due":{"type":"date","value":"2026-01-02"},"#,
            r#""tags":{"value":["x"]}}}"#
        )
    );

    let server = Fake::new(vec![started()]);
    let output = server.run(&["start", "order", "--definition-version", "2", "--json"]);
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 0);
    let printed: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(printed["instance"]["id"], ID);
    assert_eq!(
        body(&server.requests()[0]),
        r#"{"definitionKey":"order","definitionVersion":2,"variables":{}}"#
    );
}

#[test]
fn message_says_who_receives_it() {
    let server = Fake::new(vec![received(), received()]);
    let vars = file("message", "vars.json", r#"{"list": [1]}"#);
    let output = server.run(&[
        "message",
        "paid",
        "--business-key",
        "A 1",
        "--instance",
        ID,
        "--match",
        "customer=ada",
        "--match",
        "amount:number=1.50",
        "--local-match",
        "item=x",
        "--var",
        "at:date=2026-01-02",
        "--vars-file",
        &vars,
        "--local-var",
        "ok:bool=true",
    ]);
    prints(&output, &format!("received by {ID}: active\n"));
    let output = server.run(&["message", "paid", "--json"]);
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 0);
    let printed: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(printed["message"]["processInstanceId"], ID);

    let requests = server.requests();
    assert_eq!(line(&requests[0]), "POST /api/v1/messages");
    assert_eq!(
        body(&requests[0]),
        format!(
            concat!(
                r#"{{"name":"paid","businessKey":"A 1","processInstanceId":"{}","#,
                r#""correlationVariables":{{"customer":{{"type":"string","value":"ada"}},"#,
                r#""amount":{{"type":"number","value":1.50}}}},"#,
                r#""localCorrelationVariables":{{"item":{{"type":"string","value":"x"}}}},"#,
                r#""variables":{{"list":{{"value":[1]}},"at":{{"type":"date","value":"2026-01-02"}}}},"#,
                r#""localVariables":{{"ok":{{"type":"bool","value":true}}}}}}"#
            ),
            ID
        )
    );
    assert_eq!(body(&requests[1]), r#"{"name":"paid"}"#);

    for flag in ["--match", "--local-match", "--var", "--local-var"] {
        let args = ["message", "paid", flag, "s3cr3t"];
        let output = agata("http://127.0.0.1:1", &args);
        fails(&output, 2, &[flag, "name=value"]);
        assert!(!parts(&output).2.contains("s3cr3t"), "{output:?}");
    }
}

#[test]
fn variables_that_cannot_be_used_are_named_but_not_shown() {
    for (var, message) in [
        ("s3cr3t", "name=value"),
        ("=s3cr3t", "name=value"),
        ("a:number=s3cr3t", "'a'"),
        ("a:number=\"s3cr3t\"", "'a'"),
        ("a:bool=s3cr3t", "'a'"),
        ("a:json={s3cr3t", "'a'"),
        ("a:text=s3cr3t", "'a'"),
        ("ada:s3cr3t=x@127.0.0.1", "'ada'"),
        ("http://ada:s3cr3t=x@127.0.0.1", "'http'"),
        ("b=s3cr3t", "'b'"),
    ] {
        let args = ["start", "order", "--var", "b=1", "--var", var];
        let output = agata("http://127.0.0.1:1", &args);
        fails(&output, 2, &[message]);
        assert!(!parts(&output).2.contains("s3cr3t"), "{output:?}");
    }
    for json in ["[1]", "{\"a\":s3cr3t}", r#"{"a":1,"a":2}"#, "\u{feff}{}x"] {
        let path = file("bad-vars", "vars.json", json);
        let args = ["start", "order", "--vars-file", &path];
        let output = agata("http://127.0.0.1:1", &args);
        fails(&output, 2, &["the variables"]);
        assert!(!parts(&output).2.contains("s3cr3t"), "{output:?}");
    }
}

#[test]
fn a_variable_has_one_value() {
    let vars = file("twice", "vars.json", r#"{"a": 1}"#);
    let args = ["start", "p", "--vars-file", &vars, "--var", "a=s3cr3t"];
    let output = agata("http://127.0.0.1:1", &args);
    fails(&output, 2, &["two variables", "'a'"]);
    assert!(!parts(&output).2.contains("s3cr3t"), "{output:?}");
}

#[test]
fn instances_are_read_in_pages_until_the_limit() {
    let page = |ids: &[&str], next: Option<&str>| {
        let items: Vec<Value> = ids.iter().map(|id| instance(id)).collect();
        let mut page = json!({"items": items});
        if let Some(next) = next {
            page["next"] = next.into();
        }
        ok(200, &page)
    };
    let server = Fake::new(vec![
        page(&["i1"], Some("c+1")),
        page(&[], Some("c2")),
        page(&["i2", "i3"], Some("c3")),
    ]);
    let args = ["instances", "--state", "active", "--key", "a&b"];
    let output = server.run(&[&args[..], &["--limit", "3"]].concat());
    prints(
        &output,
        "instance i1: active, 'order' version 3, started 2026-12-30T08:00:00Z\n\
         instance i2: active, 'order' version 3, started 2026-12-30T08:00:00Z\n\
         instance i3: active, 'order' version 3, started 2026-12-30T08:00:00Z\n\
         note: there can be more: go on with --after c3\n",
    );
    let requests = server.requests();
    let lines: Vec<&str> = requests.iter().map(|request| line(request)).collect();
    let path = "GET /api/v1/process-instances?state=active&definitionKey=a%26b";
    assert_eq!(
        lines,
        [
            format!("{path}&limit=3"),
            format!("{path}&limit=2&after=c%2B1"),
            format!("{path}&limit=2&after=c2"),
        ]
    );
    assert!(header(&requests[0], "idempotency-key").is_none());

    let server = Fake::new(vec![page(&[], None)]);
    prints(&server.run(&["instances"]), "no process instances\n");
    let server = Fake::new(vec![page(&["i1"], None)]);
    let output = server.run(&["instances", "--json", "--after", "x"]);
    prints(
        &output,
        &format!(
            "{{\"version\":1,\"error\":null,\"instances\":[{}],\"next\":null}}\n",
            instance("i1")
        ),
    );
}

#[test]
fn filters_that_the_server_refuses_together_are_wrong_usage() {
    let args = ["instances", "--key", "a", "--business-key", "b"];
    fails(&agata("http://127.0.0.1:1", &args), 2, &["--business-key"]);
}

#[test]
fn a_list_that_never_ends_is_given_up() {
    let empty = || ok(200, &json!({"items": [], "next": "again"}));
    let server = Fake::new((0..200).map(|_| empty()).collect());
    let output = server.run(&["tasks"]);
    let (code, stdout, _) = parts(&output);
    assert_eq!((code, server.requests().len()), (0, 100));
    assert!(stdout.contains("--after again"), "{stdout}");
}

#[test]
fn an_instance_shows_what_it_waits_for() {
    const TASK: &str = "019b0000-0000-7000-8000-00000000000a";
    let mut full = instance(ID);
    full["businessKey"] = "A 1".into();
    full["moreWaiting"] = true.into();
    full["waiting"] = json!([
        {"id": ID, "elementId": "Approve", "elementType": "userTask", "waitsFor": "user"},
        {"id": ID, "elementId": "Pay", "elementType": "serviceTask", "waitsFor": "worker", "topic": "pay"},
        {"id": ID, "elementId": "Send", "elementType": "task", "waitsFor": "job",
         "job": {"retries": 0, "priority": 0, "error": {"code": "execution-failed", "message": "no"}}},
        {"id": ID, "elementId": "T", "elementType": "intermediateCatchEvent", "waitsFor": "timer",
         "job": {"kind": "timer", "dueAt": "2026-12-31T08:00:00Z", "retries": 3, "priority": 0}},
        {"id": ID, "elementId": "B", "elementType": "boundaryEvent", "waitsFor": "timer", "attachedTo": TASK,
         "job": {"kind": "timer", "dueAt": "2026-12-31T08:00:00Z", "retries": 1, "priority": 0}},
        {"id": TASK, "elementId": "Check", "elementType": "userTask", "waitsFor": "user"},
        {"id": ID, "elementId": "C", "elementType": "boundaryEvent", "waitsFor": "timer", "attachedTo": "not shown"},
        {"id": ID, "elementId": "M", "elementType": "receiveTask", "waitsFor": "message", "messageName": "paid"},
        {"id": ID, "elementId": "J", "elementType": "parallelGateway", "waitsFor": "paths", "missingFlows": ["F1"]},
        {"id": ID, "elementId": "N", "elementType": "newTask", "waitsFor": "moon"},
    ]);
    let server = Fake::new(vec![ok(200, &full)]);
    prints(
        &server.run(&["instance", ID]),
        &format!(
            "instance {ID}: active\n\
             process: 'order' version 3 (definition {ID})\n\
             business key: 'A 1'\n\
             started: 2026-12-30T08:00:00Z\n\
             waits at 'Approve' (userTask) for user, id {ID}\n\
             waits at 'Pay' (serviceTask) for worker, topic 'pay', id {ID}\n\
             waits at 'Send' (task) for job, 0 retries left, id {ID}\n\
             \x20 error[execution-failed]: no\n\
             waits at 'T' (intermediateCatchEvent) for timer, due 2026-12-31T08:00:00Z, 3 retries left, id {ID}\n\
             waits at 'B' (boundaryEvent) for timer, at 'Check', due 2026-12-31T08:00:00Z, 1 retry left, id {ID}\n\
             waits at 'Check' (userTask) for user, id {TASK}\n\
             waits at 'C' (boundaryEvent) for timer, id {ID}\n\
             waits at 'M' (receiveTask) for message 'paid', id {ID}\n\
             waits at 'J' (parallelGateway) for paths, id {ID}\n\
             \x20 missing: 'F1'\n\
             waits at 'N' (newTask) for moon, id {ID}\n\
             note: more elements wait\n"
        ),
    );
    let path = format!("GET /api/v1/process-instances/{ID}");
    assert_eq!(line(&server.requests()[0]), path);
    let output = agata("http://127.0.0.1:1", &["instance", "../info"]);
    fails(&output, 2, &["../info"]);
}

#[test]
fn tasks_are_listed() {
    let task = json!({
        "id": ID, "processInstanceId": ID, "definition": {"id": ID, "key": "order", "version": 3},
        "elementId": "Approve", "name": "Approve it", "assignee": "ada",
        "createdAt": "2026-12-30T08:00:00Z", "dueAt": "2026-12-31T08:00:00Z",
    });
    let server = Fake::new(vec![ok(200, &json!({"items": [task]}))]);
    prints(
        &server.run(&["tasks", "--assignee", "ada"]),
        &format!(
            "task {ID}: 'Approve it' at 'Approve' of 'order' version 3, instance {ID}, \
             assignee 'ada', due 2026-12-31T08:00:00Z\n"
        ),
    );
    let path = "GET /api/v1/user-tasks?assignee=ada&limit=50";
    assert_eq!(line(&server.requests()[0]), path);
    let output = agata(
        "http://127.0.0.1:1",
        &["tasks", "--assignee", "a", "--instance", ID],
    );
    fails(&output, 2, &["--instance"]);
    let server = Fake::new(vec![ok(200, &json!({"items": []}))]);
    prints(&server.run(&["tasks", "--instance", ID]), "no user tasks\n");
}

/// Everything that the CLI can ask for is in the description of the API.
#[test]
fn only_documented_requests_are_sent() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/openapi.json");
    let api: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let model = file("documented", "a.bpmn", "<a/>");
    let list = || ok(200, &json!({"items": []}));
    let commands: [(&[&str], Reply); 7] = [
        (&["deploy", &model], ok(201, &json!({"id": ID}))),
        (
            &["start", "p", "--business-key", "b", "--var", "a=b"],
            started(),
        ),
        (&["message", "paid"], received()),
        (
            &[
                "instances",
                "--state",
                "active",
                "--key",
                "k",
                "--after",
                "c",
            ],
            list(),
        ),
        (&["instances", "--business-key", "b"], list()),
        (&["instance", ID], ok(200, &instance(ID))),
        (
            &["tasks", "--instance", ID, "--limit", "7", "--after", "c"],
            list(),
        ),
    ];
    for (args, reply) in commands {
        let server = Fake::new(vec![reply]);
        assert_eq!(server.run(args).status.code(), Some(0), "{args:?}");
        let request = &server.requests()[0];
        let (method, target) = line(request).split_once(' ').unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let operation = &api["paths"][path.replace(ID, "{id}")][method.to_lowercase()];
        assert!(operation.is_object(), "{target}");
        let named = |name: &str, place: &str| {
            let mut parameters = operation["parameters"].as_array().into_iter().flatten();
            parameters.any(|p| p["name"] == name && p["in"] == place)
        };
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            assert!(named(pair.split_once('=').unwrap().0, "query"), "{pair}");
        }
        assert_eq!(
            header(request, "idempotency-key").is_some(),
            named("Idempotency-Key", "header"),
            "{target}"
        );
    }
}

// Errors, and when a request is sent again

#[test]
fn a_server_that_is_not_there_has_its_own_exit_code() {
    let model = file("away", "a.bpmn", "<a/>");
    for args in [
        &["deploy", &*model][..],
        &["start", "order"],
        &["message", "paid"],
        &["instances"],
        &["instance", ID],
        &["tasks"],
    ] {
        let begin = Instant::now();
        let output = agata("http://127.0.0.1:1", args);
        fails(
            &output,
            4,
            &["error[server-not-reachable]", "http://127.0.0.1:1"],
        );
        assert!(begin.elapsed() < Duration::from_secs(5), "it tried again");
        let output = agata("http://127.0.0.1:1", &[args, &["--json"]].concat());
        json_error(&output, 4, "server-not-reachable");
    }
    // Without the option, the setting is used.
    let output = command().arg("tasks").output().unwrap();
    fails(&output, 4, &["http://127.0.0.1:1"]);
}

#[test]
fn a_lost_answer_is_asked_for_again_with_the_same_key() {
    let model = file("lost", "a.bpmn", "<a/>");
    let deployed = || ok(201, &json!({"id": ID, "definitions": [], "warnings": []}));
    let cut = "HTTP/1.1 201 X\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n{";
    for (args, last) in [
        (&["start", "order", "--var", "a=1"][..], started()),
        (&["message", "paid", "--match", "a=1"], received()),
        (&["deploy", &model], deployed()),
    ] {
        let server = Fake::new(vec![
            Reply::Drop,
            Reply::Text(cut.to_owned()),
            problem(503, "busy", "later"),
            problem(503, "unknown-result", "lost"),
            last,
        ]);
        let output = server.run(args);
        assert_eq!(parts(&output).0, 0, "{output:?}");
        let requests = server.requests();
        assert_eq!(requests.len(), 5);
        assert!(requests.iter().all(|request| *request == requests[0]));
    }
    let server = Fake::new(vec![Reply::Drop, ok(200, &json!({"items": []}))]);
    prints(&server.run(&["tasks"]), "no user tasks\n");

    // Another run has another key, unless it is given.
    let server = Fake::new(vec![started(), started(), started()]);
    server.run(&["start", "order"]);
    server.run(&["start", "order"]);
    server.run(&["start", "order", "--idempotency-key", "mine"]);
    let requests = server.requests();
    let key = |index: usize| header(&requests[index], "idempotency-key").unwrap();
    assert_ne!(key(0), key(1));
    assert_eq!(key(2), "mine");
    let output = server.run(&["start", "order", "--idempotency-key", "a b"]);
    fails(&output, 2, &["--idempotency-key"]);
}

#[test]
fn it_says_when_it_is_unknown_whether_something_has_started() {
    // It breaks off, and then nobody listens any more.
    let server = Fake::new(vec![Reply::Drop]);
    let output = server.run(&[
        "start",
        "order",
        "--timeout",
        "1",
        "--idempotency-key",
        "k1",
    ]);
    fails(
        &output,
        6,
        &[
            "error[unknown-result]",
            "unknown whether",
            "--idempotency-key k1",
        ],
    );
    let server = Fake::new(vec![Reply::Drop]);
    let output = server.run(&["start", "order", "--timeout", "1", "--json"]);
    let error = json_error(&output, 6, "unknown-result");
    let requests = server.requests();
    let key = header(&requests[0], "idempotency-key").unwrap();
    assert_eq!(error["idempotencyKey"], key);

    // An error afterwards says nothing about the first request.
    let server = Fake::new(vec![
        Reply::Drop,
        problem(404, "no-such-definition", "none"),
    ]);
    let output = server.run(&["start", "order"]);
    fails(&output, 6, &["unknown-result", "no-such-definition"]);

    for reply in [
        problem(500, "internal-error", "oops"),
        http(200, "text/html", "", "<html>"),
        http(201, "application/json", "", "{"),
        http(201, "application/json", "", "{\"id\":7}"),
        Reply::Endless("HTTP/1.1 201 X\r\n\r\n{".to_owned()),
    ] {
        let server = Fake::new(vec![reply]);
        fails(&server.run(&["start", "order"]), 6, &["unknown-result"]);
        assert_eq!(server.requests().len(), 1);
    }

    // Reading changes nothing, so nothing is unknown.
    let server = Fake::new(vec![Reply::Drop]);
    let output = server.run(&["tasks", "--timeout", "1"]);
    fails(&output, 4, &["server-not-reachable"]);
}

#[test]
fn with_a_given_key_an_earlier_run_may_have_worked() {
    let earlier = "this run has changed nothing, but";
    let model = file("earlier", "binary.bpmn", [0xff]);
    let reused = || vec![problem(422, "idempotency-key-reused", "It was used.")];
    let start = &["start", "p"][..];
    type Case<'a> = (&'a [&'a str], fn() -> Vec<Reply>, i32, &'a str, &'a str);
    let cases: [Case; 4] = [
        (start, Vec::new, 4, "server-not-reachable", "may have"),
        (
            start,
            || (0..5).map(|_| problem(503, "busy", "later")).collect(),
            5,
            "busy",
            "may have",
        ),
        (
            start,
            reused,
            1,
            "idempotency-key-reused",
            "has already done something",
        ),
        (&["deploy", &model], Vec::new, 1, "not-utf8", "may have"),
    ];
    for (args, replies, exit, code, message) in cases {
        let run = |more: &[&str]| {
            let replies = replies();
            let args = [args, more].concat();
            match replies.is_empty() {
                true => agata("http://127.0.0.1:1", &args),
                false => Fake::new(replies).run(&args),
            }
        };
        // At the same time, because of the pauses.
        let run = &run;
        let [given, given_json, new, new_json] = thread::scope(|scope| {
            [
                &["--idempotency-key", "k1"][..],
                &["--idempotency-key", "k1", "--json"],
                &[],
                &["--json"],
            ]
            .map(|more| scope.spawn(move || run(more)))
            .map(|thread| thread.join().unwrap())
        });
        fails(&given, exit, &[code, earlier, message, "k1"]);
        let error = json_error(&given_json, exit, code);
        assert_eq!(error["earlierRunMayHaveWorked"], true);
        assert_eq!(error["idempotencyKey"], "k1");
        // A new key has no earlier run.
        fails(&new, exit, &[code]);
        assert!(!parts(&new).2.contains(earlier), "{new:?}");
        let error = json_error(&new_json, exit, code);
        assert_eq!(error["earlierRunMayHaveWorked"], false);
    }
    // A key is never shown changed: with another one, it would happen twice.
    for key in ["a:b@c", "a##b", "a$1"] {
        let server = Fake::new(vec![Reply::Drop]);
        let output = server.run(&["start", "p", "--timeout", "1", "--idempotency-key", key]);
        fails(&output, 6, &["with the same --idempotency-key"]);
    }
}

#[test]
fn a_node_that_has_not_taken_the_request_is_asked_again() {
    let old = || problem(400, "idempotency-key-not-supported", "No.");
    let slow = || problem(408, "request-timeout", "Too slow.");
    let server = Fake::new(vec![old(), slow(), started()]);
    prints(
        &server.run(&["start", "p"]),
        &format!("started {ID}: active\n"),
    );
    assert_eq!(server.requests().len(), 3);
    let server = Fake::new((0..9).map(|_| old()).collect());
    let output = server.run(&["start", "p"]);
    fails(&output, 5, &["error[idempotency-key-not-supported]"]);
    assert_eq!(server.requests().len(), 5);
    // It says nothing about an attempt before.
    let server = Fake::new(vec![Reply::Drop, old()]);
    let output = server.run(&["start", "p", "--timeout", "1"]);
    fails(&output, 6, &["unknown-result"]);
}

#[test]
fn errors_of_a_proxy_are_asked_again() {
    let proxy = |status| http(status, "text/html", "", "<html>");
    let server = Fake::new(vec![proxy(502), proxy(503), proxy(504), started()]);
    prints(
        &server.run(&["start", "p"]),
        &format!("started {ID}: active\n"),
    );
    // It may have passed the request on.
    let check = |status| {
        let server = Fake::new(vec![proxy(status)]);
        fails(
            &server.run(&["start", "p", "--timeout", "1"]),
            6,
            &["unknown-result"],
        );
        let server = Fake::new((0..5).map(|_| proxy(status)).collect());
        fails(&server.run(&["tasks"]), 5, &["error[unusable-answer]"]);
        assert_eq!(server.requests().len(), 5);
    };
    // At the same time, because of the pauses. A panic in one of them fails the test.
    thread::scope(|scope| {
        for status in [502, 503, 504] {
            scope.spawn(move || check(status));
        }
    });
}

#[test]
fn a_server_chooses_the_pause_but_not_a_long_one() {
    for (wanted, least, most) in [("1", 1, 4), ("3600", 5, 30)] {
        let wait = format!("Retry-After: {wanted}\r\n");
        let busy = http(
            503,
            "application/problem+json",
            &wait,
            "{\"code\":\"busy\"}",
        );
        let begin = Instant::now();
        let server = Fake::new(vec![busy, ok(200, &json!({"items": []}))]);
        prints(&server.run(&["tasks"]), "no user tasks\n");
        let took = begin.elapsed();
        assert!(took >= Duration::from_secs(least), "{wanted}: {took:?}");
        assert!(took < Duration::from_secs(most), "{wanted}: {took:?}");
    }
}

#[test]
fn an_answer_can_have_any_form_of_http() {
    let list = "{\"items\":[]}";
    let chunked = "HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n";
    let whole = format!(
        "{chunked}5\r\n{}\r\n7\r\n{}\r\n0\r\n\r\n",
        &list[..5],
        &list[5..]
    );
    let old = format!("HTTP/1.0 200 X\r\nContent-Type: application/json\r\n\r\n{list}");
    for text in [whole, old] {
        let server = Fake::new(vec![Reply::Text(text)]);
        prints(&server.run(&["tasks"]), "no user tasks\n");
    }
    // Without the last chunk it is not complete, although it looks like it.
    let cut = || Reply::Text(format!("{chunked}c\r\n{list}\r\n"));
    let server = Fake::new(vec![cut(), ok(200, &json!({"items": []}))]);
    prints(&server.run(&["tasks"]), "no user tasks\n");
    assert_eq!(server.requests().len(), 2);
    let server = Fake::new(vec![Reply::Text(
        "HTTP/1.1 201 X\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"id\"".to_owned(),
    )]);
    let output = server.run(&["start", "p", "--timeout", "1"]);
    fails(&output, 6, &["unknown-result"]);
}

#[test]
fn a_connection_that_closes_while_the_request_is_sent_is_lost() {
    let model = file("hang-up", "a.bpmn", vec![b' '; 8 * 1024 * 1024]);
    let server = Fake::new(vec![Reply::HangUp, ok(201, &json!({"id": ID}))]);
    let output = server.run(&["deploy", &model]);
    prints(&output, "");
    assert_eq!(server.requests().len(), 2);
    let server = Fake::new(vec![Reply::HangUp]);
    fails(&server.run(&["deploy", &model]), 6, &["unknown-result"]);
}

#[test]
fn slow_input_does_not_use_up_the_time_of_the_server() {
    let server = Fake::new(vec![started()]);
    let mut child = command()
        .args(["start", "p", "--vars-file", "-", "--timeout", "1"])
        .args(["--server", &format!("http://{}", server.address)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(1500));
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    let output = child.wait_with_output().unwrap();
    prints(&output, &format!("started {ID}: active\n"));
    // The address comes first: nobody types all of it for nothing.
    let output = agata("nowhere", &["start", "p", "--vars-file", "nowhere.json"]);
    fails(&output, 2, &["address"]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_result_that_cannot_be_written_is_told_on_stderr() {
    let full = |server: &Fake, args: &[&str]| {
        let mut command = command();
        command.args(args);
        command.args(["--server", &format!("http://{}", server.address)]);
        let disk = fs::OpenOptions::new().write(true).open("/dev/full");
        command.stdout(disk.unwrap()).output().unwrap()
    };
    let model = file("full", "a.bpmn", "<a/>");
    type Case<'a> = (&'a [&'a str], fn() -> Reply, &'a str);
    let cases: [Case; 2] = [
        (&["start", "p"], started, "has started the process instance"),
        (
            &["deploy", &model],
            || {
                let definition = json!({"id": ID, "key": "p", "version": 1});
                ok(201, &json!({"id": ID, "definitions": [definition]}))
            },
            "has deployed the files",
        ),
    ];
    for (args, reply, done) in cases {
        for more in [&[][..], &["--json"]] {
            let args = [args, more, &["--idempotency-key", "k1"]].concat();
            let output = full(&Fake::new(vec![reply()]), &args);
            fails(&output, 3, &["cannot write the result", done, ID, "k1"]);
        }
    }
    let output = full(
        &Fake::new(vec![Reply::Drop]),
        &["start", "p", "--timeout", "1", "--json"],
    );
    fails(&output, 3, &["cannot write the result", "unknown whether"]);
    let args = ["start", "p", "--idempotency-key", "a##b"];
    let output = full(&Fake::new(vec![started()]), &args);
    fails(&output, 3, &[ID, "with the given --idempotency-key"]);
}

#[test]
fn long_lists_of_a_server_are_not_kept() {
    // More than was asked for, and far more.
    for (limit, count) in [("2", 3), ("1000", 101), ("1000", 1_000_000)] {
        let items = ["{\"id\":\"\"}"].repeat(count).join(",");
        let page = format!("{{\"items\":[{items}]}}");
        let server = Fake::new(vec![http(200, "application/json", "", &page)]);
        let output = server.run(&["instances", "--limit", limit]);
        fails(&output, 5, &["error[unusable-answer]"]);
    }
    let many = ["{}"].repeat(1_000_000).join(",");
    let model = file("long", "a.bpmn", "<a/>");
    let refused = format!("{{\"code\":\"invalid-model\",\"diagnostics\":[{many}]}}");
    let refused = || http(422, "application/problem+json", "", &refused);
    let output = Fake::new(vec![refused()]).run(&["deploy", &model]);
    fails(
        &output,
        1,
        &["note: more problems that are not listed: 999000"],
    );
    assert_eq!(parts(&output).2.lines().count(), 1002);
    let output = Fake::new(vec![refused()]).run(&["deploy", "--json", &model]);
    let error = json_error(&output, 1, "invalid-model");
    assert_eq!(error["diagnostics"].as_array().map(Vec::len), Some(1000));
    assert_eq!(error["omittedDiagnostics"], 999_000);

    // It has worked, so this is no error.
    let deployed = format!("{{\"id\":\"{ID}\",\"warnings\":[{many}]}}");
    let server = Fake::new(vec![http(201, "application/json", "", &deployed)]);
    let output = server.run(&["deploy", &model]);
    let (code, stdout, _) = parts(&output);
    assert_eq!((code, stdout.lines().count()), (0, 1001));
    assert!(stdout.ends_with("note: more warnings that are not listed: 999000\n"));

    let waiting = ["{\"id\":\"w\"}"].repeat(5000).join(",");
    let shown = format!("{{\"id\":\"{ID}\",\"waiting\":[{waiting}]}}");
    let server = Fake::new(vec![http(200, "application/json", "", &shown)]);
    let output = server.run(&["instance", ID]);
    let (code, stdout, _) = parts(&output);
    assert_eq!((code, stdout.lines().count()), (0, 1004));
    assert!(stdout.ends_with("note: more elements wait\n"));
}

#[test]
fn an_error_of_the_server_is_shown() {
    let server = Fake::new(vec![problem(404, "no-such-instance", "There is none.")]);
    fails(
        &server.run(&["instance", ID]),
        1,
        &["error[no-such-instance]: There is none.\n"],
    );
    let invalid = json!({
        "status": 422, "code": "invalid-model", "title": "T", "detail": "It has errors.",
        "diagnostics": [
            {"file": "a.bpmn", "severity": "error", "code": "c1", "message": "m1", "line": 1, "column": 2},
            {"file": "a.bpmn", "severity": "::fatal", "code": "c2", "message": "m2", "elementId": "E"},
        ],
    });
    let reply = || http(422, "application/problem+json", "", &invalid.to_string());
    let model = file("invalid", "a.bpmn", "<a/>");
    let output = Fake::new(vec![reply()]).run(&["deploy", &model]);
    let (code, _, stderr) = parts(&output);
    assert_eq!(code, 1);
    assert_eq!(
        stderr,
        "error[invalid-model]: It has errors.\n\
         error[c1] at 1:2 in 'a.bpmn': m1\n\
         problem[c2] (element 'E') in 'a.bpmn': m2\n"
    );
    let output = Fake::new(vec![reply()]).run(&["deploy", "--json", &model]);
    let error = json_error(&output, 1, "invalid-model");
    assert_eq!(error["diagnostics"], invalid["diagnostics"]);
    assert_eq!(error["status"], 422);

    let failed = json!({
        "status": 422, "code": "execution-failed", "title": "T", "detail": "No.",
        "elementId": "G", "cause": "condition",
    });
    let reply = http(422, "application/problem+json", "", &failed.to_string());
    let output = Fake::new(vec![reply]).run(&["start", "p"]);
    fails(
        &output,
        1,
        &["error[execution-failed] (element 'G', condition): No."],
    );

    // Busy until the end: it has changed nothing.
    let busy = || problem(503, "busy", "later");
    let server = Fake::new((0..9).map(|_| busy()).collect());
    fails(&server.run(&["start", "p"]), 5, &["error[busy]"]);
    assert_eq!(server.requests().len(), 5);
}

#[test]
fn answers_that_are_not_of_agata_cannot_be_used() {
    let other = Fake::new(vec![started()]);
    let redirect = format!("Location: http://{}/\r\n", other.address);
    for reply in [
        http(302, "text/html", &redirect, ""),
        http(307, "text/html", &redirect, ""),
        http(200, "text/html", "", "<html>"),
        http(404, "text/html", "", "<html>"),
        http(200, "application/json", "", "{\"items\":[7]}"),
        http(
            200,
            "application/json",
            "",
            "{\"items\":[{\"id\":\"\u{1}\"}]}",
        ),
        Reply::Text("SSH-2.0-OpenSSH\r\n".to_owned()),
        Reply::Endless("HTTP/1.1 200 X\r\n\r\n".to_owned()),
        Reply::Endless("HTTP/1.1 200 X\r\nA: ".to_owned()),
    ] {
        let server = Fake::new(vec![reply]);
        fails(&server.run(&["tasks"]), 5, &["error[unusable-answer]"]);
        assert_eq!(server.requests().len(), 1);
    }
    // A redirect has started nothing.
    let server = Fake::new(vec![http(307, "text/html", &redirect, "")]);
    fails(&server.run(&["start", "p"]), 5, &["unusable-answer", "307"]);
    assert!(other.requests().is_empty());

    let deep = format!(
        "{{\"items\":[{{\"id\":\"a\",\"x\":{}{}}}]}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let server = Fake::new(vec![http(200, "application/json", "", &deep)]);
    let output = server.run(&["instances", "--json"]);
    json_error(&output, 5, "unusable-answer");
}

#[test]
fn a_server_that_never_ends_its_answer_is_left_after_the_timeout() {
    let drip = || Reply::Drip("HTTP/1.1 200 X\r\n\r\n".to_owned());
    for (args, reply, code) in [
        (&["tasks"][..], Reply::Silence, 4),
        (&["tasks"], drip(), 4),
        (&["start", "p"], Reply::Silence, 6),
        (&["start", "p"], drip(), 6),
    ] {
        let begin = Instant::now();
        let server = Fake::new(vec![reply]);
        let output = server.run(&[args, &["--timeout", "1"]].concat());
        fails(&output, code, &["1 second"]);
        assert!(begin.elapsed() < Duration::from_secs(20));
    }
}

#[test]
fn text_of_the_server_controls_neither_terminal_nor_json() {
    let evil = "\u{1b}[31m\u{202e}\n##[error]";
    let detail = format!("x{evil}{}", "y".repeat(100_000));
    let output = Fake::new(vec![problem(404, evil, &detail)]).run(&["instance", ID]);
    let (code, _, stderr) = parts(&output);
    assert_eq!(code, 1);
    assert!(!stderr.contains(['\u{1b}', '\u{202e}']) && !stderr.contains("##"));
    assert_eq!(stderr.lines().count(), 1);
    assert!(stderr.len() < 10_000, "{}", stderr.len());

    let mut item = instance("i");
    item["state"] = evil.into();
    // With line breaks between the values, which are no JSON as `\u000a`.
    let page = serde_json::to_string_pretty(&json!({"items": [item], "next": "$(rm x)"})).unwrap();
    let reply = || http(200, "application/json", "", &page);
    let output = Fake::new(vec![reply(), reply()]).run(&["instances", "--limit", "1"]);
    let (_, stdout, _) = parts(&output);
    assert!(!stdout.contains(['\u{1b}', '\u{202e}']) && !stdout.contains("##"));
    // Nobody shall copy this into a shell.
    assert!(!stdout.contains("$(rm") && stdout.contains("--json"));
    let output = Fake::new(vec![reply()]).run(&["instances", "--limit", "1", "--json"]);
    let (_, stdout, _) = parts(&output);
    assert_eq!(stdout.lines().count(), 1);
    assert!(!stdout.contains(['\u{1b}', '\u{202e}']) && !stdout.contains("##"));
    let printed: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(printed["instances"][0]["state"], evil);
}

// The address

#[test]
fn an_address_can_have_a_path_but_no_credentials() {
    let server = Fake::new(vec![ok(200, &json!({"items": []}))]);
    let output = agata(&format!("http://{}/agata/", server.address), &["tasks"]);
    prints(&output, "no user tasks\n");
    let path = "GET /agata/api/v1/user-tasks?limit=50";
    assert_eq!(line(&server.requests()[0]), path);

    for address in [
        "http://ada:s3cr3t@127.0.0.1:1",
        "http://s3cr3t@127.0.0.1:1/",
        "http:ada:s3cr3t@127.0.0.1:1",
        "ada:s3cr3t@127.0.0.1:1",
        "s3cr3t",
        "http://ada:s3cr3t@",
        "http://[s3cr3t",
        "http://127.0.0.1:1/?token=s3cr3t",
        "http://127.0.0.1:1/#s3cr3t",
        "ftp://127.0.0.1/s3cr3t",
        "",
    ] {
        let mut outputs = vec![agata(address, &["tasks"])];
        // An empty variable means the default address, where a test must not go.
        if !address.is_empty() {
            let mut command = command();
            command.arg("tasks").env("AGATA_SERVER", address);
            outputs.push(command.output().unwrap());
        }
        for output in outputs {
            fails(&output, 2, &["address"]);
            assert!(!parts(&output).2.contains("s3cr3t"), "{output:?}");
        }
    }
    // Also not if it is in the wrong place.
    let secret = "http://ada:s3cr3t@127.0.0.1:1";
    let sticks = format!("--serve={secret}");
    for args in [
        &["tasks", secret][..],
        &["tasks", &sticks],
        &["instance", secret],
        &["deploy", secret],
        &[secret],
        &["tasks", "ada:s3cr3t@127.0.0.1:1"],
        &["tasks", "http:ada:s3cr3t@127.0.0.1:1"],
        &["tasks", "ada:s3cr3t with a space@127.0.0.1:1"],
        &["tasks", "--serve=ada:s3cr3t@127.0.0.1:1"],
        &["deploy", "ada:s3cr3t@127.0.0.1"],
        &["start", "p", "--var", secret],
        &["start", "p", "--var", "ada:s3cr3t@127.0.0.1"],
        &["start", "p", "--vars-file", "ada:s3cr3t@127.0.0.1"],
    ] {
        let output = command().args(args).output().unwrap();
        let (code, stdout, stderr) = parts(&output);
        assert!(code == 2 || code == 3, "{stderr}");
        assert!(!stdout.contains("s3cr3t") && !stderr.contains("s3cr3t"));
    }
    // A server can repeat it.
    for text in ["ada:s3cr3t@127.0.0.1:1", secret] {
        let refused = || problem(404, "no-such-definition", &format!("There is no '{text}'."));
        let output = Fake::new(vec![refused()]).run(&["start", text]);
        fails(&output, 1, &["…@127.0.0.1:1'."]);
        assert!(!parts(&output).2.contains("s3cr3t"), "{output:?}");
        let output = Fake::new(vec![refused()]).run(&["start", text, "--json"]);
        json_error(&output, 1, "no-such-definition");
        assert!(!parts(&output).1.contains("s3cr3t"), "{output:?}");
    }
    // Other texts stay as they are.
    let text = "ask ada@example.com at 10:30, see http://example.com/a:b";
    let output = Fake::new(vec![problem(404, "x", text)]).run(&["instance", ID]);
    fails(&output, 1, &[text]);
    let output = command().args(["tasks", "ada@example.com"]).output();
    fails(&output.unwrap(), 2, &["ada@example.com"]);
    // The path can be a secret, too, and is not repeated.
    let output = agata("http://127.0.0.1:1/s3cr3t", &["tasks"]);
    fails(&output, 4, &["http://127.0.0.1:1"]);
    assert!(!parts(&output).2.contains("s3cr3t"));
}

#[test]
fn an_ipv6_address_works() {
    // Not every computer has IPv6.
    let Ok(listener) = TcpListener::bind("[::1]:0") else {
        return;
    };
    let address = listener.local_addr().unwrap();
    let served = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&mut stream);
        answer(&mut stream, ok(200, &json!({"items": []})));
        request
    });
    prints(
        &agata(&format!("http://{address}"), &["tasks"]),
        "no user tasks\n",
    );
    let request = served.join().unwrap();
    assert_eq!(header(&request, "host"), Some(&*address.to_string()));
}

// TLS

/// The certificate and its key are only for these tests, and valid until 2126. The key of
/// `ca.pem` is not kept, so nobody can make another certificate with it.
fn tls_file(name: &str) -> PathBuf {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tls");
    tests.join(name)
}

/// A server with a certificate for 127.0.0.1 that answers once.
fn tls_server() -> SocketAddr {
    let certificate = CertificateDer::from_pem_file(tls_file("server.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_file(tls_file("server.key")).unwrap();
    #[expect(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let session = rustls::ServerConnection::new(Arc::new(config)).unwrap();
        let mut stream = rustls::StreamOwned::new(session, stream);
        read_request(&mut stream);
        if let Reply::Text(text) = ok(200, &json!({"items": []})) {
            let _ = stream.write_all(text.as_bytes());
        }
        stream.conn.send_close_notify();
        let _ = stream.flush();
    });
    address
}

#[test]
fn https_trusts_only_known_certificates() {
    let ca = tls_file("ca.pem");
    let ca = ca.to_str().unwrap();
    let address = format!("https://{}", tls_server());
    prints(
        &agata(&address, &["tasks", "--ca-file", ca]),
        "no user tasks\n",
    );
    let address = format!("https://{}", tls_server());
    let output = command()
        .args(["tasks", "--server", &address])
        .env("AGATA_CA_FILE", ca)
        .output()
        .unwrap();
    prints(&output, "no user tasks\n");

    let address = format!("https://{}", tls_server());
    fails(
        &agata(&address, &["tasks"]),
        4,
        &["server-not-reachable", "certificate"],
    );
    // It is only for https, and an option without an effect is a mistake.
    let output = agata("http://127.0.0.1:1", &["tasks", "--ca-file", ca]);
    fails(&output, 2, &["--ca-file", "https"]);
    let server = Fake::new(vec![ok(200, &json!({"items": []}))]);
    let output = command()
        .args(["tasks", "--server", &format!("http://{}", server.address)])
        .env("AGATA_CA_FILE", "nowhere.pem")
        .output()
        .unwrap();
    prints(&output, "no user tasks\n");
    // The certificate is for 127.0.0.1 only.
    let port = tls_server().port();
    let address = format!("https://localhost:{port}");
    let output = agata(&address, &["tasks", "--ca-file", ca]);
    fails(&output, 4, &["server-not-reachable", "not valid for name"]);
    // A server without TLS.
    let server = Fake::new(vec![ok(200, &json!({"items": []}))]);
    let address = format!("https://{}", server.address);
    let output = agata(&address, &["start", "p", "--timeout", "2"]);
    fails(&output, 4, &["server-not-reachable"]);

    let model = file("ca", "none.pem", "s3cr3t");
    let output = agata(&address, &["tasks", "--ca-file", &model]);
    fails(&output, 2, &["certificate"]);
    let output = agata(&address, &["tasks", "--ca-file", "nowhere.pem"]);
    fails(&output, 3, &["nowhere.pem"]);
}
