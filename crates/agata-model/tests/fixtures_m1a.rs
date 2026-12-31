//! Fixture documents (plan step 8, tests 89-93).

mod common;

use agata_model::model::{Behavior, EndResult};
use agata_model::model::{BusinessRule, TopicOrigin};
use agata_model::{Code, ParsedBpmn};
use common::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn parsed(name: &str) -> ParsedBpmn {
    match parse(fixture(name)) {
        Ok(p) => p,
        Err(e) => panic!("{name}: {:#?}", e.diagnostics),
    }
}

/// ENG-1, ENG-10, ENG-13: a Camunda Modeler 5.x order process compiles clean.
#[test]
fn camunda_modeler_order_fixture_compiles_without_warnings() {
    let p = parsed("camunda7/order-m1a.bpmn");
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    assert_eq!(p.processes.len(), 1);
    let proc = &p.processes[0];
    assert_eq!(proc.key, "Process_Order");
    assert_eq!(proc.history_ttl_days, Some(180));
    assert_eq!(proc.elements.len(), 10);
    assert_eq!(proc.flows.len(), 10);
    let el = |id: &str| &proc.elements[proc.by_id[id].0 as usize];

    let review = el("Activity_Review");
    assert!(matches!(&review.behavior, Behavior::UserTask(u)
        if u.candidate_users.len() == 2 && u.candidate_groups.len() == 2 && u.form.is_some()));
    assert_eq!(review.properties.len(), 2);

    let charge = el("Activity_Charge");
    assert!(charge.asynchrony.before && charge.asynchrony.exclusive);
    assert_eq!(charge.io.inputs.len(), 4);
    assert_eq!(charge.io.outputs.len(), 1);
    assert!(charge.retry_time_cycle.is_some());

    let gw = el("Gateway_Approved");
    assert_eq!(gw.outgoing.len(), 3);
    assert_eq!(gw.default_flow, Some(proc.flow_by_id["Flow_Rejected"]));
    let small = &proc.flows[proc.flow_by_id["Flow_Small"].0 as usize];
    let cond = &proc.expressions[small.condition.unwrap().0 as usize];
    assert_eq!(cond.source, "${amount < 1000}");

    assert!(matches!(
        el("Event_Rejected").behavior,
        Behavior::EndEvent(EndResult::Terminate)
    ));
    assert!(matches!(
        el("Event_Done").behavior,
        Behavior::EndEvent(EndResult::None)
    ));
    assert!(matches!(
        el("Activity_Shipping").behavior,
        Behavior::BusinessRuleTask(_)
    ));
}

/// ADR-0025: Java delegates become external tasks with warnings.
#[test]
fn java_delegate_fixture_warnings() {
    let p = parsed("camunda7/java-delegates.bpmn");
    let got: Vec<_> = p
        .warnings
        .iter()
        .map(|d| (d.code, d.element_id.as_deref().unwrap_or_default()))
        .collect();
    assert_eq!(
        got,
        [
            (Code::JavaDelegateAsExternalTask, "Task_Class"),
            (Code::JavaDelegateAsExternalTask, "Task_Bean"),
            (Code::JavaDelegateAsExternalTask, "Task_Expression"),
            (Code::IgnoredExtension, "Task_Expression"),
            (Code::JavaDelegateAsExternalTask, "Rule_Class"),
        ]
    );
    assert!(p.warnings.iter().all(|d| d.line.is_some()));
    let proc = &p.processes[0];
    let topic = |id: &str| -> (TopicOrigin, String) {
        let def = match &proc.elements[proc.by_id[id].0 as usize].behavior {
            Behavior::ServiceTask(d) | Behavior::BusinessRuleTask(BusinessRule::External(d)) => {
                d.clone()
            }
            other => panic!("{id}: {other:?}"),
        };
        (
            def.origin,
            proc.expressions[def.topic.0 as usize].source.clone(),
        )
    };
    assert_eq!(
        topic("Task_Class"),
        (TopicOrigin::JavaClass, "com.acme.ChargeDelegate".into())
    );
    assert_eq!(
        topic("Task_Bean"),
        (TopicOrigin::DelegateExpression, "chargeBean".into())
    );
    assert_eq!(
        topic("Task_Expression"),
        (TopicOrigin::Expression, "${payments.charge(order)}".into())
    );
    assert_eq!(topic("Rule_Class").0, TopicOrigin::JavaClass);
}

/// Removes byte offsets, which depend on the length of the namespace URI.
fn strip_offsets(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            map.remove("offset");
            map.values_mut().for_each(strip_offsets);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_offsets),
        _ => {}
    }
}

/// DEP-5: `camunda:`, `operaton:` and `agata:` compile to the same model.
#[test]
fn operaton_and_agata_namespaces_compile_identically() {
    let original = String::from_utf8(fixture("camunda7/order-m1a.bpmn")).unwrap();
    let compile = |uri: &str| {
        let xml = original.replace(CAMUNDA_NS, uri);
        assert_ne!(xml, original);
        let p = parse(xml).unwrap_or_else(|e| panic!("{uri}: {:#?}", e.diagnostics));
        assert!(p.warnings.is_empty(), "{uri}: {:#?}", p.warnings);
        let mut json = serde_json::to_value(&p.processes).unwrap();
        strip_offsets(&mut json);
        json
    };
    let mut camunda = serde_json::to_value(&parsed("camunda7/order-m1a.bpmn").processes).unwrap();
    strip_offsets(&mut camunda);
    assert_eq!(compile("http://operaton.org/schema/1.0/bpmn"), camunda);
    assert_eq!(compile("http://agata.dev/schema/1.0/bpmn"), camunda);
}

/// ENG-12, ADR-0023: an `agata:` model uses FEEL with `=` and gets no warnings.
#[test]
fn agata_native_feel_fixture() {
    let p = parsed("agata/feel.bpmn");
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    let proc = &p.processes[0];
    let feel: Vec<_> = proc
        .expressions
        .iter()
        .filter(|e| e.dialect == agata_model::expr::Dialect::Feel)
        .map(|e| e.source.as_str())
        .collect();
    assert_eq!(
        feel,
        // Elements first, then the conditions of the flows.
        [
            "reviewer",
            "topic",
            "amount + 1",
            "R3/PT10M",
            "order.amount > 100"
        ]
    );
    assert!(proc.expressions.iter().all(|e| e.line > 0));
}

/// DEP-3: every problem is reported in one call, in document order, with a line.
#[test]
fn all_errors_reported_in_one_call() {
    let res = parse(fixture("unsupported/kitchen-sink.bpmn"));
    let e = res.expect_err("the kitchen sink must fail");
    let errors: Vec<_> = e
        .diagnostics
        .iter()
        .filter(|d| d.severity == agata_model::Severity::Error)
        .collect();
    let codes: Vec<_> = errors
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    assert_eq!(
        codes,
        [
            (Code::UnsupportedElement, Some("Script")),
            (Code::UnsupportedEventDefinition, Some("Boundary")),
            (Code::UnsupportedEventDefinition, Some("Signal")),
            (Code::UnsupportedElement, Some("Inclusive")),
            (Code::ServiceTaskWithoutImplementation, Some("Empty")),
            (Code::ConflictingFormDefinition, Some("Form")),
            (Code::InvalidIoMapping, Some("EndIo")),
            (Code::UnsupportedElement, Some("Connector")),
            (Code::GatewayWithoutOutgoing, Some("Xor")),
        ]
    );
    assert!(
        e.diagnostics
            .iter()
            .all(|d| d.line.is_some() && d.column.is_some())
    );
    let lines: Vec<_> = e.diagnostics.iter().map(|d| d.line).collect();
    assert!(lines.windows(2).all(|w| w[0] <= w[1]), "{lines:?}");
}
