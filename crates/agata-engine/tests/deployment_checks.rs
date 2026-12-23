//! What a deployment refuses, without a database (DEP-3). The pool here cannot
//! connect, so an error about a file also shows that no connection was needed.

#[path = "common/models.rs"]
mod models;

use std::sync::Arc;
use std::time::Duration;

use agata_engine::SystemClock;
use agata_engine::runtime::{
    DeployError, Deployed, DeploymentOptions, Deployments, FileDiagnostics, NewDeployment,
};
use agata_model::{Code, Severity};
use models::{body, deployment, document, file, simple};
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

/// The core knows async boundaries, but nothing runs their jobs yet.
#[tokio::test]
async fn what_cannot_run_yet_is_refused() {
    let nodes = r#"<bpmn:startEvent id="S"/>
<bpmn:businessRuleTask id="D" camunda:decisionRef="d"/>
<bpmn:task id="B" camunda:asyncBefore="true"/>
<bpmn:task id="A" camunda:asyncAfter="true"/>
<bpmn:task id="Old" camunda:async="true"/>
<bpmn:inclusiveGateway id="G"/>"#;
    let runs = nodes.replace("<bpmn:inclusiveGateway id=\"G\"/>", "");
    let refused = |body: &str| deployment(vec![file("f", document(&[("P", body)]))]);
    let files = rejected(deploy(refused(&runs)).await);
    let code = Code::UnsupportedElement;
    assert_eq!(
        errors(&files),
        [
            ("f", code, Some("D"), Some(3)),
            ("f", code, Some("B"), Some(4)),
            ("f", code, Some("A"), Some(5)),
            ("f", code, Some("Old"), Some(6)),
        ]
    );
    let files = rejected(deploy(refused(nodes)).await);
    assert_eq!(errors(&files), [("f", code, Some("G"), Some(7))]);
}

#[tokio::test]
async fn a_history_time_that_the_database_cannot_store_is_an_error() {
    let with = |days: &str| {
        let attribute = format!("<bpmn:process camunda:historyTimeToLive=\"{days}\"");
        let xml = simple("P").replace("<bpmn:process", &attribute);
        deployment(vec![file("f", xml)])
    };
    assert_accepted(&deploy(with("2147483647")).await);
    let files = rejected(deploy(with("2147483648")).await);
    assert_eq!(
        errors(&files),
        [("f", Code::InvalidAttribute, Some("P"), Some(2))]
    );
}

/// The processes of one file share its limits, but not with other files
/// (ADR-0046).
#[tokio::test]
async fn the_expressions_of_one_file_share_their_limit() {
    let mut options = DeploymentOptions::default();
    // One `= user1` for each process.
    options.expressions.max_total_source = 10;
    let one = |key: &str| document(&[(key, &body(key, "= user1"))]);
    let separate = deployment(vec![file("a", one("A")), file("b", one("B"))]);
    assert_accepted(&deploy_with(options.clone(), separate).await);

    let both = document(&[("A", &body("A", "= user1")), ("B", &body("B", "= user1"))]);
    let files = rejected(deploy_with(options, deployment(vec![file("f", both)])).await);
    assert_eq!(
        errors(&files),
        [("f", Code::FeelLimit, Some("T_B"), Some(3))]
    );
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

/// Other nodes could not load the variables of its instances (ADR-0065).
#[tokio::test]
async fn settings_that_no_node_can_use_are_an_error() {
    let mut options = DeploymentOptions::default();
    options.expressions.limits.max_value_depth = 10_000;
    let result = deploy_with(options, deployment(vec![file("f", simple("P"))])).await;
    assert!(
        matches!(result, Err(DeployError::Settings(_))),
        "{result:?}"
    );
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
