//! Robustness of the whole parser (plan step 8, test 94).

mod common;

use agata_model::expr::{ExprId, Owner};
use agata_model::model::{
    Behavior, Binding, BusinessRule, CatchEvent, CompiledProcess, Element, ElementIdx,
    ExternalTaskDef, FlowIdx, FormDef, MapKey, MappingValue, RepeatingTimerDef, TimerDef,
};
use agata_model::{Code, Severity};
use common::*;
use proptest::prelude::*;

const FIXTURES: &[&str] = &[
    "camunda7/order-m1a.bpmn",
    "camunda7/java-delegates.bpmn",
    "camunda7/modeler-root-namespaces.bpmn",
    "agata/feel.bpmn",
    "unsupported/kitchen-sink.bpmn",
    "bpmn-js/default-namespace.bpmn",
    "camunda8/zeebe-service-task.bpmn",
];

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Every expression ID an element refers to.
fn element_exprs(e: &Element) -> Vec<ExprId> {
    fn value(v: &MappingValue, out: &mut Vec<ExprId>) {
        match v {
            MappingValue::Null => {}
            MappingValue::Expr(x) => out.push(*x),
            MappingValue::List(items) => items.iter().for_each(|i| value(i, out)),
            MappingValue::Map(entries) => entries.iter().for_each(|(key, i)| {
                if let MapKey::Expr(x) = key {
                    out.push(*x);
                }
                value(i, out);
            }),
        }
    }
    fn binding(b: &Binding, out: &mut Vec<ExprId>) {
        if let Binding::Version(x) | Binding::VersionTag(x) = b {
            out.push(*x);
        }
    }
    fn form(f: &Option<FormDef>, out: &mut Vec<ExprId>) {
        match f {
            Some(FormDef::Key(x)) => out.push(*x),
            Some(FormDef::Ref {
                form_id,
                binding: b,
            }) => {
                out.push(*form_id);
                binding(b, out);
            }
            None => {}
        }
    }
    fn external(t: &ExternalTaskDef, out: &mut Vec<ExprId>) {
        out.push(t.topic);
        out.extend(t.priority);
    }
    let mut out: Vec<ExprId> = e.retry_time_cycle.into_iter().collect();
    for p in e.io.inputs.iter().chain(&e.io.outputs) {
        value(&p.value, &mut out);
    }
    match &e.behavior {
        Behavior::StartEvent(d) => form(&d.form, &mut out),
        Behavior::ServiceTask(t) | Behavior::BusinessRuleTask(BusinessRule::External(t)) => {
            external(t, &mut out);
        }
        Behavior::UserTask(u) => {
            out.extend(u.assignee);
            out.extend(&u.candidate_users);
            out.extend(&u.candidate_groups);
            out.extend(
                [u.due_date, u.follow_up_date, u.priority]
                    .into_iter()
                    .flatten(),
            );
            form(&u.form, &mut out);
        }
        Behavior::BusinessRuleTask(BusinessRule::Decision(d)) => {
            out.push(d.decision);
            out.extend(d.tenant_id);
            binding(&d.binding, &mut out);
        }
        Behavior::IntermediateCatchEvent(CatchEvent::Timer(
            TimerDef::Date(x) | TimerDef::Duration(x),
        )) => out.push(*x),
        _ => {}
    }
    out.extend(
        e.behavior
            .repeating_timer()
            .map(RepeatingTimerDef::expression),
    );
    out
}

/// Structural invariants of a successful parse: indexes are in range, the
/// lookup maps agree with the arrays and every position is set.
fn check_process(p: &CompiledProcess) -> Result<(), TestCaseError> {
    let (ne, nf, nx) = (p.elements.len(), p.flows.len(), p.expressions.len());
    let element = |i: ElementIdx| (i.0 as usize) < ne;
    let flow = |i: FlowIdx| (i.0 as usize) < nf;
    let expr = |i: ExprId| (i.0 as usize) < nx;
    prop_assert!(p.line >= 1);
    prop_assert!(p.root.iter().all(|i| element(*i)));
    for e in &p.elements {
        prop_assert!(e.line >= 1);
        prop_assert!(e.parent.is_none_or(element));
        if let Some(event) = e.behavior.boundary() {
            prop_assert!(element(event.attached_to));
            prop_assert!(p.element(event.attached_to).behavior.is_activity());
        }
        prop_assert!(e.incoming.iter().chain(&e.outgoing).all(|f| flow(*f)));
        prop_assert!(e.default_flow.is_none_or(flow));
        prop_assert!(element_exprs(e).into_iter().all(expr));
    }
    for f in &p.flows {
        prop_assert!(f.line >= 1);
        prop_assert!(element(f.source) && element(f.target));
        prop_assert!(f.condition.is_none_or(expr));
    }
    for x in &p.expressions {
        prop_assert!(x.line >= 1);
        match x.owner {
            Owner::Process => {}
            Owner::Element(i) => prop_assert!(element(i)),
            Owner::Flow(i) => prop_assert!(flow(i)),
        }
    }
    prop_assert_eq!(p.by_id.len(), p.elements.len());
    for (id, idx) in &p.by_id {
        prop_assert!(element(*idx));
        prop_assert_eq!(&p.element(*idx).id, id);
    }
    prop_assert_eq!(p.flow_by_id.len(), p.flows.len());
    for (id, idx) in &p.flow_by_id {
        prop_assert!(flow(*idx));
        prop_assert_eq!(&p.flow(*idx).id, id);
    }
    Ok(())
}

/// Whatever the input: no panic; an `Err` has an error; every error has a
/// position unless it is a limit error; an `Ok` is structurally consistent.
fn check(doc: &[u8]) -> Result<(), TestCaseError> {
    match parse(doc) {
        Ok(p) => {
            for w in &p.warnings {
                prop_assert_eq!(w.severity, Severity::Warning);
            }
            for process in &p.processes {
                check_process(process)?;
            }
        }
        Err(e) => {
            prop_assert!(e.diagnostics.iter().any(|d| d.severity == Severity::Error));
            for d in e
                .diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error)
            {
                let limit =
                    d.code.as_str().starts_with("limit-") || d.code == Code::TooManyDiagnostics;
                prop_assert!(limit || d.line.is_some(), "no position: {d}");
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
enum Mutation {
    Flip { at: usize, byte: u8 },
    Truncate { at: usize },
    Splice { from: usize, len: usize, to: usize },
    Delete { from: usize, len: usize },
}

fn mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        (any::<usize>(), any::<u8>()).prop_map(|(at, byte)| Mutation::Flip { at, byte }),
        any::<usize>().prop_map(|at| Mutation::Truncate { at }),
        (any::<usize>(), 0..300_usize, any::<usize>())
            .prop_map(|(from, len, to)| Mutation::Splice { from, len, to }),
        (any::<usize>(), 0..300_usize).prop_map(|(from, len)| Mutation::Delete { from, len }),
    ]
}

fn apply(mut doc: Vec<u8>, m: &Mutation) -> Vec<u8> {
    if doc.is_empty() {
        return doc;
    }
    let n = doc.len();
    match *m {
        Mutation::Flip { at, byte } => doc[at % n] = byte,
        Mutation::Truncate { at } => doc.truncate(at % n),
        Mutation::Splice { from, len, to } => {
            let from = from % n;
            let piece = doc[from..(from + len).min(n)].to_vec();
            let to = to % doc.len();
            doc.splice(to..to, piece);
        }
        Mutation::Delete { from, len } => {
            let from = from % n;
            doc.drain(from..(from + len).min(n));
        }
    }
    doc
}

/// A random child of a process: a flow node with random attributes and
/// extension children, or a flow between random ids.
fn soup_item() -> impl Strategy<Value = String> {
    let tags = prop::sample::select(vec![
        "startEvent",
        "endEvent",
        "task",
        "userTask",
        "serviceTask",
        "businessRuleTask",
        "exclusiveGateway",
        "parallelGateway",
        "inclusiveGateway",
        "intermediateThrowEvent",
        "intermediateCatchEvent",
        "scriptTask",
        "subProcess",
        "boundaryEvent",
    ]);
    let attrs = prop::sample::select(vec![
        "",
        r#"camunda:type="external" camunda:topic="t""#,
        r#"camunda:class="a.B""#,
        r#"camunda:asyncBefore="true""#,
        r#"camunda:asyncAfter="maybe""#,
        r#"camunda:assignee="${u}" camunda:candidateGroups="a,${b},c""#,
        r#"camunda:decisionRef="d" camunda:decisionRefBinding="version""#,
        r#"default="F1""#,
        r#"camunda:formKey="k" camunda:formRef="r""#,
        r#"camunda:unknown="x""#,
        r#"attachedToRef="N1""#,
        r#"attachedToRef="N2" cancelActivity="false""#,
    ]);
    let inner = prop::sample::select(vec![
        "",
        "<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name=\"a\">1</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements>",
        "<bpmn:extensionElements><camunda:inputOutput><camunda:outputParameter><camunda:list><camunda:map/></camunda:list></camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements>",
        "<bpmn:extensionElements><camunda:properties><camunda:property name=\"p\"/></camunda:properties><camunda:failedJobRetryTimeCycle>${x}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>",
        "<bpmn:terminateEventDefinition/>",
        "<bpmn:timerEventDefinition><bpmn:timeDuration>PT1S</bpmn:timeDuration></bpmn:timerEventDefinition>",
        "<bpmn:timerEventDefinition><bpmn:timeDate>${d}</bpmn:timeDate></bpmn:timerEventDefinition>",
        "<bpmn:timerEventDefinition><bpmn:timeCycle>R/PT1M</bpmn:timeCycle></bpmn:timerEventDefinition>",
        "<bpmn:multiInstanceLoopCharacteristics/>",
        "<bpmn:incoming>F1</bpmn:incoming>",
    ]);
    let node = (tags, attrs, inner, 0..6_u8)
        .prop_map(|(t, a, i, n)| format!(r#"<bpmn:{t} id="N{n}" {a}>{i}</bpmn:{t}>"#));
    let flow = (0..6_u8, 0..6_u8, 0..3_u8).prop_map(|(a, b, c)| {
        let cond = if c == 0 {
            "<bpmn:conditionExpression>${x &lt; 1}</bpmn:conditionExpression>"
        } else {
            ""
        };
        format!(r#"<bpmn:sequenceFlow id="F{a}{b}{c}" sourceRef="N{a}" targetRef="N{b}">{cond}</bpmn:sequenceFlow>"#)
    });
    prop_oneof![node, flow]
}

proptest! {
    /// NFR-15: mutated documents never panic the parser.
    #[test]
    fn proptest_parser_never_panics_on_mutated_fixtures(
        which in 0..FIXTURES.len(),
        mutations in prop::collection::vec(mutation(), 1..8),
    ) {
        let doc = mutations.iter().fold(fixture(FIXTURES[which]), apply);
        check(&doc)?;
    }

    /// NFR-15: random element soup inside a process never panics the parser.
    #[test]
    fn proptest_parser_never_panics_on_element_soup(
        items in prop::collection::vec(soup_item(), 0..24),
    ) {
        let xml = process(&items.concat());
        check(xml.as_bytes())?;
    }
}
