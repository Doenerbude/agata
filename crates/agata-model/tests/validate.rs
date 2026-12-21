//! Graph validation (plan step 8, section 2.8 rules 5, 6, 8 and 16).

mod common;

use agata_model::{Code, Severity};
use common::*;

fn flow(id: &str, from: &str, to: &str) -> String {
    format!(r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}"/>"#)
}

/// Rule 5.
#[test]
fn process_without_start_event_is_error() {
    let res = parse(process(&format!(
        r#"<bpmn:task id="T"/><bpmn:endEvent id="E"/>{}"#,
        flow("F", "T", "E")
    )));
    let d = assert_diag(&res, Code::NoStartEvent, Some("P"));
    assert_eq!(d.severity, Severity::Error);
    assert!(d.line.is_some());
}

/// Rule 5.
#[test]
fn two_none_start_events_are_error() {
    let res = parse(process(
        r#"<bpmn:startEvent id="S1"/><bpmn:startEvent id="S2"/>"#,
    ));
    let d = assert_diag(&res, Code::MultipleNoneStartEvents, Some("P"));
    assert_eq!(d.severity, Severity::Error);
}

/// Rule 6.
#[test]
fn start_with_incoming_and_end_with_outgoing_are_errors() {
    let res = parse(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:task id="T"/><bpmn:endEvent id="E"/>{}{}{}"#,
        flow("F1", "S", "T"),
        flow("F2", "T", "E"),
        flow("F3", "T", "S") + &flow("F4", "E", "T"),
    )));
    assert_eq!(
        assert_diag(&res, Code::StartEventHasIncoming, Some("S")).severity,
        Severity::Error
    );
    assert_diag(&res, Code::EndEventHasOutgoing, Some("E"));
}

/// Rule 8.
#[test]
fn parallel_gateway_without_outgoing_is_error() {
    let res = parse(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="G"/>{}"#,
        flow("F", "S", "G")
    )));
    assert_diag(&res, Code::GatewayWithoutOutgoing, Some("G"));
}

/// Rule 16.
#[test]
fn unreachable_element_warns() {
    let res = parse(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/><bpmn:task id="Island"/><bpmn:endEvent id="E2"/>{}{}"#,
        flow("F1", "S", "E"),
        flow("F2", "Island", "E2"),
    )));
    let p = res.expect("warnings only");
    let got: Vec<_> = p
        .warnings
        .iter()
        .map(|d| (d.code, d.element_id.as_deref().unwrap_or_default()))
        .collect();
    assert_eq!(
        got,
        [(Code::Unreachable, "Island"), (Code::Unreachable, "E2")]
    );
    assert_eq!(p.warnings[0].severity, Severity::Warning);
    assert!(p.warnings[0].line.is_some());
}

/// Rule 16: the walks use no recursion. A 10k chain (with a cycle back to
/// the start of the chain) on a small stack.
#[test]
fn graph_walk_on_10k_chain_with_small_stack() {
    let n = 10_000;
    let mut body = String::from(r#"<bpmn:startEvent id="S"/>"#);
    for i in 0..n {
        body += &format!(r#"<bpmn:task id="T{i}"/>"#);
    }
    body += r#"<bpmn:endEvent id="E"/>"#;
    body += &flow("F", "S", "T0");
    for i in 1..n {
        body += &flow(&format!("F{i}"), &format!("T{}", i - 1), &format!("T{i}"));
    }
    body += &flow("Last", &format!("T{}", n - 1), "E");
    body += &flow("Back", &format!("T{}", n - 1), "T0");
    let xml = process(&body);
    let opts = agata_model::ParseOptions {
        limits: agata_model::Limits {
            max_flow_elements: 100_000,
            ..agata_model::Limits::default()
        },
        ..agata_model::ParseOptions::default()
    };
    let res = guarded(Some(256 * 1024), move || {
        agata_model::parse_bpmn(xml.as_bytes(), &opts).map(|p| p.processes[0].elements.len())
    });
    assert_eq!(res, Ok(n + 2));
}
