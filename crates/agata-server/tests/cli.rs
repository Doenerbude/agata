//! `agata check` and `agata feel` as a user runs them (API-9, DEP-3, NFR-15;
//! ADR-0051). The exact outputs are the interface described in `docs/cli.md`.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

/// A directory of its own for the test `name`.
fn dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn file(test: &str, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
    let path = dir(test).join(name);
    fs::write(&path, content).unwrap();
    path
}

fn agata() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agata"));
    command.stdin(Stdio::null());
    command
}

fn feel(args: &[&str]) -> Output {
    agata().arg("feel").args(args).output().unwrap()
}

fn with_stdin(mut command: Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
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
fn prints(output: &Output, code: i32, stdout: &str) {
    assert_eq!(parts(output), (code, stdout, ""));
}

/// Fails with `code`, a message on stderr and nothing on stdout.
#[track_caller]
fn fails(output: &Output, code: i32, message: &str) {
    let (found, stdout, stderr) = parts(output);
    assert_eq!((found, stdout), (code, ""), "{stderr}");
    assert!(stderr.contains(message), "{stderr}");
}

fn model(body: &str) -> String {
    format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
{body}
</bpmn:process>
</bpmn:definitions>"#
    )
}

fn user_task(assignee: &str) -> String {
    model(&format!(
        r#"<bpmn:userTask id="T" agata:assignee="{assignee}"/>"#
    ))
}

#[test]
fn check_accepts_a_good_model() {
    let path = file("good", "good.bpmn", user_task("=owner"));
    let output = agata()
        .current_dir(dir("good"))
        .args(["check", "good.bpmn"])
        .output()
        .unwrap();
    prints(&output, 0, "good.bpmn: no problems\n");
    let output = agata()
        .arg("check")
        .arg(path)
        .arg("--json")
        .output()
        .unwrap();
    prints(
        &output,
        0,
        "{\"version\":1,\"valid\":true,\"unchecked\":0,\"problems\":[]}\n",
    );
}

#[test]
fn check_reports_errors_of_the_parser_and_of_feel() {
    file("bad", "feel.bpmn", user_task("=nope(1)"));
    file("bad", "bpmn.bpmn", model(r#"<bpmn:userTask id="U"/>"#));
    let check = |args: &[&str]| {
        agata()
            .current_dir(dir("bad"))
            .arg("check")
            .args(args)
            .output()
            .unwrap()
    };
    prints(
        &check(&["feel.bpmn"]),
        1,
        "error[feel-unknown-function] at 5:40 (element 'T'): there is no function `nope`\n\
         feel.bpmn: 1 error, 0 warnings\n",
    );
    prints(
        &check(&["--json", "feel.bpmn"]),
        1,
        "{\"version\":1,\"valid\":false,\"unchecked\":0,\"problems\":[{\
         \"code\":\"feel-unknown-function\",\"severity\":\"error\",\"element\":\"T\",\
         \"line\":5,\"column\":40,\"message\":\"there is no function `nope`\"}]}\n",
    );
    let output = check(&["--json", "bpmn.bpmn"]);
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 1);
    let report: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(report["problems"][0]["code"], "unresolved-reference");
}

/// Warnings of the parser and errors of FEEL are in document order, and
/// warnings alone are no failure.
#[test]
fn check_merges_warnings_and_errors() {
    let warned = r#"<bpmn:userTask id="T"/><bpmn:userTask id="U"/>"#;
    let path = file("warned", "warned.bpmn", model(warned));
    let output = agata().arg("check").arg(path).output().unwrap();
    let (code, stdout, stderr) = parts(&output);
    assert_eq!((code, stderr), (0, ""));
    assert!(stdout.starts_with("warning[unreachable]"), "{stdout}");
    assert!(stdout.ends_with("0 errors, 1 warning\n"), "{stdout}");

    let both = "<bpmn:userTask id=\"U\"/>\n<bpmn:userTask id=\"T\" agata:assignee=\"=(\"/>\n<bpmn:userTask id=\"V\"/>";
    let path = file("warned", "both.bpmn", model(both));
    let output = agata()
        .args(["check", "--json"])
        .arg(path)
        .output()
        .unwrap();
    let (code, stdout, _) = parts(&output);
    let report: Value = serde_json::from_str(stdout).unwrap();
    let elements: Vec<_> = report["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["element"].as_str().unwrap())
        .collect();
    assert_eq!((code, elements), (1, vec!["U", "T", "V"]));
}

#[test]
fn check_says_what_it_did_not_check() {
    let path = file("juel", "juel.bpmn", user_task("${owner}"));
    let output = agata().arg("check").arg(&path).output().unwrap();
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("1 JUEL expression was not checked"),
        "{stdout}"
    );
    let output = agata()
        .args(["check", "--json"])
        .arg(&path)
        .output()
        .unwrap();
    let report: Value = serde_json::from_str(parts(&output).1).unwrap();
    assert_eq!(report["unchecked"], 1);
}

#[test]
fn check_reads_stdin() {
    let mut command = agata();
    command.args(["check", "-"]);
    let output = with_stdin(command, user_task("=owner").as_bytes());
    prints(&output, 0, "<stdin>: no problems\n");
}

#[test]
fn a_file_that_cannot_be_read_has_its_own_exit_code() {
    let dir = dir("unreadable");
    for args in [
        &["check", "missing.bpmn"][..],
        &["check", "--json", "missing.bpmn"],
        &["check", "."],
        &["feel", "1", "--vars-file", "missing.json"],
    ] {
        let output = agata().current_dir(&dir).args(args).output().unwrap();
        fails(&output, 3, "cannot read '");
    }
}

/// NFR-15: one byte over the limit of the parser is enough, and no more of
/// the file is read.
#[test]
fn check_limits_the_file_size() {
    let path = file("size", "large.bpmn", vec![b' '; 10 * 1024 * 1024 + 1]);
    let output = agata()
        .args(["check", "--json"])
        .arg(path)
        .output()
        .unwrap();
    let (code, stdout, _) = parts(&output);
    let report: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(code, 1);
    assert_eq!(report["problems"][0]["code"], "limit-size");
    // The real size is unknown, because the file is not read to its end.
    let message = "the document is larger than 10485760 bytes";
    assert_eq!(report["problems"][0]["message"], message);
}

/// Neither the configuration nor the environment of the server matters.
#[test]
fn commands_ignore_the_server_configuration() {
    file("config", "agata.toml", "not [ toml");
    let output = agata()
        .current_dir(dir("config"))
        .env("AGATA_BIND", "nonsense")
        .env("AGATA_MAX_CONNECTIONS", "many")
        .env("AGATA_DATABASE_URL", "nonsense")
        .env("RUST_LOG", "trace")
        .args(["feel", "1 + 2"])
        .output()
        .unwrap();
    prints(&output, 0, "3\n");
}

#[test]
fn wrong_usage_keeps_the_code_of_clap() {
    fails(&feel(&[]), 2, "Usage");
    fails(&agata().arg("check").output().unwrap(), 2, "Usage");
    let both = feel(&["1", "--vars", "{}", "--vars-file", "x"]);
    fails(&both, 2, "cannot be used with");
}

#[test]
fn feel_prints_the_result_as_feel() {
    for (expression, text) in [
        ("1 + 2", "3\n"),
        ("-1 - 2", "-3\n"),
        (r#""a" + "b""#, "\"ab\"\n"),
        (r#"{a: [1, null], d: date("2026-01-02")}"#, {
            "{\"a\": [1, null], \"d\": @\"2026-01-02\"}\n"
        }),
        ("[1..3)", "[1..3)\n"),
    ] {
        prints(&feel(&[expression]), 0, text);
    }
}

#[test]
fn feel_prints_the_result_as_json() {
    for (expression, kind, value) in [
        ("null", "null", "null"),
        ("1 < 2", "boolean", "true"),
        ("0.1 + 0.2", "number", "0.3"),
        ("-1 / 4", "number", "-0.25"),
        (r#""a""#, "string", r#""a""#),
        (r#"@"2026-01-02""#, "date", r#""2026-01-02""#),
        (r#"@"P1DT2H""#, "days and time duration", r#""P1DT2H""#),
        (r#"{b: 1, a: ["x"]}"#, "context", r#"{"b":1,"a":["x"]}"#),
        ("[1..3)", "range", r#""[1..3)""#),
    ] {
        let expected = format!(
            "{{\"version\":1,\"valid\":true,\"type\":\"{kind}\",\"value\":{value},\"problems\":[]}}\n"
        );
        prints(&feel(&[expression, "--json"]), 0, &expected);
    }
}

#[test]
fn feel_shows_warnings_and_errors() {
    prints(
        &feel(&["amuont"]),
        0,
        "null\nwarning[feel-unknown-variable] at 1:1: there is no variable `amuont`\n",
    );
    let output = feel(&["1 +\n nope()", "--json"]);
    prints(
        &output,
        1,
        "{\"version\":1,\"valid\":false,\"problems\":[{\"code\":\"feel-unknown-function\",\
         \"severity\":\"error\",\"element\":null,\"line\":2,\"column\":2,\
         \"message\":\"there is no function `nope`\"}]}\n",
    );
    let (code, stdout) = {
        let output = feel(&["1 +"]);
        let (code, stdout, _) = parts(&output);
        (code, stdout.to_owned())
    };
    assert_eq!(code, 1);
    assert!(
        stdout.starts_with("error[feel-syntax] at 1:4: "),
        "{stdout}"
    );
}

/// ADR-0037: the limits of the engine stop an evaluation.
#[test]
fn feel_has_the_limits_of_the_engine() {
    let output = feel(&["count(for a in 1..10000, b in 1..10000 return a)"]);
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 1);
    assert!(stdout.starts_with("error[feel-limit]: "), "{stdout}");
}

#[test]
fn feel_reads_variables() {
    let vars = r#"{"amount": 12.50, "who": {"name": "Ann", "tags": ["a", true, null]}, "first name": "x"}"#;
    let cases = [
        ("amount * 2", "25\n"),
        ("who.tags", "[\"a\", true, null]\n"),
        ("`first name`", "\"x\"\n"),
    ];
    // PowerShell writes a byte order mark.
    let path = file("vars", "vars.json", format!("\u{FEFF}{vars}"));
    for (expression, text) in cases {
        prints(&feel(&[expression, "--vars", vars]), 0, text);
        let from_file = ["--vars-file", path.to_str().unwrap()];
        prints(&feel(&[&[expression][..], &from_file].concat()), 0, text);
    }
    let mut command = agata();
    command.args(["feel", "amount", "--vars-file", "-"]);
    prints(&with_stdin(command, vars.as_bytes()), 0, "12.5\n");
}

/// Numbers do not go through `f64`.
#[test]
fn numbers_keep_their_digits() {
    let digits = "1234567890.123456789012345678901234";
    let vars = format!("{{\"n\": {digits}, \"e\": 1E+2, \"z\": -0.0}}");
    prints(&feel(&["n", "--vars", &vars]), 0, &format!("{digits}\n"));
    prints(&feel(&["[e, z]", "--vars", &vars]), 0, "[100, 0]\n");
    let output = feel(&["n", "--json", "--vars", &vars]);
    assert!(parts(&output).1.contains(&format!("\"value\":{digits},")));
    let too_long = format!("{{\"n\": {digits}5}}");
    fails(&feel(&["n", "--vars", &too_long]), 2, "34 digits");
}

#[test]
fn invalid_variables_are_wrong_usage() {
    for (vars, message) in [
        ("{", "not valid JSON"),
        ("{} x", "not valid JSON"),
        ("[1]", "not a JSON object"),
        ("7", "not a JSON object"),
        (r#"{"a": 1, "a": 2}"#, "same key twice"),
        (r#"{"a": {"b": 1, "b": 2}}"#, "same key twice"),
        (r#"{"a": "\ud800"}"#, "not valid JSON"),
        (r#"{"a": 1e99999}"#, "supported range"),
    ] {
        fails(&feel(&["1", "--vars", vars]), 2, message);
    }
    let path = file("invalid", "latin1.json", b"{\"a\": \"\xE4\"}");
    fails(
        &feel(&["1", "--vars-file", path.to_str().unwrap()]),
        2,
        "not UTF-8",
    );
}

/// NFR-15: depth, file size and number of values are limited.
#[test]
fn variables_are_limited() {
    let deep = |n| format!("{{\"a\": {}1{}}}", "[".repeat(n), "]".repeat(n));
    prints(&feel(&["1", "--vars", &deep(100)]), 0, "1\n");
    fails(&feel(&["1", "--vars", &deep(5_000)]), 2, "too deeply");

    let from_file = |name: &str, content: String| {
        let path = file("limits", name, content);
        feel(&["1", "--vars-file", path.to_str().unwrap()])
    };
    let limit = 16 * 1024 * 1024;
    let large = from_file("large.json", " ".repeat(limit + 1));
    fails(&large, 2, "larger than 16777216 bytes");
    let many = format!("{{\"a\": [{}0]}}", "0,".repeat(limit / 16));
    let many = from_file("many.json", many);
    fails(&many, 2, "larger than 16777216 bytes");
}

/// Whether text can reach a terminal as it is.
#[track_caller]
fn is_harmless(output: &Output) {
    let (_, stdout, stderr) = parts(output);
    let unsafe_char = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}')
    };
    assert!(!stdout.contains(unsafe_char), "{stdout:?}");
    assert!(!stderr.contains(unsafe_char), "{stderr:?}");
}

/// NFR-15: neither a model nor a value can control the terminal.
#[test]
fn output_cannot_control_the_terminal() {
    // XML allows C1 control characters, and U+009B starts a sequence.
    let hostile = "x\u{9b}31m\u{202E}";
    let id = format!(r#"<bpmn:userTask id="T"/><bpmn:userTask id="{hostile}"/>"#);
    let name = user_task(&format!("={hostile}("));
    for (i, model) in [model(&id), name].into_iter().enumerate() {
        let path = file("hostile", &format!("{i}.bpmn"), model);
        for args in [&["check"][..], &["check", "--json"]] {
            let output = agata().args(args).arg(&path).output().unwrap();
            is_harmless(&output);
            assert_eq!(output.status.code(), Some(1));
        }
    }

    let vars = json!({ "a": "\u{1b}[31m\u{9b}\u{202E}\u{E0001}\n" }).to_string();
    let text = r#""\u001b[31m\u009b\u202e\udb40\udc01\n""#;
    let output = feel(&["a", "--vars", &vars]);
    is_harmless(&output);
    prints(&output, 0, &format!("{text}\n"));
    // The text is valid FEEL for the same value.
    prints(
        &feel(&[&format!("a = {text}"), "--vars", &vars]),
        0,
        "true\n",
    );
    let output = feel(&["{(a): a}", "--json", "--vars", &vars]);
    is_harmless(&output);
    let output = feel(&["a", "--json", "--vars", &vars]);
    is_harmless(&output);
    let report: Value = serde_json::from_str(parts(&output).1).unwrap();
    assert_eq!(report["value"], "\u{1b}[31m\u{9b}\u{202E}\u{E0001}\n");

    let output = agata()
        .args(["check", "no\u{1b}[31m\u{202E}.bpmn"])
        .output()
        .unwrap();
    is_harmless(&output);
    fails(&output, 3, "no\\u001b[31m\\u202e.bpmn");
}
