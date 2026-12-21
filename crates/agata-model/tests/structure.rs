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

/// Review S-LOW-2: IDs are NCNames (`xsd:ID`).
#[test]
fn rejects_ids_that_are_not_ncnames() {
    for bad in ["1abc", "a b", "a:b", "-x", "a\u{202E}b", "a\u{85}b", "a<b"] {
        let bad = bad.replace('<', "&lt;");
        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="{bad}"/>"#
        ));
        let res = parse(xml);
        let d = assert_diag(&res, Code::InvalidAttribute, None);
        assert_eq!(d.severity, Severity::Error, "{bad:?}");
    }
    let xml = process(
        r#"<bpmn:startEvent id="_S.1-a"/><bpmn:endEvent id="Ünï"/><bpmn:sequenceFlow id="F" sourceRef="_S.1-a" targetRef="Ünï"/>"#,
    );
    ok(xml);
}

/// Review S-LOW-2: echoed input is capped and escaped; `element_id` is capped.
#[test]
fn echoed_values_are_escaped_and_capped() {
    let xml = process(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>
        <bpmn:serviceTask id="T" camunda:type="ex&#x9F;[31m&#x202E;ternal"/>"#,
    );
    let res = parse(xml);
    let d = assert_diag(&res, Code::InvalidAttribute, Some("T"));
    assert!(
        !d.message.chars().any(|c| c.is_control() || c == '\u{202E}'),
        "{:?}",
        d.message
    );
    assert!(d.message.contains("\\u{009F}") && d.message.contains("\\u{202E}"));

    let long = "x".repeat(300);
    let xml = process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:foo id="{long}"/>"#
    ));
    let res = parse(xml);
    let d = assert_diag(&res, Code::UnsupportedElement, None);
    assert!(d.element_id.as_deref().unwrap().chars().count() <= 121);
}

/// Review R-minor-1: a dropped node does not cascade.
#[test]
fn dropped_flow_node_does_not_cascade() {
    let res = parse(process(r#"<bpmn:startEvent/><bpmn:endEvent id="E"/>"#));
    let all = &res.as_ref().unwrap_err().diagnostics;
    assert_eq!(all.len(), 1, "{all:#?}");
    assert_eq!(all[0].code, Code::MissingId);

    // A flow to the dropped node is not reported again either.
    let res = parse(process(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E"/>"#,
    ));
    let all = &res.as_ref().unwrap_err().diagnostics;
    assert_eq!(all.len(), 1, "{all:#?}");
    assert_eq!(all[0].code, Code::MissingId);
}

/// Review R-minor-4: the cap keeps the first diagnostics in document order.
#[test]
fn diagnostic_cap_keeps_document_order() {
    // The flow errors are found after the node errors but come first in the
    // document.
    let xml = process(
        r#"<bpmn:startEvent id="S"/>
<bpmn:sequenceFlow id="F1" sourceRef="S" targetRef="Nowhere"/>
<bpmn:complexGateway id="G1"/>
<bpmn:complexGateway id="G2"/>
<bpmn:complexGateway id="G3"/>"#,
    );
    let res = with_limits(
        xml,
        Limits {
            max_diagnostics: 2,
            ..Limits::default()
        },
    );
    let all = &res.unwrap_err().diagnostics;
    assert_eq!(all.len(), 3, "{all:#?}");
    assert_eq!(all[0].code, Code::UnresolvedReference);
    assert_eq!(all[1].code, Code::UnsupportedElement);
    assert_eq!(all[2].code, Code::TooManyDiagnostics);
    assert_eq!(all[2].severity, Severity::Error);
}

/// Review R-nit: typed accessors for indexes.
#[test]
fn process_accessors_resolve_indexes() {
    let p = &ok(minimal_process()).processes[0];
    let f = p.flow(p.flow_by_id["F1"]);
    assert_eq!(p.element(f.source).id, "Start");
    assert_eq!(p.element(f.target).id, "End");
}

/// Review R2 R-minor-2: a validated ID is kept unchanged in `element_id`.
#[test]
fn valid_long_id_is_kept_unchanged_in_element_id() {
    let id = "T".repeat(200);
    let xml = process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:serviceTask id="{id}"/>"#
    ));
    let res = parse(xml);
    let d = assert_diag(&res, Code::ServiceTaskWithoutImplementation, None);
    assert_eq!(d.element_id.as_deref(), Some(id.as_str()));
}

/// Review R2 S-LOW-1: invisible and line-separator characters are unsafe.
#[test]
fn invisible_characters_are_rejected_in_ids_and_topics_and_escaped() {
    let chars = [
        '\u{200B}',
        '\u{200C}',
        '\u{200D}',
        '\u{2028}',
        '\u{2029}',
        '\u{2060}',
        '\u{2064}',
        '\u{FEFF}',
        '\u{FFF9}',
        '\u{FFFB}',
        '\u{E0001}',
        '\u{E007F}',
        '\u{180E}',
        '\u{3164}',
        '\u{115F}',
        '\u{1160}',
        '\u{00AD}',
        '\u{034F}',
        '\u{0600}',
        '\u{180B}',
        '\u{206A}',
        '\u{FE0F}',
        '\u{FFA0}',
        '\u{1D173}',
        '\u{E0100}',
    ];
    for c in chars {
        let hex = format!("&#x{:X};", u32::from(c));
        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="a{hex}b"/>"#
        ));
        assert_diag(&parse(xml), Code::InvalidAttribute, None);

        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:serviceTask id="T" camunda:class="a{hex}b"/>"#
        ));
        let d = assert_diag(&parse(xml), Code::InvalidAttribute, Some("T"));
        assert!(!d.message.contains(c), "{c:?} echoed: {}", d.message);

        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:serviceTask id="T" camunda:type="x{hex}y"/>"#
        ));
        let d = assert_diag(&parse(xml), Code::InvalidAttribute, Some("T"));
        assert!(!d.message.contains(c), "{c:?} echoed: {}", d.message);
    }
}

/// Review R2: `get_*` accessors return `None` for foreign indexes.
#[test]
fn get_accessors_return_none_out_of_range() {
    use agata_model::expr::ExprId;
    use agata_model::model::FlowIdx;
    let p = &ok(minimal_process()).processes[0];
    assert!(p.get_element(p.by_id["Start"]).is_some());
    assert!(p.get_element(ElementIdx(99)).is_none());
    assert!(p.get_flow(p.flow_by_id["F1"]).is_some());
    assert!(p.get_flow(FlowIdx(99)).is_none());
    assert!(p.get_expression(ExprId(99)).is_none());
}

/// NFR-15: with `max_diagnostics` 0 or 1, a document whose errors were dropped
/// still fails, with a single `too-many-diagnostics` error.
#[test]
fn dropped_unsafe_literal_errors_still_fail_the_document() {
    // A warning comes first in the document, then two unsafe literals.
    let xml = process(
        r#"<bpmn:startEvent id="S" camunda:bogus="x"/>
<bpmn:userTask id="U1" camunda:assignee="a&#x9B;"/>
<bpmn:userTask id="U2" camunda:assignee="b&#x9B;"/>"#,
    );
    for (max, kept) in [(0, vec![]), (1, vec![Code::UnknownExtension])] {
        let res = with_limits(
            xml.clone(),
            Limits {
                max_diagnostics: max,
                ..Limits::default()
            },
        );
        let all = res.unwrap_err().diagnostics;
        let codes: Vec<_> = all.iter().map(|d| d.code).collect();
        let mut expected = kept;
        expected.push(Code::TooManyDiagnostics);
        assert_eq!(codes, expected, "max {max}: {all:#?}");
        assert_eq!(all.last().unwrap().severity, Severity::Error);
    }
}
