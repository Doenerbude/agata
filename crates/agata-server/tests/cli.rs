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
    // No test may reach a real database, even if a command starts the server.
    command
        .stdin(Stdio::null())
        .env("AGATA_DATABASE_URL", "postgres://127.0.0.1:1/none");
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
    prints(&output, 0, "checked good.bpmn: no problems\n");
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
         checked feel.bpmn: 1 error, 0 warnings\n",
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
    // Nobody counted the expressions.
    assert_eq!(report["unchecked"], Value::Null);
    let output = check(&["bpmn.bpmn"]);
    let (_, stdout, _) = parts(&output);
    assert!(stdout.contains("\nnote: the expressions were not checked\n"));
    assert!(stdout.ends_with(", expressions not checked\n"), "{stdout}");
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

/// What a deployment refuses because of the model alone is an error here, too.
#[test]
fn check_reports_what_a_deployment_refuses() {
    let decision = model("<bpmn:businessRuleTask id=\"T\" agata:decisionRef=\"d\"/>");
    let path = file("refused", "decision.bpmn", decision);
    let output = agata()
        .args(["check", "--json"])
        .arg(path)
        .output()
        .unwrap();
    prints(
        &output,
        1,
        "{\"version\":1,\"valid\":false,\"unchecked\":0,\"problems\":[{\
         \"code\":\"unsupported-element\",\"severity\":\"error\",\"element\":\"T\",\
         \"line\":5,\"column\":null,\
         \"message\":\"a DMN decision is not supported yet\"}]}\n",
    );
    let output = agata()
        .current_dir(dir("refused"))
        .args(["check", "decision.bpmn"])
        .output()
        .unwrap();
    // A deployment knows only the line.
    prints(
        &output,
        1,
        "error[unsupported-element] at 5 (element 'T'): a DMN decision is not supported yet\n\
         checked decision.bpmn: 1 error, 0 warnings\n",
    );

    let none = user_task("=owner").replace("\"true\"", "\"false\"");
    let path = file("refused", "none.bpmn", none);
    let output = agata().arg("check").arg(path).output().unwrap();
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 1, "{stdout}");
    assert!(stdout.contains("error[no-executable-process]"), "{stdout}");
}

/// Warnings make room for errors, and the last problem says that some are missing.
#[test]
fn check_lists_a_limited_number_of_problems() {
    let mut nodes: String = (0..250)
        .map(|n| format!("<bpmn:userTask id=\"U{n}\"/>\n"))
        .collect();
    nodes += "<bpmn:businessRuleTask id=\"T\" agata:decisionRef=\"d\"/>";
    let path = file("many", "many.bpmn", model(&nodes));
    let output = agata()
        .args(["check", "--json"])
        .arg(&path)
        .output()
        .unwrap();
    let (code, stdout, _) = parts(&output);
    let report: Value = serde_json::from_str(stdout).unwrap();
    let problems = report["problems"].as_array().unwrap();
    assert_eq!((code, problems.len()), (1, 201));
    let code_and_severity = |at: usize| (&problems[at]["code"], &problems[at]["severity"]);
    assert_eq!(
        code_and_severity(199),
        (&json!("unsupported-element"), &json!("error"))
    );
    assert_eq!(
        code_and_severity(200),
        (&json!("too-many-diagnostics"), &json!("warning"))
    );
    assert!(problems[..199].iter().all(|p| p["code"] == "unreachable"));
}

/// The expressions are not checked then, but the parser has read the file.
#[test]
fn check_limits_the_number_of_processes() {
    let mut processes = "<bpmn:userTask id=\"U\"/>".to_owned();
    for n in 0..1000 {
        processes += &format!(
            "</bpmn:process>\n<bpmn:process id=\"P{n}\" isExecutable=\"true\"><bpmn:startEvent id=\"S{n}\"/>"
        );
    }
    let nodes = format!("<bpmn:userTask id=\"T\"/>{processes}");
    let path = file("processes", "processes.bpmn", model(&nodes));
    let output = agata()
        .args(["check", "--json"])
        .arg(path)
        .output()
        .unwrap();
    let (code, stdout, _) = parts(&output);
    let report: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!((code, &report["unchecked"]), (1, &Value::Null));
    let codes: Vec<_> = report["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["unreachable", "limit-size"]);
}

#[test]
fn check_translates_juel() {
    let path = file("juel", "good.bpmn", user_task("${owner}"));
    let output = agata()
        .args(["check", "--json", "--strict-expressions"])
        .arg(path)
        .output()
        .unwrap();
    prints(
        &output,
        0,
        "{\"version\":1,\"valid\":true,\"unchecked\":0,\"problems\":[]}\n",
    );
}

/// ADR-0077, ADR-0085: a wrong timer is an error here, as in a deployment. JUEL without a
/// translation is one also without `--strict-expressions`.
#[test]
fn check_finds_wrong_timers() {
    for (definition, problem) in [
        ("<bpmn:timeDuration>PT5M</bpmn:timeDuration>", None),
        (
            "<bpmn:timeDuration>5 minutes</bpmn:timeDuration>",
            Some("write a duration such as PT15M"),
        ),
        (
            "<bpmn:timeDate>${calendar.next(id)}</bpmn:timeDate>",
            Some("JUEL"),
        ),
        (
            "<bpmn:timeCycle>R3/PT5M</bpmn:timeCycle>",
            Some("planned: M5"),
        ),
    ] {
        let path = file(
            "timers",
            "timer.bpmn",
            format!(
                r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="t">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/><bpmn:intermediateCatchEvent id="T"><bpmn:timerEventDefinition>{definition}</bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>
<bpmn:sequenceFlow id="f" sourceRef="S" targetRef="T"/></bpmn:process></bpmn:definitions>"#
            ),
        );
        let output = agata().arg("check").arg(path).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(i32::from(problem.is_some())),
            "{text}"
        );
        if let Some(problem) = problem {
            assert!(text.contains(problem) && text.contains("'T'"), "{text}");
        }
    }
}

/// ADR-0077 point 8: the timer of a process is evaluated without variables, here and in a
/// deployment.
#[test]
fn check_evaluates_start_timers() {
    for (cycle, code, problem) in [
        ("0 0 9 * * MON-FRI", 0, None),
        ("R/PT1H", 0, None),
        ("0 0 9 * * 1", 0, Some("such as MON")),
        ("R3/2020-01-01T00:00:00Z/PT1H", 0, Some("never starts")),
        ("0 0 9 30 2 *", 1, Some("50 years")),
        ("${every}", 1, Some("'S'")),
    ] {
        let path = file(
            "start-timers",
            "timer.bpmn",
            format!(
                r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="t">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"><bpmn:timerEventDefinition><bpmn:timeCycle>{cycle}</bpmn:timeCycle></bpmn:timerEventDefinition></bpmn:startEvent></bpmn:process></bpmn:definitions>"#
            ),
        );
        let output = agata().arg("check").arg(path).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{text}");
        match problem {
            Some(problem) => assert!(text.contains(problem), "{text}"),
            None => assert!(!text.contains("warning"), "{text}"),
        }
    }
}

/// `unchecked` counts only JUEL without a translation: not the text, which is
/// translated with a warning, and not the syntax error, which was found.
#[test]
fn check_says_what_it_did_not_check() {
    let tasks = ["${users.find(id)}", "order-${id}", "${id}", "=id"]
        .iter()
        .enumerate()
        .map(|(i, source)| format!("<bpmn:userTask id=\"T{i}\" agata:assignee=\"{source}\"/>\n"))
        .collect::<String>();
    let flows = "<bpmn:sequenceFlow id=\"F0\" sourceRef=\"S\" targetRef=\"T0\"/>\
        <bpmn:sequenceFlow id=\"F1\" sourceRef=\"S\" targetRef=\"T1\"/>\
        <bpmn:sequenceFlow id=\"F2\" sourceRef=\"S\" targetRef=\"T2\"/>\
        <bpmn:sequenceFlow id=\"F3\" sourceRef=\"S\" targetRef=\"T3\"/>";
    let mixed = model(&(tasks + flows)).replace("targetRef=\"T\"", "targetRef=\"T0\"");
    file("juel", "mixed.bpmn", &mixed);
    file("juel", "broken.bpmn", user_task("${owner +}"));
    let check = |args: &[&str]| {
        agata()
            .current_dir(dir("juel"))
            .arg("check")
            .args(args)
            .output()
            .unwrap()
    };
    let rest = "warning[juel-text-format] at 6:40 (element 'T1'): \
         dates and some numbers look different in text than in Camunda 7\n\
         note: 1 JUEL expression has no translation to FEEL and fails when it is evaluated\n";
    let output = check(&["mixed.bpmn"]);
    let (code, stdout, stderr) = parts(&output);
    assert_eq!((code, stderr), (0, ""));
    let first = "warning[juel-untranslatable] at 5:48 (element 'T0'): ";
    assert!(stdout.starts_with(first), "{stdout}");
    let end = "checked mixed.bpmn: 0 errors, 2 warnings, 1 JUEL expression not translated\n";
    assert!(stdout.ends_with(&(rest.to_owned() + end)), "{stdout}");

    let output = check(&["mixed.bpmn", "--strict-expressions"]);
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 1);
    assert!(stdout.starts_with("error[juel-untranslatable]"), "{stdout}");
    let end = "checked mixed.bpmn: 1 error, 1 warning, 1 JUEL expression not translated\n";
    assert!(stdout.ends_with(&(rest.to_owned() + end)), "{stdout}");

    let report = |args: &[&str]| -> (i32, Value) {
        let output = check(args);
        let (code, stdout, _) = parts(&output);
        (code, serde_json::from_str(stdout).unwrap())
    };
    let (code, json) = report(&["--json", "mixed.bpmn"]);
    assert_eq!((code, &json["valid"]), (0, &json!(true)));
    assert_eq!(json["unchecked"], 1);
    assert_eq!(json["problems"][0]["code"], "juel-untranslatable");
    assert_eq!(json["problems"][0]["severity"], "warning");
    let (code, json) = report(&["--json", "--strict-expressions", "mixed.bpmn"]);
    assert_eq!((code, &json["valid"]), (1, &json!(false)));
    assert_eq!(json["unchecked"], 1);

    let (code, json) = report(&["--json", "broken.bpmn"]);
    assert_eq!((code, &json["unchecked"]), (1, &json!(0)));
    assert_eq!(json["problems"][0]["code"], "juel-syntax");
    assert_eq!(json["problems"][0]["severity"], "error");
}

/// NFR-15: `unchecked` keeps counting only JUEL (ADR-0050). The text names all
/// expressions behind the limit.
#[test]
fn check_says_what_is_behind_the_limit() {
    let feel = format!("=\"{}\"", "a".repeat(60_000)).replace('"', "&quot;");
    let mut sources = vec!["${f()}"];
    sources.extend(vec![feel.as_str(); 18]);
    sources.push("${id}");
    let tasks: String = sources
        .iter()
        .enumerate()
        .map(|(i, source)| {
            format!(
                "<bpmn:userTask id=\"T{i}\" agata:assignee=\"{source}\"/>\n\
                 <bpmn:sequenceFlow id=\"F{i}\" sourceRef=\"S\" targetRef=\"T{i}\"/>\n"
            )
        })
        .collect();
    let content = model(&tasks).replace("targetRef=\"T\"", "targetRef=\"T0\"");
    let path = file("behind", "behind.bpmn", content);
    let output = agata()
        .current_dir(dir("behind"))
        .args(["check", "behind.bpmn"])
        .output()
        .unwrap();
    let (code, stdout, _) = parts(&output);
    assert_eq!(code, 1);
    let end = "note: 1 JUEL expression has no translation to FEEL and fails when it is evaluated\n\
         note: 2 expressions were not checked, because the model has too much text in expressions\n\
         checked behind.bpmn: 1 error, 1 warning, \
         1 JUEL expression not translated, 2 expressions not checked\n";
    assert!(stdout.ends_with(end), "{stdout}");
    let output = agata()
        .args(["check", "--json"])
        .arg(path)
        .output()
        .unwrap();
    let json: Value = serde_json::from_str(parts(&output).1).unwrap();
    // The call and `${id}`, but not the skipped FEEL.
    assert_eq!(json["unchecked"], 2);
    assert_eq!(json["problems"][1]["code"], "feel-limit");
}

#[test]
fn check_reads_stdin() {
    let mut command = agata();
    command.args(["check", "-"]);
    let output = with_stdin(command, user_task("=owner").as_bytes());
    prints(&output, 0, "checked <stdin>: no problems\n");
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
    for value in ["", "secret.toml"] {
        let run = |args: &[&str]| {
            let output = agata()
                .env("AGATA_CONFIG", value)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "{args:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        assert_eq!(run(&["feel", "1 + 2"]), "3\n");
        for command in ["check", "feel"] {
            assert!(!run(&[command, "--help"]).contains("--config"));
        }
        for args in [
            &["--help"][..],
            &["serve", "--help"],
            &["migrate", "--help"],
        ] {
            let help = run(args);
            assert!(
                help.contains("--config") && !help.contains("secret"),
                "{help}"
            );
        }
    }
}

/// The option works before and after the command, and before the variable.
#[test]
fn the_server_still_reads_its_configuration() {
    let broken = file("server", "broken.toml", "not [ toml");
    let fine = file("server", "fine.toml", "");
    let broken = broken.to_str().unwrap();
    for args in [
        &["--config", broken][..],
        &["-c", broken, "serve"],
        &["serve", "--config", broken],
        &["migrate", "-c", broken],
    ] {
        let output = agata()
            .env("AGATA_CONFIG", &fine)
            .args(args)
            .output()
            .unwrap();
        fails(&output, 1, "loading configuration");
    }
    let output = agata().env("AGATA_CONFIG", broken).output().unwrap();
    fails(&output, 1, "loading configuration");
}

/// The URL of the database is wrong, so no server ever listens.
#[test]
fn others_reach_the_server_only_with_a_permission() {
    for address in ["0.0.0.0:0", "[::]:0"] {
        let start = |permission: &str| {
            let mut command = agata();
            command
                .current_dir(dir("open"))
                .env("AGATA_DATABASE_URL", "none")
                .env("AGATA_BIND", address)
                .env("AGATA_ALLOW_UNAUTHENTICATED", permission);
            command.output().unwrap()
        };
        let refused = start("false");
        let (code, stdout, stderr) = parts(&refused);
        assert_eq!(code, 1);
        assert!(stderr.contains("allow_unauthenticated"), "{stderr}");
        assert!(!stdout.contains("there is no sign-in yet"), "{stdout}");

        // It warns, and goes on until it needs the database.
        let allowed = start("true");
        let (code, stdout, stderr) = parts(&allowed);
        assert_eq!(code, 1);
        assert!(stdout.contains("there is no sign-in yet"), "{stdout}");
        assert!(stderr.contains("starting engine"), "{stderr}");
    }
}

#[test]
fn settings_can_be_lists_in_the_environment() {
    let mut command = agata();
    command.current_dir(dir("lists")).env(
        "AGATA_ALLOWED_HOSTS",
        r#"["agata.internal", "http://wrong"]"#,
    );
    let output = command.output().unwrap();
    let (code, _, stderr) = parts(&output);
    assert_eq!(code, 1);
    assert!(stderr.contains("http://wrong"), "{stderr}");
}

/// The URL of the database is wrong, so an error of the time zone comes before it.
#[test]
fn an_unknown_time_zone_stops_the_start() {
    let start = |zone: &str| {
        let mut command = agata();
        command
            .current_dir(dir("zone"))
            .env("AGATA_DATABASE_URL", "none")
            .env("AGATA_TIME_ZONE", zone);
        command.output().unwrap()
    };
    for zone in ["Europe/Nowhere", "CEST", "+02:00", "Z", "local", ""] {
        let output = start(zone);
        fails(&output, 1, &format!("'{zone}' is not a known time zone"));
        let (_, _, stderr) = parts(&output);
        assert!(stderr.contains("TIME_ZONE"), "{stderr}");
        assert!(!stderr.contains("starting engine"), "{stderr}");
    }
    fails(&start("a\u{202e}b"), 1, r"'a\u{202E}b' is not");

    for (zone, name) in [
        ("Europe/Berlin", "Europe/Berlin"),
        ("europe/berlin", "Europe/Berlin"),
        ("UTC", "UTC"),
    ] {
        let output = start(zone);
        let (code, stdout, stderr) = parts(&output);
        assert_eq!(code, 1);
        let line = stdout.lines().find(|line| line.contains("time zone"));
        assert!(line.is_some_and(|line| line.contains(name)), "{stdout}");
        assert!(stderr.contains("starting engine"), "{stderr}");
    }
}

#[test]
fn the_time_zone_can_be_in_the_file() {
    let wrong = file("zone", "wrong.toml", "time_zone = \"Mars/Base\"");
    let output = agata().arg("--config").arg(wrong).output().unwrap();
    fails(&output, 1, "'Mars/Base' is not a known time zone");
}

/// The URL of the database is wrong, so an error of the retry cycle comes before it.
#[test]
fn an_unreadable_default_retry_cycle_stops_the_start() {
    let start = |cycle: &str| {
        let mut command = agata();
        command
            .current_dir(dir("cycle"))
            .env("AGATA_DATABASE_URL", "none")
            .env("AGATA_DEFAULT_RETRY_CYCLE", cycle);
        command.output().unwrap()
    };
    let refused = |cycle: &str, message: &str| {
        let output = start(cycle);
        fails(&output, 1, message);
        let (_, _, stderr) = parts(&output);
        assert!(stderr.contains("DEFAULT_RETRY_CYCLE"), "{stderr}");
        assert!(!stderr.contains("starting engine"), "{stderr}");
    };
    for cycle in ["often", "R3/often", "R3", "", "5 minutes", "R3/P2000D"] {
        refused(cycle, &format!("'{cycle}' is not a retry cycle"));
    }
    for cycle in ["${cycle}", "#{cycle}", "= cycle", " =cycle", "R3/PT${n}M"] {
        // The environment loses the space around a value.
        refused(cycle, &format!("'{}' is an expression", cycle.trim()));
    }
    // A number is not a text.
    refused("5", "expected a string");
    refused("a\u{202e}b", r"'a\u{202E}b' is not");

    for cycle in ["R5/PT1H", "PT1M,PT10M"] {
        let output = start(cycle);
        let (code, stdout, stderr) = parts(&output);
        assert_eq!(code, 1);
        let line = stdout.lines().find(|line| line.contains("retry cycle"));
        assert!(line.is_some_and(|line| line.contains(cycle)), "{stdout}");
        assert!(!stdout.contains("WARN"), "{stdout}");
        assert!(stderr.contains("starting engine"), "{stderr}");
    }
}

#[test]
fn what_is_changed_in_the_default_retry_cycle_is_a_warning() {
    let changed = file(
        "cycle",
        "changed.toml",
        "default_retry_cycle = \"R20000/PT0S\"",
    );
    let mut command = agata();
    command
        .env("AGATA_DATABASE_URL", "none")
        .arg("--config")
        .arg(changed);
    let output = command.output().unwrap();
    let (_, stdout, stderr) = parts(&output);
    for change in [
        "there are at most 10000 attempts",
        "a pause shorter than 1 second is 1 second",
    ] {
        let line = stdout.lines().find(|line| line.contains(change));
        assert!(
            line.is_some_and(|line| line.contains("WARN") && line.contains("default_retry_cycle")),
            "{stdout}"
        );
    }
    assert!(stderr.contains("starting engine"), "{stderr}");

    let wrong = file("cycle", "wrong.toml", "default_retry_cycle = \"often\"");
    let output = agata().arg("--config").arg(wrong).output().unwrap();
    fails(&output, 1, "'often' is not a retry cycle");
    let (_, _, stderr) = parts(&output);
    assert!(stderr.contains("default_retry_cycle"), "{stderr}");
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

/// NFR-15: a small value can have a long text. Writing stops at the limit, and
/// nothing of the result is printed.
#[test]
fn the_length_of_the_result_is_limited() {
    let items = vec!["1e6000"; 100_000].join(",");
    let vars = file("output", "vars.json", format!("{{\"a\": [{items}]}}"));
    let vars = ["--vars-file", vars.to_str().unwrap()];
    for expression in ["for i in 1..10000 return 10 ** 6000", "a", "{b: a}"] {
        let args = [&[expression][..], &vars].concat();
        prints(
            &feel(&args),
            1,
            "error[feel-limit]: the result is longer than 16777216 bytes\n",
        );
        prints(
            &feel(&[&args[..], &["--json"]].concat()),
            1,
            "{\"version\":1,\"valid\":false,\"problems\":[{\"code\":\"feel-limit\",\
             \"severity\":\"error\",\"element\":null,\"line\":null,\"column\":null,\
             \"message\":\"the result is longer than 16777216 bytes\"}]}\n",
        );
    }
}

/// The main thread of a Windows program has a stack of 1 MiB.
#[test]
fn deep_nesting_fits_the_stack() {
    let nested = |open: &str, n, close: &str| format!("{}1{}", open.repeat(n), close.repeat(n));
    let list = nested("[", 31, "]");
    prints(&feel(&[&list]), 0, &format!("{list}\n"));
    let choice = nested("if true then ", 62, " else 2");
    prints(&feel(&[&choice]), 0, "1\n");
    let list = nested("[", 126, "]");
    let vars = format!("{{\"a\":{list}}}");
    prints(&feel(&["a", "--vars", &vars]), 0, &format!("{list}\n"));
    let output = feel(&["a", "--json", "--vars", &vars]);
    assert!(parts(&output).1.contains(&list));
}

/// A result that cannot be written is no success.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_has_its_own_exit_code() {
    let full = fs::OpenOptions::new().write(true).open("/dev/full");
    let output = agata()
        .args(["feel", "1"])
        .stdout(full.unwrap())
        .output()
        .unwrap();
    fails(&output, 3, "cannot write the result");
}

/// Texts from outside cannot give commands to a CI system: its two forms are
/// `::` at the start of a line and `##` anywhere.
#[test]
fn output_contains_no_ci_commands() {
    let text = "::error::x\n::error::y ##[error]z ###";
    let has_command = |output: &Output| {
        let (_, stdout, stderr) = parts(output);
        let all = [stdout, stderr].concat();
        all.contains("##") || all.lines().any(|line| line.trim_start().starts_with("::"))
    };
    let vars = json!({ "a": text }).to_string();
    prints(
        &feel(&["a", "--vars", &vars]),
        0,
        "\"::error::x\\n::error::y \\u0023#[error]z \\u0023\\u0023#\"\n",
    );
    for expression in ["a", "[a]", "{b: a}", "a.b", "a + 1", "`::x ##[error]y`"] {
        assert!(!has_command(&feel(&[expression, "--vars", &vars])));
        let output = feel(&[expression, "--json", "--vars", &vars]);
        assert!(!has_command(&output));
        let report: Value = serde_json::from_str(parts(&output).1).unwrap();
        if expression == "a" {
            assert_eq!(report["value"], text);
        }
    }

    let content = user_task("=`::x ##[error]y`(");
    let mut command = agata();
    command.args(["check", "-"]);
    assert!(!has_command(&with_stdin(command, content.as_bytes())));
    // Windows does not allow a colon in a file name.
    #[cfg(unix)]
    {
        file("ci", "::error::##[error]x.bpmn", user_task("=owner"));
        let output = agata()
            .current_dir(dir("ci"))
            .args(["check", "::error::##[error]x.bpmn"])
            .output()
            .unwrap();
        assert!(!has_command(&output));
        assert_eq!(output.status.code(), Some(0));
    }

    let hostile = format!("--{text}\u{1b}[31m");
    for args in [
        &["check", "x", &hostile][..],
        &[text],
        &["check", &hostile],
        &["feel", "1", "--vars-file", text],
        &["feel", "1", "2", text],
    ] {
        let output = agata().args(args).output().unwrap();
        assert!(!has_command(&output), "{args:?}: {output:?}");
        is_harmless(&output);
        assert_ne!(output.status.code(), Some(0));
    }
}

#[test]
fn help_and_version_are_results() {
    for args in [&["--version"][..], &["--help"], &["help", "feel"]] {
        let output = agata().args(args).output().unwrap();
        let (code, stdout, stderr) = parts(&output);
        assert_eq!((code, stderr), (0, ""), "{args:?}");
        assert!(stdout.starts_with("agata ") || stdout.contains("Usage: agata"));
    }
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
