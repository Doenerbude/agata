//! Vendor namespaces and extension attributes (plan step 4).

mod common;

use agata_model::{Code, Severity};
use common::*;

const OPERATON_NS: &str = "http://operaton.org/schema/1.0/bpmn";
const AGATA_NS: &str = "http://agata.dev/schema/1.0/bpmn";

fn with_attrs(attrs: &str) -> String {
    definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true" xmlns:operaton="{OPERATON_NS}" xmlns:agata="{AGATA_NS}" xmlns:zeebe="urn:zeebe" xmlns:modeler="urn:modeler" {attrs}/>"#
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
        r#"camunda:bogus="x" camunda:taskPriority="5" zeebe:foo="1" modeler:executionPlatform="Camunda""#,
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
