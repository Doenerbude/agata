//! Vendor namespaces and extension attributes (plan step 4).

mod common;

use agata_model::expr::{Dialect, ExprId, Owner};
use agata_model::{Code, CompiledProcess, Severity};
use common::*;

const OPERATON_NS: &str = "http://operaton.org/schema/1.0/bpmn";
const AGATA_NS: &str = "http://agata.dev/schema/1.0/bpmn";

fn with_attrs(attrs: &str) -> String {
    definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true" xmlns:operaton="{OPERATON_NS}" xmlns:agata="{AGATA_NS}" xmlns:zeebe="urn:zeebe" xmlns:modeler="urn:modeler" {attrs}><bpmn:startEvent id="S"/></bpmn:process>"#
    ))
}

/// DEP-5: `camunda:`, `operaton:` and `agata:` mean the same.
#[test]
fn vendor_namespaces_are_equivalent() {
    for prefix in ["camunda", "operaton", "agata"] {
        let p = parse(with_attrs(&format!(r#"{prefix}:versionTag="v1""#))).unwrap();
        assert_eq!(
            p.processes[0].version_tag.as_deref(),
            Some("v1"),
            "{prefix}"
        );
        assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    }
}

/// ADR-0024 point 3.
#[test]
fn same_attribute_in_two_vendor_namespaces_is_conflict() {
    let res = parse(with_attrs(
        r#"camunda:versionTag="a" operaton:versionTag="b""#,
    ));
    let d = assert_diag(&res, Code::ConflictingExtension, Some("P"));
    assert_eq!(d.severity, Severity::Error);
    assert!(res.is_err());
}

/// ADR-0024 point 4.
#[test]
fn unknown_vendor_attribute_warns_foreign_is_ignored() {
    let p = parse(with_attrs(
        r#"camunda:bogus="x" camunda:candidateStarterUsers="5" zeebe:foo="1" modeler:executionPlatform="Camunda""#,
    ))
    .unwrap();
    let got: Vec<_> = p.warnings.iter().map(|d| (d.code, d.severity)).collect();
    assert_eq!(
        got,
        [
            (Code::UnknownExtension, Severity::Warning),
            (Code::IgnoredExtension, Severity::Warning)
        ]
    );
    assert_eq!(p.warnings[0].element_id.as_deref(), Some("P"));
    assert!(p.warnings[0].message.contains("bogus"));
}

/// ADR-0062 and ADR-0075: value fields, which belong to the process.
#[test]
fn the_priorities_of_a_process_are_kept() {
    check_priority("taskPriority", |process| process.task_priority);
    check_priority("jobPriority", |process| process.job_priority);
}

fn check_priority(name: &str, of: fn(&CompiledProcess) -> Option<ExprId>) {
    let with_attrs = |attributes: &str| with_attrs(&attributes.replace("taskPriority", name));
    for (attributes, dialect, source) in [
        (r#"camunda:taskPriority="5""#, Dialect::Literal, "5"),
        (r#"operaton:taskPriority="${p}""#, Dialect::Juel, "${p}"),
        (r#"agata:taskPriority="= p + 1""#, Dialect::Feel, " p + 1"),
    ] {
        let parsed = parse(with_attrs(attributes)).unwrap();
        assert_eq!(parsed.warnings, [], "{attributes}");
        let process = &parsed.processes[0];
        let priority = of(process).expect("a priority");
        let expression = process.get_expression(priority).expect("an expression");
        assert_eq!(
            (
                expression.dialect,
                expression.source.as_str(),
                expression.owner
            ),
            (dialect, source, Owner::Process)
        );
        assert!(expression.line > 0);
    }
    for attributes in ["", r#"camunda:taskPriority=" ""#] {
        let parsed = parse(with_attrs(attributes)).unwrap();
        assert_eq!(of(&parsed.processes[0]), None);
    }

    let parsed = parse(with_attrs(r#"camunda:taskPriority="= p""#)).unwrap();
    let found: Vec<_> = parsed.warnings.iter().map(|d| d.code).collect();
    assert_eq!(found, [Code::AmbiguousFeelPrefix]);
    assert_eq!(parsed.warnings[0].element_id.as_deref(), Some("P"));

    let long = "1".repeat(2_000);
    for (value, code) in [
        ("&#10;5&#10;6", Code::InvalidAttribute),
        (&long, Code::ValueTooLong),
    ] {
        let result = parse(with_attrs(&format!(r#"camunda:taskPriority="{value}""#)));
        assert_diag(&result, code, Some("P"));
        assert!(result.is_err());
    }
}

/// ADR-0024: extension children are classified on every flow node, not only on tasks.
#[test]
fn extension_children_are_classified_on_events_and_gateways() {
    let xml = common::process(
        r#"<bpmn:exclusiveGateway id="G"><bpmn:extensionElements><camunda:executionListener class="a.B" event="start"/></bpmn:extensionElements></bpmn:exclusiveGateway>
<bpmn:endEvent id="E"><bpmn:extensionElements><camunda:connector><camunda:connectorId>x</camunda:connectorId></camunda:connector></bpmn:extensionElements></bpmn:endEvent>
<bpmn:intermediateThrowEvent id="I"><bpmn:extensionElements><camunda:script scriptFormat="groovy">1</camunda:script><camunda:bogus/></bpmn:extensionElements></bpmn:intermediateThrowEvent>
<bpmn:task id="T"><bpmn:extensionElements><camunda:executionListener class="a.B" event="start"/></bpmn:extensionElements></bpmn:task>"#,
    );
    let res = parse(xml);
    let g = assert_diag(&res, Code::IgnoredExtension, Some("G"));
    assert_eq!(g.severity, Severity::Warning);
    assert_diag(&res, Code::IgnoredExtension, Some("T"));
    let e = assert_diag(&res, Code::UnsupportedElement, Some("E"));
    assert_eq!(e.severity, Severity::Error);
    assert_diag(&res, Code::UnsupportedElement, Some("I"));
    assert_diag(&res, Code::UnknownExtension, Some("I"));
}

/// DEP-3, NFR-15 (S-2): the process version tag is an identifier.
#[test]
fn version_tag_with_unsafe_characters_is_rejected() {
    let xml = |v: &str| with_attrs(&format!(r#"camunda:versionTag="{v}""#));
    common::assert_unsafe_literals_rejected(&[("versionTag", "P", "versionTag", Box::new(xml))]);
}

/// ENG-12: the version tag is a literal: trimmed, and absent if empty.
#[test]
fn version_tag_is_trimmed_and_empty_is_absent() {
    let tag = |v: &str| {
        let xml = with_attrs(&format!(r#"camunda:versionTag="{v}""#));
        parse(xml).unwrap().processes.remove(0).version_tag
    };
    assert_eq!(tag("&#10; v1 &#10;").as_deref(), Some("v1"));
    assert_eq!(tag(""), None);
    assert_eq!(tag(" &#10; "), None);
}

/// NFR-15: the version tag is capped like other names.
#[test]
fn version_tag_longer_than_max_name_len_is_error() {
    let parse_tag = |len: usize| {
        parse(with_attrs(&format!(
            r#"camunda:versionTag=" {} ""#,
            "v".repeat(len)
        )))
    };
    assert!(parse_tag(1024).is_ok());
    let res = parse_tag(1025);
    assert_diag(&res, Code::ValueTooLong, Some("P"));
}

/// DEP-3, DEP-5: under every vendor prefix the version tag is checked, and the
/// error points at the value, not at the process start tag.
#[test]
fn version_tag_errors_point_at_the_value_under_every_prefix() {
    for prefix in ["camunda", "operaton", "agata"] {
        for (value, code) in [
            ("a&#x9B;b".to_owned(), Code::InvalidAttribute),
            ("v".repeat(1025), Code::ValueTooLong),
        ] {
            let xml = with_attrs(&format!("\n{prefix}:versionTag=\"{value}\""));
            let line = 1 + xml
                .lines()
                .position(|l| l.contains(":versionTag="))
                .unwrap();
            let d = assert_diag(&parse(xml), code, Some("P"));
            assert_eq!(d.line, Some(line as u32), "{prefix}");
            let column = format!("{prefix}:versionTag=\"").len() + 1;
            assert_eq!(d.column, Some(column as u32), "{prefix}");
        }
    }
}
