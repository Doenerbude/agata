//! Compiling the expression table of a parsed process (ENG-12, DEP-3,
//! NFR-15; ADR-0036).

use std::time::Instant;

use agata_engine::expr::{CompiledExpression, ExprOptions, compile_expressions};
use agata_model::model::CompiledProcess;
use agata_model::{Code, Diagnostic, ParseOptions, Severity, parse_bpmn};

/// A process `P` with `tasks` between a start and an end event, one per line
/// from line 4 on.
fn process(tasks: &str) -> CompiledProcess {
    let xml = format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
{tasks}
</bpmn:process>
</bpmn:definitions>"#
    );
    let mut parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid BPMN");
    parsed.processes.remove(0)
}

fn task(id: &str, assignee: &str) -> String {
    format!(r#"<bpmn:userTask id="{id}" agata:assignee="{assignee}"/>"#)
}

fn errors(tasks: &str) -> Vec<Diagnostic> {
    compile_expressions(&process(tasks), &ExprOptions::default()).1
}

fn only_error(assignee: &str) -> Diagnostic {
    let mut found = errors(&task("T", assignee));
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

/// The column of the first character of the value in `task("T", …)`, after
/// the `=`.
const SOURCE_COLUMN: u32 = 40;

#[test]
fn each_kind_of_mistake_has_its_code() {
    for (assignee, code) in [
        ("=1 +", Code::FeelSyntax),
        ("=nope(1)", Code::FeelUnknownFunction),
        ("=not(1, 2)", Code::FeelWrongArguments),
        ("=date(a: 1)", Code::FeelUnsupported),
    ] {
        assert_eq!(only_error(assignee).code, code, "{assignee}");
    }
    let deep = format!("={}1", "-".repeat(100));
    assert_eq!(only_error(&deep).code, Code::FeelLimit);
}

/// The position counts the leading `=`.
#[test]
fn error_has_element_id_line_and_column() {
    let d = only_error("=a + )");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.element_id.as_deref(), Some("T"));
    assert_eq!(d.line, Some(4));
    assert_eq!(d.column, Some(SOURCE_COLUMN + 4));
}

#[test]
fn condition_errors_name_the_flow_and_count_lines() {
    let found = errors(
        r#"<bpmn:task id="T"/>
<bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>
<bpmn:sequenceFlow id="C" sourceRef="T" targetRef="E">
<bpmn:conditionExpression>=a and
  b and )</bpmn:conditionExpression>
</bpmn:sequenceFlow>"#,
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].element_id.as_deref(), Some("C"));
    assert_eq!((found[0].line, found[0].column), (Some(9), Some(9)));
}

/// The parsed source is shorter than the document text, so the column is
/// too small by the length of the escapes (ADR-0023).
#[test]
fn column_after_an_xml_escape_is_approximate() {
    let d = only_error("=a &gt; )");
    assert_eq!(d.line, Some(4));
    assert_eq!(d.column, Some(SOURCE_COLUMN + 4));
}

#[test]
fn columns_count_utf16_units() {
    let d = only_error("=&quot;😀&quot; + )");
    let plain = only_error("=&quot;ab&quot; + )");
    assert_eq!(d.column, plain.column);
}

#[test]
fn all_errors_are_reported_together() {
    let found = errors(&[task("A", "=1 +"), task("B", "=ok"), task("C", "=nope()")].join("\n"));
    let ids: Vec<_> = found.iter().map(|d| d.element_id.as_deref()).collect();
    assert_eq!(ids, [Some("A"), Some("C")]);
}

#[test]
fn number_of_diagnostics_is_limited() {
    let tasks: Vec<_> = (0..5).map(|i| task(&format!("T{i}"), "=(")).collect();
    let options = ExprOptions {
        max_diagnostics: 3,
        ..ExprOptions::default()
    };
    let (table, found) = compile_expressions(&process(&tasks.join("\n")), &options);
    assert_eq!(table.len(), 5);
    let codes: Vec<_> = found.iter().map(|d| d.code).collect();
    assert_eq!(
        codes,
        [
            Code::FeelSyntax,
            Code::FeelSyntax,
            Code::FeelSyntax,
            Code::TooManyDiagnostics
        ]
    );
}

/// The parser lists the expressions of elements before those of flows, so
/// the report has to sort them.
#[test]
fn errors_are_reported_in_document_order() {
    let tasks = [
        r#"<bpmn:sequenceFlow id="C" sourceRef="T" targetRef="E">"#,
        r#"<bpmn:conditionExpression>=(</bpmn:conditionExpression>"#,
        "</bpmn:sequenceFlow>",
        &task("T", "=("),
        r#"<bpmn:endEvent id="E"/>"#,
        r#"<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#,
    ]
    .join("\n");
    let ids = |max_diagnostics| {
        let options = ExprOptions {
            max_diagnostics,
            ..ExprOptions::default()
        };
        compile_expressions(&process(&tasks), &options)
            .1
            .into_iter()
            .map(|d| d.element_id)
            .collect::<Vec<_>>()
    };
    let (flow, task) = (Some("C".to_owned()), Some("T".to_owned()));
    assert_eq!(ids(200), [flow.clone(), task]);
    assert_eq!(ids(1), [flow, None]);
}

/// NFR-15: the FEEL source of one process has a limit.
#[test]
fn total_source_of_a_process_is_limited() {
    let p = process(
        &[
            task("A", "=aaaa"),
            task("B", "=bbbb"),
            task("C", "=cccc"),
            task("D", "=("),
            task("L", "a literal"),
        ]
        .join("\n"),
    );
    let options = ExprOptions {
        max_total_source: 8,
        ..ExprOptions::default()
    };
    let (table, found) = compile_expressions(&p, &options);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, Code::FeelLimit);
    assert_eq!(found[0].element_id.as_deref(), Some("C"));
    let entry = |i| table.get(agata_model::expr::ExprId(i));
    assert!(matches!(entry(1), Some(CompiledExpression::Feel(_))));
    assert!(matches!(entry(2), Some(CompiledExpression::Failed)));
    assert!(matches!(entry(3), Some(CompiledExpression::Failed)));
    assert!(matches!(entry(4), Some(CompiledExpression::Literal(_))));
}

/// NFR-15: input in a message is cut and cannot steer a terminal.
#[test]
fn hostile_input_is_cut_and_escaped() {
    let d = only_error(&format!("=x\u{200D}{}()", "a".repeat(500)));
    assert_eq!(d.code, Code::FeelUnknownFunction);
    assert!(!d.message.contains('\u{200D}'), "{}", d.message);
    assert!(d.message.contains("\\u{200D}"), "{}", d.message);
    assert!(d.message.chars().count() < 150, "{}", d.message);
}

#[test]
fn literals_stay_literals_and_juel_is_not_translated() {
    let p = process(&[task("A", "alice"), task("B", "${user}"), task("C", "=user")].join("\n"));
    let (table, found) = compile_expressions(&p, &ExprOptions::default());
    assert_eq!(found, []);
    let entries: Vec<_> = (0..3)
        .map(|i| table.get(agata_model::expr::ExprId(i)))
        .collect();
    assert!(matches!(entries[0], Some(CompiledExpression::Literal(s)) if s == "alice"));
    assert!(matches!(
        entries[1],
        Some(CompiledExpression::NotTranslated)
    ));
    assert!(matches!(entries[2], Some(CompiledExpression::Feel(_))));
    assert!(table.get(agata_model::expr::ExprId(3)).is_none());
}

#[test]
fn fixture_feel_bpmn_compiles() {
    let xml = include_bytes!("../../agata-model/tests/fixtures/agata/feel.bpmn");
    let parsed = parse_bpmn(xml, &ParseOptions::default()).expect("valid BPMN");
    let p = &parsed.processes[0];
    let (table, found) = compile_expressions(p, &ExprOptions::default());
    assert_eq!(found, []);
    assert_eq!(table.len(), p.expressions.len());
    assert!(!table.is_empty());
}

/// Records the time, see `docs/plans/m2-feel.md`:
/// `cargo test -p agata-engine --release --test expressions -- --nocapture`.
#[test]
fn one_thousand_expressions_compile() {
    let tasks: Vec<_> = (0..1000)
        .map(|i| {
            task(
                &format!("T{i}"),
                "=if amount &gt; 100 and region = &quot;EU&quot; then manager else clerk",
            )
        })
        .collect();
    let p = process(&tasks.join("\n"));
    let start = Instant::now();
    let (table, found) = compile_expressions(&p, &ExprOptions::default());
    println!("compiled 1000 expressions in {:?}", start.elapsed());
    assert_eq!(found, []);
    assert_eq!(table.len(), 1000);
}
