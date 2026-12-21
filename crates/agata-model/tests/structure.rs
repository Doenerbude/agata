//! Definitions, process selection, IDs and process attributes (plan step 3).

mod common;

use agata_model::model::{Behavior, ElementIdx};
use agata_model::{Code, Limits, ParseOptions, ParsedBpmn, Severity, parse_bpmn};
use common::*;

fn ok(xml: impl AsRef<[u8]>) -> ParsedBpmn {
    match parse(xml) {
        Ok(p) => p,
        Err(e) => panic!("{:#?}", e.diagnostics),
    }
}

fn codes(p: &ParsedBpmn) -> Vec<Code> {
    p.warnings.iter().map(|d| d.code).collect()
}

fn with_limits(xml: String, limits: Limits) -> Result<ParsedBpmn, agata_model::ParseError> {
    let opts = ParseOptions {
        limits,
        ..ParseOptions::default()
    };
    parse_bpmn(xml.as_bytes(), &opts)
}

/// DEP-3: the root must be BPMN `definitions`.
#[test]
fn rejects_non_bpmn_root() {
    let d = assert_fatal(
        &parse(r#"<definitions xmlns="urn:other"/>"#),
        Code::NotBpmnDefinitions,
    );
    assert_eq!(d.line, Some(1));
    let xml = format!(r#"<process xmlns="{BPMN_NS}" id="P"/>"#);
    assert_fatal(&parse(xml), Code::NotBpmnDefinitions);
}

/// DEP-3: a minimal executable process compiles.
#[test]
fn parses_minimal_executable_process() {
    let p = ok(minimal_process());
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    assert_eq!(p.processes.len(), 1);
    let proc = &p.processes[0];
    assert_eq!(proc.key, "P");
    assert_eq!(proc.name, None);
    assert_eq!(proc.line, 3);
    assert!(proc.startable_in_tasklist);
    let ids: Vec<_> = proc.elements.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["Start", "End"]);
    assert_eq!(proc.root, [ElementIdx(0), ElementIdx(1)]);
    assert_eq!(proc.by_id["End"], ElementIdx(1));
    assert!(matches!(proc.elements[0].behavior, Behavior::StartEvent(_)));
    assert!(matches!(proc.elements[1].behavior, Behavior::EndEvent(_)));
    assert_eq!(proc.elements[0].line, 4);
}

/// DEP-3: matching is by namespace URI, not by prefix.
#[test]
fn accepts_any_prefix_and_default_namespace() {
    let fixture = std::fs::read(format!(
        "{}/tests/fixtures/bpmn-js/default-namespace.bpmn",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let p = ok(fixture);
    assert_eq!(p.processes[0].elements.len(), 2);

    let xml = minimal_process()
        .replace("bpmn:", "bpmn2:")
        .replace("xmlns:bpmn=", "xmlns:bpmn2=");
    assert_eq!(ok(xml).processes.len(), 1);
}

/// ADR-0024 point 1: `isExecutable="false"` is skipped without diagnostics.
#[test]
fn is_executable_false_is_skipped_silently() {
    let xml = definitions(
        r#"<bpmn:process id="P" isExecutable="false"><bpmn:startEvent/><bpmn:sequenceFlow/></bpmn:process>"#,
    );
    let p = ok(xml);
    assert!(p.processes.is_empty());
    assert_eq!(codes(&p), [Code::NoExecutableProcess]);
}

/// ADR-0024 point 1: a missing attribute skips the process with a warning.
#[test]
fn missing_is_executable_is_skipped_with_warning() {
    let p = ok(definitions(
        r#"<bpmn:process id="P"><bpmn:startEvent/></bpmn:process>"#,
    ));
    assert!(p.processes.is_empty());
    assert_eq!(
        codes(&p),
        [Code::MissingIsExecutable, Code::NoExecutableProcess]
    );
    let d = &p.warnings[0];
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!((d.element_id.as_deref(), d.line), (Some("P"), Some(3)));
}

/// ADR-0024 point 5: booleans are case-insensitive; anything else is an error.
#[test]
fn invalid_is_executable_value_is_error() {
    let xml = definitions(r#"<bpmn:process id="P" isExecutable="maybe"/>"#);
    let res = parse(xml);
    assert_diag(&res, Code::InvalidAttribute, Some("P"));
    assert!(res.is_err());

    let xml = definitions(
        r#"<bpmn:process id="P" isExecutable="TRUE"><bpmn:startEvent id="S"/></bpmn:process>"#,
    );
    assert_eq!(ok(xml).processes.len(), 1);
}

/// ADR-0024 point 1: no executable process is Ok, with a warning.
#[test]
fn no_executable_process_is_ok_with_warning() {
    let p = ok(definitions(""));
    assert!(p.processes.is_empty());
    assert_eq!(codes(&p), [Code::NoExecutableProcess]);
}

/// ADR-0024 point 1: an error in any executable process fails the result.
#[test]
fn multiple_executable_processes_and_one_bad_fails_all() {
    let good = ok(definitions(
        r#"<bpmn:process id="A" isExecutable="true"><bpmn:startEvent id="SA"/></bpmn:process><bpmn:process id="B" isExecutable="true"><bpmn:startEvent id="SB"/></bpmn:process>"#,
    ));
    assert_eq!(good.processes.len(), 2);

    let res = parse(definitions(
        r#"<bpmn:process id="A" isExecutable="true"><bpmn:startEvent id="S"/></bpmn:process>
<bpmn:process id="B" isExecutable="true"><bpmn:startEvent/></bpmn:process>"#,
    ));
    assert_diag(&res, Code::MissingId, None);
    assert!(res.is_err());
}

/// DEP-3: IDs are unique document-wide, also across skipped processes.
#[test]
fn duplicate_id_is_document_wide() {
    let xml = definitions(
        r#"<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="Dup"/>
</bpmn:process>
<bpmn:process id="Q" isExecutable="false">
<bpmn:endEvent id="Dup"/>
</bpmn:process>"#,
    );
    let res = parse(xml);
    let d = assert_diag(&res, Code::DuplicateId, Some("Dup"));
    assert_eq!(d.line, Some(7));
    assert!(d.message.contains("line 4"), "{d}");
}

/// DEP-3: flow nodes and processes need an ID of at most `max_id_len` bytes.
#[test]
fn missing_id_is_error() {
    let res = parse(process("<bpmn:startEvent/>"));
    let d = assert_diag(&res, Code::MissingId, None);
    assert_eq!(d.line, Some(4));

    let res = parse(definitions(r#"<bpmn:process isExecutable="true"/>"#));
    assert_diag(&res, Code::MissingId, None);
}

#[test]
fn id_longer_than_limit_is_error() {
    let max = Limits::default().max_id_len;
    let id = |n: usize| process(&format!(r#"<bpmn:startEvent id="{}"/>"#, "a".repeat(n)));
    assert!(parse(id(max)).is_ok());
    let res = parse(id(max + 1));
    let d = assert_diag(&res, Code::IdTooLong, None);
    assert!(d.message.len() < 300);
}

/// DEP-3, DEP-5: process attributes, in any vendor namespace.
#[test]
fn process_attributes() {
    let attrs = |a: &str| {
        definitions(&format!(
            r#"<bpmn:process id="P" isExecutable="true" {a}><bpmn:startEvent id="S"/></bpmn:process>"#
        ))
    };
    let proc = |a: &str| ok(attrs(a)).processes.remove(0);

    let p = proc(r#"name="Order" camunda:versionTag="v1" camunda:historyTimeToLive="180""#);
    assert_eq!(p.name.as_deref(), Some("Order"));
    assert_eq!(p.version_tag.as_deref(), Some("v1"));
    assert_eq!(p.history_ttl_days, Some(180));

    assert_eq!(
        proc(r#"camunda:historyTimeToLive="P30D""#).history_ttl_days,
        Some(30)
    );
    assert_eq!(proc("").history_ttl_days, None);
    assert!(proc("").startable_in_tasklist);
    assert!(!proc(r#"camunda:isStartableInTasklist="false""#).startable_in_tasklist);
    assert!(!proc(r#"camunda:isStartableInTasklist="off""#).startable_in_tasklist);

    for bad in [
        r#"camunda:historyTimeToLive="soon""#,
        r#"camunda:historyTimeToLive="P1Y""#,
        r#"camunda:historyTimeToLive="""#,
        r#"camunda:isStartableInTasklist="x""#,
    ] {
        assert_diag(&parse(attrs(bad)), Code::InvalidAttribute, Some("P"));
    }

    let xml = definitions(
        r#"<bpmn:process id="P" isExecutable="true" xmlns:operaton="http://operaton.org/schema/1.0/bpmn" operaton:versionTag="o1"><bpmn:startEvent id="S"/></bpmn:process>"#,
    );
    assert_eq!(ok(xml).processes[0].version_tag.as_deref(), Some("o1"));
}

/// NFR-15: flow nodes plus flows per document are capped.
#[test]
fn flow_element_limit_is_enforced() {
    let ends = |n: usize| {
        process(
            &(0..n)
                .map(|i| match i {
                    0 => r#"<bpmn:startEvent id="S"/>"#.to_owned(),
                    _ => format!(r#"<bpmn:endEvent id="E{i}"/>"#),
                })
                .collect::<String>(),
        )
    };
    let limits = Limits {
        max_flow_elements: 3,
        ..Limits::default()
    };
    assert!(with_limits(ends(3), limits.clone()).is_ok());
    let res = with_limits(ends(4), limits);
    assert_diag(&res, Code::LimitFlowElements, None);
}
