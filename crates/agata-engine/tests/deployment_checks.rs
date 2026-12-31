//! What a deployment refuses, without a database (DEP-3). The pool here cannot
//! connect, so an error about a file also shows that no connection was needed.

#[path = "common/models.rs"]
mod models;

use std::sync::Arc;
use std::time::Duration;

use agata_engine::SystemClock;
use agata_engine::core::MAX_STORED_SOURCE;
use agata_engine::runtime::{
    DeployError, Deployed, DeploymentOptions, Deployments, FileDiagnostics, NewDeployment,
    check_model,
};
use agata_model::{Code, Severity};
use models::{body, deployment, document, file, large, simple};
use sqlx::postgres::PgPoolOptions;

async fn deploy_with(
    options: DeploymentOptions,
    deployment: NewDeployment,
) -> Result<Deployed, DeployError> {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
        .expect("an address");
    Deployments::new(pool, Arc::new(SystemClock), options)
        .deploy(deployment)
        .await
}

async fn deploy(deployment: NewDeployment) -> Result<Deployed, DeployError> {
    deploy_with(DeploymentOptions::default(), deployment).await
}

fn rejected(result: Result<Deployed, DeployError>) -> Vec<FileDiagnostics> {
    match result {
        Err(DeployError::Rejected(files)) => files,
        other => panic!("not rejected: {other:?}"),
    }
}

/// The file, code, element and line of each error.
fn errors(files: &[FileDiagnostics]) -> Vec<(&str, Code, Option<&str>, Option<u32>)> {
    let mut all = Vec::new();
    for file in files {
        for d in &file.diagnostics {
            if d.severity == Severity::Error {
                all.push((file.file.as_str(), d.code, d.element_id.as_deref(), d.line));
            }
        }
    }
    all
}

/// The files are good, so the database is asked, and that fails.
fn assert_accepted(result: &Result<Deployed, DeployError>) {
    let database = matches!(result, Err(DeployError::Busy | DeployError::Db(_)));
    assert!(database, "{result:?}");
}

#[tokio::test]
async fn every_file_is_checked_and_named() {
    let two = document(&[
        ("A", &body("A", "= 1 +")),
        (
            "B",
            r#"<bpmn:startEvent id="S"/><bpmn:callActivity id="C"/>"#,
        ),
    ]);
    let expression = document(&[("D", &body("D", "= 1 +")), ("E", &body("E", "${a +}"))]);
    let warning = document(&[("G", &body("G", "${a.b()}"))]);
    let files = rejected(
        deploy(deployment(vec![
            file("two.bpmn", two),
            file("good.bpmn", simple("Good")),
            file("expression.bpmn", expression),
            file("warning.bpmn", warning),
            file("text.txt", "hello"),
        ]))
        .await,
    );
    assert_eq!(
        errors(&files),
        [
            // An error of the structure hides those of the expressions.
            ("two.bpmn", Code::UnsupportedElement, Some("C"), Some(3)),
            ("expression.bpmn", Code::FeelSyntax, Some("T_D"), Some(2)),
            ("expression.bpmn", Code::JuelSyntax, Some("T_E"), Some(3)),
            ("text.txt", Code::XmlMalformed, None, Some(1)),
        ]
    );
    // Warnings are there, too, and a file without any problem is not.
    let names: Vec<_> = files.iter().map(|f| f.file.as_str()).collect();
    assert_eq!(
        names,
        ["two.bpmn", "expression.bpmn", "warning.bpmn", "text.txt"]
    );
    assert_eq!(files[2].diagnostics[0].code, Code::JuelUntranslatable);
}

#[tokio::test]
async fn files_without_an_executable_process_are_errors() {
    let not_executable = simple("P").replace("\"true\"", "\"false\"");
    let without = simple("P").replace(" isExecutable=\"true\"", "");
    let dmn = r#"<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/"/>"#;
    let files = rejected(
        deploy(deployment(vec![
            file("a", not_executable),
            file("b", without),
            file("c", document(&[])),
            file("d.dmn", dmn),
        ]))
        .await,
    );
    let errors = errors(&files);
    let codes: Vec<_> = errors.iter().map(|e| (e.0, e.1)).collect();
    assert_eq!(
        codes,
        [
            ("a", Code::NoExecutableProcess),
            ("b", Code::NoExecutableProcess),
            ("c", Code::NoExecutableProcess),
            ("d.dmn", Code::NotBpmnDefinitions),
        ]
    );
}

#[tokio::test]
async fn one_key_in_two_files_is_an_error() {
    let files = rejected(
        deploy(deployment(vec![
            file("a.bpmn", simple("P")),
            file(
                "b.bpmn",
                document(&[("Q", &body("Q", "x")), ("P", &body("P", "x"))]),
            ),
        ]))
        .await,
    );
    assert_eq!(
        errors(&files),
        [("b.bpmn", Code::DuplicateId, Some("P"), Some(3))]
    );
    let message = &files[0].diagnostics[0].message;
    assert!(message.contains("'a.bpmn' at line 2"), "{message}");
}

#[tokio::test]
async fn what_cannot_run_yet_is_refused() {
    let nodes = r#"<bpmn:startEvent id="S"/>
<bpmn:businessRuleTask id="D" camunda:decisionRef="d"/>
<bpmn:inclusiveGateway id="G"/>"#;
    let runs = nodes.replace("<bpmn:inclusiveGateway id=\"G\"/>", "");
    let refused = |body: &str| deployment(vec![file("f", document(&[("P", body)]))]);
    let code = Code::UnsupportedElement;
    let files = rejected(deploy(refused(&runs)).await);
    assert_eq!(errors(&files), [("f", code, Some("D"), Some(3))]);
    let files = rejected(deploy(refused(nodes)).await);
    assert_eq!(errors(&files), [("f", code, Some("G"), Some(4))]);
}

/// Also at the start event, and by the older name (ENG-10).
#[tokio::test]
async fn async_boundaries_can_be_deployed() {
    let body = r#"<bpmn:startEvent id="S" camunda:asyncBefore="true"/>
<bpmn:task id="B" camunda:asyncBefore="true"/>
<bpmn:task id="A" camunda:asyncAfter="true"/>
<bpmn:task id="Old" camunda:async="true"/>"#;
    let files = vec![file("f", document(&[("P", body)]))];
    assert_accepted(&deploy(deployment(files)).await);
}

/// JOB-5. Without an async boundary, there is no job that needs the cycle.
#[tokio::test]
async fn a_literal_retry_cycle_with_a_mistake_is_found_at_the_deployment() {
    let with = |attributes: &str, cycle: &str| {
        let body = format!(
            r#"<bpmn:startEvent id="S"/>
<bpmn:task id="T" {attributes}><bpmn:extensionElements><camunda:failedJobRetryTimeCycle>{cycle}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements></bpmn:task>"#
        );
        deployment(vec![file("f", document(&[("P", &body)]))])
    };
    let before = r#"camunda:asyncBefore="true""#;
    let after = r#"camunda:asyncAfter="true""#;
    for cycle in ["R3/PT5M", " PT1M, PT10M ", "${cycle}", "= cycle"] {
        assert_accepted(&deploy(with(before, cycle)).await);
    }
    for cycle in ["R0/PT5M", "PT5M,,,"] {
        assert_accepted(&deploy(with(before, cycle)).await);
    }
    for cycle in ["P366D", ",", "PT1M,R3/PT5M", "5 minutes", "R3"] {
        for attributes in [before, after] {
            let files = rejected(deploy(with(attributes, cycle)).await);
            let expected = ("f", Code::InvalidAttribute, Some("T"), Some(3));
            assert_eq!(errors(&files), [expected], "{cycle}");
        }
        assert_accepted(&deploy(with("", cycle)).await);
    }
}

/// JOB-5: a cycle that is changed is a warning, with and without a job.
#[tokio::test]
async fn a_literal_retry_cycle_that_is_changed_is_a_warning() {
    let with = |attributes: &str, cycle: &str| {
        let body = format!(
            r#"<bpmn:startEvent id="S"/>
<bpmn:task id="T" {attributes}><bpmn:extensionElements><camunda:failedJobRetryTimeCycle>{cycle}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements></bpmn:task>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#
        );
        // A file with an error, so that the warnings come back without a database.
        let bad = document(&[("B", &self::body("B", "= 1 +"))]);
        deployment(vec![file("f", document(&[("P", &body)])), file("g", bad)])
    };
    for (cycle, expected) in [
        ("R/PT5M", &["at most 10000 attempts"][..]),
        ("R10001/PT5M", &["at most 10000 attempts"]),
        ("PT0S", &["shorter than 1 second"]),
        ("PT5M,,PT5M", &["shorter than 1 second"]),
        (
            "R/PT0S",
            &["at most 10000 attempts", "shorter than 1 second"],
        ),
        ("R0/PT5M", &[]),
        ("PT5M,", &[]),
    ] {
        for attributes in [r#"camunda:asyncBefore="true""#, ""] {
            let files = rejected(deploy(with(attributes, cycle)).await);
            let warnings: Vec<_> = files
                .iter()
                .filter(|file| file.file == "f")
                .flat_map(|file| &file.diagnostics)
                .collect();
            assert_eq!(warnings.len(), expected.len(), "{cycle}: {warnings:?}");
            for (warning, text) in warnings.iter().zip(expected) {
                assert_eq!(warning.code, Code::InvalidAttribute);
                assert_eq!(warning.element_id.as_deref(), Some("T"));
                assert!(warning.message.contains(text), "{}", warning.message);
            }
        }
    }
}

#[tokio::test]
async fn a_history_time_beyond_all_dates_is_an_error() {
    let with = |days: &str| {
        let attribute = format!("<bpmn:process camunda:historyTimeToLive=\"{days}\"");
        let xml = simple("P").replace("<bpmn:process", &attribute);
        deployment(vec![file("f", xml)])
    };
    // Some models say "keep it forever" with a large number.
    assert_accepted(&deploy(with("999999")).await);
    assert_accepted(&deploy(with("1000000")).await);
    let files = rejected(deploy(with("1000001")).await);
    assert_eq!(
        errors(&files),
        [("f", Code::InvalidAttribute, Some("P"), Some(2))]
    );
}

/// The files of a deployment share the limits for all expressions (ADR-0046).
#[tokio::test]
async fn the_expressions_of_all_files_share_their_limit() {
    let one = |key: &str| file(key, document(&[(key, &body(key, "= user1"))]));
    let files = || deployment(vec![one("A"), one("B"), one("C")]);
    let mut options = DeploymentOptions::default();
    // One `= user1` counts 6.
    options.expressions.max_total_source = 18;
    assert_accepted(&deploy_with(options.clone(), files()).await);
    options.expressions.max_total_source = 10;
    let files = rejected(deploy_with(options, files()).await);
    // One error, and nothing after it.
    assert_eq!(
        errors(&files),
        [("B", Code::FeelLimit, Some("T_B"), Some(2))]
    );
}

/// The work to resolve names has a limit of its own.
#[tokio::test]
async fn all_files_share_the_work_for_names() {
    let names = "= {a b: 1, c: a b + a b + a b}";
    let one = |key: &str| file(key, document(&[(key, &body(key, names))]));
    let files = || deployment(vec![one("A"), one("B"), one("C")]);
    assert_accepted(&deploy(files()).await);
    let mut options = DeploymentOptions::default();
    options.expressions.max_total_name_work = 20;
    let files = rejected(deploy_with(options, files()).await);
    assert_eq!(
        errors(&files),
        [("B", Code::FeelLimit, Some("T_B"), Some(2))]
    );
    let messages = files.iter().flat_map(|file| &file.diagnostics);
    let mut messages = messages.map(|diagnostic| &diagnostic.message);
    assert!(messages.any(|m| m.ends_with("the rest are not checked")));
}

/// 200 warnings before it hide the one of the parser.
#[tokio::test]
async fn no_executable_process_is_an_error_behind_many_warnings() {
    let warnings = "<camunda:bogus/>".repeat(300);
    let xml = document(&[]).replace(
        "</bpmn:definitions>",
        &format!("<bpmn:message id=\"M\">{warnings}</bpmn:message></bpmn:definitions>"),
    );
    let files = rejected(deploy(deployment(vec![file("f", xml)])).await);
    let codes: Vec<_> = errors(&files).iter().map(|e| e.1).collect();
    assert!(codes.contains(&Code::NoExecutableProcess), "{codes:?}");
}

/// All files together have one cap, and errors are kept before warnings.
#[tokio::test]
async fn the_diagnostics_of_a_deployment_are_capped() {
    let tasks: String = (0..150)
        .map(|n| format!(r#"<bpmn:businessRuleTask id="A{n}" camunda:decisionRef="d"/>"#))
        .collect();
    let bad = |key: &str| {
        let body = format!(r#"<bpmn:startEvent id="S"/>{tasks}"#);
        file(key, document(&[(key, &body)]))
    };
    let warnings = file("w", document(&[("W", &body("W", "${a.b()}"))]));
    let count =
        |files: &[FileDiagnostics]| files.iter().map(|f| f.diagnostics.len()).sum::<usize>();
    let last = |files: &[FileDiagnostics]| {
        let last = files.last().and_then(|f| f.diagnostics.last());
        last.expect("a marker").clone()
    };

    let files = vec![warnings.clone(), bad("X"), bad("Y"), bad("Z")];
    let result = deploy(deployment(files)).await;
    let shown = format!("{result:?}");
    assert!(shown.len() < 200 && shown.contains("201"), "{shown}");
    let files = rejected(result);
    assert_eq!(count(&files), 201);
    assert_eq!(errors(&files).len(), 201, "no warning took a place");
    let marker = last(&files);
    assert_eq!(marker.code, Code::TooManyDiagnostics);
    assert_eq!(marker.severity, Severity::Error);

    // Only a warning is missing.
    let options = DeploymentOptions {
        max_diagnostics: 150,
        ..DeploymentOptions::default()
    };
    let files = vec![warnings, bad("X")];
    let files = rejected(deploy_with(options, deployment(files)).await);
    assert_eq!(count(&files), 151);
    assert_eq!(last(&files).severity, Severity::Warning);
}

/// It could be deployed, but would not fit into the cache of a node.
#[tokio::test]
async fn a_definition_with_too_much_memory_is_refused() {
    let with = |size| deployment(vec![file("f", document(&[("P", &large("P", size))]))]);
    assert_accepted(&deploy(with(100_000)).await);
    let files = rejected(deploy(with(900_000)).await);
    assert_eq!(errors(&files), [("f", Code::LimitSize, Some("P"), Some(2))]);
}

#[tokio::test]
async fn all_compiled_processes_share_a_limit() {
    assert_eq!(
        DeploymentOptions::default().max_stored_size,
        64 * 1024 * 1024
    );
    let files = || deployment(vec![file("a", simple("A")), file("b", simple("B"))]);
    let with = |max_stored_size| DeploymentOptions {
        max_stored_size,
        ..DeploymentOptions::default()
    };
    // Each of them takes between 300 and 500 bytes.
    assert_accepted(&deploy_with(with(1000), files()).await);
    let files = rejected(deploy_with(with(500), files()).await);
    assert_eq!(errors(&files), [("b", Code::LimitSize, Some("B"), Some(2))]);
}

#[tokio::test]
async fn strict_expressions_apply_at_the_deployment() {
    let model = || deployment(vec![file("f", document(&[("P", &body("P", "${a.b()}"))]))]);
    assert_accepted(&deploy(model()).await);
    let mut options = DeploymentOptions::default();
    options.expressions.strict_expressions = true;
    let files = rejected(deploy_with(options, model()).await);
    assert_eq!(errors(&files).len(), 1);
}

/// ADR-0073 point 4.
#[tokio::test]
async fn only_a_broken_name_in_juel_is_refused_at_the_deployment() {
    let deploy = async |name: &str, strict| {
        let body = r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" name="NAME"/>
            <bpmn:sequenceFlow id="f" sourceRef="S" targetRef="T"/>"#;
        let model = document(&[("P", &body.replace("NAME", name))]);
        let mut options = DeploymentOptions::default();
        options.expressions.strict_expressions = strict;
        deploy_with(options, deployment(vec![file("f", model)])).await
    };
    for strict in [false, true] {
        assert_accepted(&deploy("= (", strict).await);
        assert_accepted(&deploy("=== Review ===", strict).await);
        let files = rejected(deploy("Pay ${a", strict).await);
        assert_eq!(errors(&files)[0].1, Code::JuelSyntax);
    }
    assert_accepted(&deploy("${task.name}", false).await);
    let files = rejected(deploy("${task.name}", true).await);
    assert_eq!(errors(&files)[0].1, Code::JuelUntranslatable);
}

#[tokio::test]
async fn the_number_of_processes_is_limited() {
    let options = DeploymentOptions {
        max_processes: 3,
        ..DeploymentOptions::default()
    };
    let deploy = |files| deploy_with(options.clone(), deployment(files));
    let model = |keys: [&str; 2]| {
        let [a, b] = keys.map(|key| (key, body(key, "x")));
        document(&[(a.0, &a.1), (b.0, &b.1)])
    };
    let two = || file("a", model(["A", "B"]));
    assert_accepted(&deploy(vec![two(), file("b", simple("C"))]).await);
    let result = deploy(vec![two(), file("b", model(["C", "D"]))]).await;
    let expected = matches!(result, Err(DeployError::TooManyProcesses { max: 3 }));
    assert!(expected, "{result:?}");
}

#[tokio::test]
async fn the_number_and_size_of_files_are_limited() {
    let options = DeploymentOptions {
        max_files: 2,
        max_total_size: 2 * simple("A").len(),
        ..DeploymentOptions::default()
    };
    let deploy = |files| deploy_with(options.clone(), deployment(files));
    let a = || file("a", simple("A"));
    let b = || file("b", simple("B"));
    assert_accepted(&deploy(vec![a(), b()]).await);
    let result = deploy(vec![]).await;
    assert!(matches!(result, Err(DeployError::NoFiles)), "{result:?}");
    let result = deploy(vec![a(), b(), file("c", "")]).await;
    let expected = matches!(result, Err(DeployError::TooManyFiles { max: 2 }));
    assert!(expected, "{result:?}");
    let result = deploy(vec![a(), file("b", simple("B") + " ")]).await;
    assert!(
        matches!(result, Err(DeployError::TooLarge { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn names_are_checked() {
    let long = "n".repeat(256);
    for name in ["", " ", "a\0b", "a\nb", &long] {
        let named = NewDeployment {
            name: name.into(),
            files: vec![file("f", simple("P"))],
        };
        let result = deploy(named).await;
        assert!(matches!(result, Err(DeployError::Name(_))), "{result:?}");
        let result = deploy(deployment(vec![file("f", simple("P")), file(name, "")])).await;
        let expected = matches!(result, Err(DeployError::FileName { number: 2, .. }));
        assert!(expected, "{result:?}");
    }
    let twice = vec![file("f", simple("P")), file("f", simple("Q"))];
    let result = deploy(deployment(twice)).await;
    assert!(
        matches!(result, Err(DeployError::SameFileName(_))),
        "{result:?}"
    );
}

/// Other nodes could not load the variables of its instances (ADR-0065), or the
/// definition.
#[tokio::test]
async fn settings_that_no_node_can_use_are_an_error() {
    let mut options = DeploymentOptions::default();
    options.expressions.limits.max_value_depth = 10_000;
    let result = deploy_with(options, deployment(vec![file("f", simple("P"))])).await;
    assert!(
        matches!(result, Err(DeployError::Settings(_))),
        "{result:?}"
    );

    let mut options = DeploymentOptions::default();
    options.expressions.max_total_source = MAX_STORED_SOURCE + 1;
    let result = deploy_with(options, deployment(vec![file("f", simple("P"))])).await;
    let expected = matches!(result, Err(DeployError::Settings(_)));
    assert!(expected, "{result:?}");
}

/// Neither the content of a file nor the address of the database.
#[tokio::test]
async fn errors_show_no_content() {
    let shown = format!("{:?}", file("f", "secret"));
    assert!(
        shown.contains("bytes: 6") && !shown.contains("115"),
        "{shown}"
    );
    let result = deploy(deployment(vec![file("f", simple("P"))])).await;
    assert!(!format!("{result:?}").contains("nobody"), "{result:?}");
}

/// DEP-3: `agata check` uses [`check_model`], so both find the same.
#[tokio::test]
async fn checking_a_model_finds_what_its_deployment_finds() {
    let decision =
        |n: usize| format!(r#"<bpmn:businessRuleTask id="A{n}" camunda:decisionRef="d"/>"#);
    let with = |nodes: &str| {
        let body = format!(r#"<bpmn:startEvent id="S"/>{nodes}"#);
        document(&[("P", &body)])
    };
    let many: String = (0..250).map(decision).collect();
    let kept = simple("P").replace(
        "isExecutable=\"true\"",
        "isExecutable=\"true\" camunda:historyTimeToLive=\"2000000\"",
    );
    let cases = [
        with(&decision(0)),
        with(r#"<bpmn:inclusiveGateway id="G"/>"#),
        with(&many),
        kept,
        simple("P").replace("\"true\"", "\"false\""),
        with(r#"<bpmn:userTask id="U" camunda:assignee="${a +}"/>"#),
        "hello".to_owned(),
    ];
    for xml in cases {
        let options = DeploymentOptions::default();
        let checked = check_model(&file("f", xml.clone()), &options).expect("checked");
        let files = rejected(deploy(deployment(vec![file("f", xml.clone())])).await);
        assert_eq!(files[0].diagnostics, checked.diagnostics, "{xml}");
    }

    let options = DeploymentOptions::default();
    let checked = check_model(&file("f", simple("P")), &options).expect("checked");
    assert_eq!(checked.diagnostics, []);
    assert_accepted(&deploy(deployment(vec![file("f", simple("P"))])).await);
}

/// Also the limits that only the compiled form of a process can exceed. Their
/// errors are in document order, before warnings further down.
#[tokio::test]
async fn checking_a_model_applies_the_limits_of_a_deployment() {
    let xml = document(&[("P", &body("P", "${a.b()}"))]);
    let options = DeploymentOptions {
        max_stored_size: 10,
        ..DeploymentOptions::default()
    };
    let checked = check_model(&file("f", xml.clone()), &options).expect("checked");
    let codes: Vec<_> = checked.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, [Code::LimitSize, Code::JuelUntranslatable]);
    let files = vec![file("f", xml.clone())];
    let files = rejected(deploy_with(options, deployment(files)).await);
    assert_eq!(files[0].diagnostics, checked.diagnostics);

    // The parser finds as many warnings as are listed.
    let tasks: String = (0..200)
        .map(|n| format!(r#"<bpmn:userTask id="U{n}"/>"#))
        .collect();
    let two = document(&[("P", &(body("P", "x") + &tasks)), ("Q", &body("Q", "x"))]);
    let options = DeploymentOptions {
        max_processes: 1,
        ..DeploymentOptions::default()
    };
    let checked = check_model(&file("f", two.clone()), &options).expect("checked");
    assert_eq!(checked.unchecked, None);
    let refused = deploy_with(options, deployment(vec![file("f", two)])).await;
    let refused = refused.expect_err("refused");
    let mut found = checked.diagnostics.iter().map(|d| (d.code, d.severity));
    assert_eq!(found.len(), 201);
    let warnings = found.by_ref().take(199);
    assert_eq!(warnings.filter(|d| d.0 == Code::Unreachable).count(), 199);
    let last = [
        (Code::LimitSize, Severity::Error),
        (Code::TooManyDiagnostics, Severity::Warning),
    ];
    assert_eq!(found.collect::<Vec<_>>(), last);
    assert_eq!(checked.diagnostics[199].message, refused.to_string());
}

/// `P` with this event definition and these attributes and children at its start event.
fn with_start(timer: &str, attributes: &str, children: &str) -> String {
    document(&[(
        "P",
        &format!(
            r#"<bpmn:startEvent id="S" {attributes}>{children}
<bpmn:timerEventDefinition><bpmn:{timer}</bpmn:timerEventDefinition></bpmn:startEvent>"#
        ),
    )])
}

/// ENG-2, ADR-0077 point 8: the timer is evaluated once, before there is an instance. All
/// mistakes are found before the database is used, and by `agata check`.
#[tokio::test]
async fn a_start_timer_that_cannot_work_is_an_error() {
    let retries = |text: &str| {
        format!(
            "<bpmn:extensionElements><camunda:failedJobRetryTimeCycle>{text}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>"
        )
    };
    let good = "timeCycle>R/PT1H</bpmn:timeCycle>";
    let cases = [
        (
            "timeCycle>${x}</bpmn:timeCycle>",
            "",
            "",
            "sees no variables",
        ),
        (
            "timeDate>= start</bpmn:timeDate>",
            "",
            "",
            "sees no variables",
        ),
        (
            "timeDuration>= 5</bpmn:timeDuration>",
            "",
            "",
            "but got number",
        ),
        (
            "timeCycle>= \"0 0 9 30 2 *\"</bpmn:timeCycle>",
            "",
            "",
            "50 years",
        ),
        (
            "timeCycle>0 0 9 30 2 *</bpmn:timeCycle>",
            "",
            "",
            "50 years",
        ),
        (
            "timeCycle>= \"R/P\"</bpmn:timeCycle>",
            "",
            "",
            "the duration of the cycle",
        ),
        (
            "timeCycle>R/5 minutes</bpmn:timeCycle>",
            "",
            "",
            "<timeCycle> is not valid",
        ),
        (good, "", &retries("${x}"), "failedJobRetryTimeCycle"),
    ];
    for (timer, attributes, children, text) in cases {
        let xml = with_start(timer, attributes, children);
        let files = rejected(deploy(deployment(vec![file("f", xml.clone())])).await);
        let [error] = &files[0].diagnostics[..] else {
            panic!("{timer}: {files:#?}");
        };
        assert_eq!(error.severity, Severity::Error, "{timer}");
        assert_eq!(error.code, Code::InvalidAttribute, "{timer}");
        assert_eq!(error.element_id.as_deref(), Some("S"), "{timer}");
        assert!(error.line.is_some() && error.column.is_some(), "{error:?}");
        assert!(error.message.contains(text), "{}", error.message);
        let checked = check_model(&file("f", xml), &DeploymentOptions::default());
        assert_eq!(checked.expect("checked").diagnostics, files[0].diagnostics);
    }
}

#[tokio::test]
async fn a_start_timer_can_have_warnings_at_the_deployment() {
    let cases = [
        (
            "timeCycle>R3/2020-01-01T00:00:00Z/PT1H</bpmn:timeCycle>",
            "",
            "never starts",
        ),
        ("timeCycle>0 0 9 * * 1</bpmn:timeCycle>", "", "such as MON"),
        ("timeCycle>R/PT0.2S</bpmn:timeCycle>", "", "one second"),
        // A date in the past starts the process now.
        ("timeDate>2020-01-01T00:00:00Z</bpmn:timeDate>", "", ""),
        ("timeCycle>0 0 9 * * MON</bpmn:timeCycle>", "", ""),
        (
            "timeCycle>R/PT1H</bpmn:timeCycle>",
            r#"camunda:jobPriority="${x}""#,
            "the priority 0",
        ),
        (
            "timeCycle>R/PT1H</bpmn:timeCycle>",
            r#"camunda:jobPriority="7""#,
            "",
        ),
    ];
    for (timer, of_process, text) in cases {
        let xml = with_start(timer, "", "").replace(
            "isExecutable=\"true\"",
            &format!("isExecutable=\"true\" {of_process}"),
        );
        let checked = check_model(&file("f", xml.clone()), &DeploymentOptions::default());
        let found = checked.expect("checked").diagnostics;
        if text.is_empty() {
            assert_eq!(found, [], "{timer}");
        } else {
            let [warning] = &found[..] else {
                panic!("{timer}: {found:#?}");
            };
            assert_eq!(warning.severity, Severity::Warning, "{timer}");
            assert_eq!(warning.element_id.as_deref(), Some("S"));
            assert!(warning.message.contains(text), "{}", warning.message);
        }
        assert_accepted(&deploy(deployment(vec![file("f", xml)])).await);
    }
    // At the start event itself. That of the process does not count then, as in Camunda 7.
    let xml = with_start(
        "timeCycle>R/PT1H</bpmn:timeCycle>",
        r#"camunda:jobPriority="${x}""#,
        "",
    );
    let checked = check_model(&file("f", xml.clone()), &DeploymentOptions::default());
    let found = checked.expect("checked").diagnostics;
    let [warning] = &found[..] else {
        panic!("{found:#?}");
    };
    assert_eq!(warning.severity, Severity::Warning);
    assert!(
        warning.message.contains("the priority 0"),
        "{}",
        warning.message
    );
    assert_accepted(&deploy(deployment(vec![file("f", xml)])).await);
}

/// All timers of a deployment share one budget, however many processes there are.
#[tokio::test]
async fn the_start_timers_of_a_deployment_share_their_steps() {
    let timer =
        r#"timeCycle>= "R/PT" + string(count(for i in 1..100 return i)) + "M"</bpmn:timeCycle>"#;
    let body = |n: usize| {
        let start = format!(
            r#"<bpmn:startEvent id="S{n}"><bpmn:timerEventDefinition><bpmn:{timer}</bpmn:timerEventDefinition></bpmn:startEvent>"#
        );
        (format!("P{n}"), start)
    };
    let bodies: Vec<_> = (0..20).map(body).collect();
    let bodies: Vec<_> = bodies
        .iter()
        .map(|(k, b)| (k.as_str(), b.as_str()))
        .collect();
    let mut options = DeploymentOptions::default();
    options.expressions.max_command_steps = 6_000;
    let one = document(&bodies[..1]);
    assert_accepted(&deploy_with(options.clone(), deployment(vec![file("f", one)])).await);
    let files = vec![file("f", document(&bodies))];
    let files = rejected(deploy_with(options, deployment(files)).await);
    assert!(
        files[0].diagnostics[0].message.contains("steps"),
        "{files:?}"
    );
}
