//! Flow nodes, flows, conditions, defaults and gateway rules (plan step 5).

mod common;

use agata_model::expr::{Dialect, ExprId, Owner};
use agata_model::model::{Behavior, CompiledProcess, ElementIdx, FlowIdx, GatewayKind};
use agata_model::{Code, Limits, ParseOptions, ParsedBpmn, Severity, parse_bpmn};
use common::*;

fn ok(xml: impl AsRef<[u8]>) -> ParsedBpmn {
    match parse(xml) {
        Ok(p) => p,
        Err(e) => panic!("{:#?}", e.diagnostics),
    }
}

fn proc(body: &str) -> CompiledProcess {
    ok(process(body)).processes.remove(0)
}

fn idx(p: &CompiledProcess, id: &str) -> ElementIdx {
    p.by_id[id]
}

fn flow(id: &str, from: &str, to: &str) -> String {
    format!(r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}" />"#)
}

fn cond_flow(id: &str, from: &str, to: &str, cond: &str) -> String {
    format!(
        r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}"><bpmn:conditionExpression xsi:type="bpmn:tFormalExpression" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">{cond}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    )
}

/// ADR-0024: the M1a flow nodes compile with their kinds.
#[test]
fn m1a_flow_nodes_compile_with_kinds() {
    let body = [
        r#"<bpmn:startEvent id="S"/>"#,
        r#"<bpmn:intermediateThrowEvent id="M"/>"#,
        r#"<bpmn:exclusiveGateway id="X"/>"#,
        r#"<bpmn:parallelGateway id="PG"/>"#,
        r#"<bpmn:task id="T"/>"#,
        r#"<bpmn:manualTask id="MT"/>"#,
        r#"<bpmn:userTask id="UT"/>"#,
        r#"<bpmn:serviceTask id="ST" camunda:type="external" camunda:topic="t"/>"#,
        r#"<bpmn:businessRuleTask id="BT" camunda:decisionRef="d"/>"#,
        r#"<bpmn:endEvent id="E"/>"#,
        &flow("F1", "S", "M"),
        &flow("F2", "M", "E"),
        &flow("F3", "X", "E"),
        &flow("F4", "PG", "E"),
    ]
    .join("\n");
    let p = proc(&body);
    let kind = |id: &str| p.elements[idx(&p, id).0 as usize].behavior.clone();
    assert!(matches!(kind("S"), Behavior::StartEvent(_)));
    assert!(matches!(kind("M"), Behavior::IntermediateThrowEvent));
    assert_eq!(kind("X"), Behavior::Gateway(GatewayKind::Exclusive));
    assert_eq!(kind("PG"), Behavior::Gateway(GatewayKind::Parallel));
    assert_eq!(kind("T"), Behavior::Task);
    assert_eq!(kind("MT"), Behavior::ManualTask);
    assert!(matches!(kind("UT"), Behavior::UserTask(_)));
    assert!(matches!(kind("ST"), Behavior::ServiceTask(_)));
    assert!(matches!(kind("BT"), Behavior::BusinessRuleTask(_)));
    assert!(matches!(kind("E"), Behavior::EndEvent(_)));

    assert_eq!(p.flows.len(), 4);
    assert_eq!(p.flow_by_id["F2"], FlowIdx(1));
    let f1 = &p.flows[0];
    assert_eq!((f1.source, f1.target), (idx(&p, "S"), idx(&p, "M")));
    assert_eq!(f1.line, 14);
    assert_eq!(p.elements[idx(&p, "M").0 as usize].incoming, [FlowIdx(0)]);
    assert_eq!(p.elements[idx(&p, "M").0 as usize].outgoing, [FlowIdx(1)]);
}

/// ADR-0022: outgoing flows follow `sequenceFlow` document order.
#[test]
fn outgoing_follows_sequence_flow_document_order() {
    let body = format!(
        r#"<bpmn:startEvent id="S"><bpmn:outgoing>B</bpmn:outgoing><bpmn:outgoing>A</bpmn:outgoing></bpmn:startEvent>
<bpmn:endEvent id="E1"/><bpmn:endEvent id="E2"/>
{}{}"#,
        flow("A", "S", "E1"),
        flow("B", "S", "E2")
    );
    let p = proc(&body);
    let s = &p.elements[idx(&p, "S").0 as usize];
    assert_eq!(s.outgoing, [p.flow_by_id["A"], p.flow_by_id["B"]]);
}

/// Rule 4: references resolve within the same process.
#[test]
fn unresolved_or_cross_process_flow_reference_is_error() {
    let res = parse(process(&format!(
        r#"<bpmn:startEvent id="S"/>{}"#,
        flow("F", "S", "Nope")
    )));
    let d = assert_diag(&res, Code::UnresolvedReference, Some("F"));
    assert_eq!(d.severity, Severity::Error);

    let xml = definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>{}</bpmn:process>
<bpmn:process id="Q" isExecutable="true"><bpmn:endEvent id="E"/></bpmn:process>"#,
        flow("F", "S", "E")
    ));
    assert_diag(&parse(xml), Code::UnresolvedReference, Some("F"));

    let res = parse(process(
        r#"<bpmn:startEvent id="S"/><bpmn:sequenceFlow id="F" targetRef="S"/>"#,
    ));
    assert_diag(&res, Code::MissingAttribute, Some("F"));
}

/// ADR-0024 class "Ignored": no diagnostics.
#[test]
fn diagram_lanes_annotations_collaboration_are_ignored() {
    let xml = definitions(
        r#"<bpmn:collaboration id="C"><bpmn:participant id="Part" processRef="P"/><bpmn:messageFlow id="MF" sourceRef="Part" targetRef="Part"/></bpmn:collaboration>
<bpmn:message id="Msg" name="m"/><bpmn:error id="Err" errorCode="e"/>
<bpmn:process id="P" isExecutable="true">
<bpmn:documentation>doc</bpmn:documentation>
<bpmn:laneSet id="LS"><bpmn:lane id="L"><bpmn:flowNodeRef>S</bpmn:flowNodeRef></bpmn:lane></bpmn:laneSet>
<bpmn:startEvent id="S"><bpmn:documentation>d</bpmn:documentation></bpmn:startEvent>
<bpmn:textAnnotation id="TA"><bpmn:text>t</bpmn:text></bpmn:textAnnotation>
<bpmn:association id="As" sourceRef="S" targetRef="TA"/>
<bpmn:group id="G"/><bpmn:dataObject id="DO"/><bpmn:dataStoreReference id="DS"/>
</bpmn:process>
<bpmndi:BPMNDiagram xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" id="D"><bpmndi:BPMNPlane id="Pl" bpmnElement="P"/></bpmndi:BPMNDiagram>"#,
    );
    let p = ok(xml);
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    assert_eq!(p.processes[0].elements.len(), 1);
}

/// ADR-0024 class "Rejected": error with the element and a hint.
#[test]
fn unsupported_elements_rejected_with_hint() {
    let m1b = "planned: M1b";
    let cases: &[(&str, Code, Option<&str>)] = &[
        (
            r#"<bpmn:scriptTask id="X"/>"#,
            Code::UnsupportedElement,
            None,
        ),
        (
            r#"<bpmn:complexGateway id="X"/>"#,
            Code::UnsupportedElement,
            None,
        ),
        (
            r#"<bpmn:transaction id="X"/>"#,
            Code::UnsupportedElement,
            None,
        ),
        (
            r#"<bpmn:adHocSubProcess id="X"/>"#,
            Code::UnsupportedElement,
            None,
        ),
        (
            r#"<bpmn:task id="X"><bpmn:standardLoopCharacteristics/></bpmn:task>"#,
            Code::UnsupportedElement,
            None,
        ),
        (
            r#"<bpmn:task id="X"><bpmn:ioSpecification/></bpmn:task>"#,
            Code::UnsupportedElement,
            None,
        ),
        (
            r#"<bpmn:intermediateCatchEvent id="X"/>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:boundaryEvent id="X" attachedToRef="T"/>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:receiveTask id="X"/>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:sendTask id="X"/>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:subProcess id="X"/>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:callActivity id="X"/>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:task id="X"><bpmn:multiInstanceLoopCharacteristics/></bpmn:task>"#,
            Code::UnsupportedElement,
            Some(m1b),
        ),
        (
            r#"<bpmn:startEvent id="X"><bpmn:messageEventDefinition/></bpmn:startEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m1b),
        ),
        (
            r#"<bpmn:startEvent id="X"><bpmn:timerEventDefinition/></bpmn:startEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m1b),
        ),
        (
            r#"<bpmn:startEvent id="X"><bpmn:signalEventDefinition/></bpmn:startEvent>"#,
            Code::UnsupportedEventDefinition,
            None,
        ),
        (
            r#"<bpmn:endEvent id="X"><bpmn:errorEventDefinition/></bpmn:endEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m1b),
        ),
        (
            r#"<bpmn:endEvent id="X"><bpmn:messageEventDefinition/></bpmn:endEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m1b),
        ),
        (
            r#"<bpmn:intermediateThrowEvent id="X"><bpmn:messageEventDefinition/></bpmn:intermediateThrowEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m1b),
        ),
        (
            r#"<bpmn:intermediateThrowEvent id="X"><bpmn:signalEventDefinition/></bpmn:intermediateThrowEvent>"#,
            Code::UnsupportedEventDefinition,
            None,
        ),
    ];
    for (xml, code, hint) in cases {
        let res = parse(process(&format!(r#"<bpmn:task id="T"/>{xml}"#)));
        let d = assert_diag(&res, *code, Some("X"));
        assert_eq!(d.severity, Severity::Error, "{xml}");
        assert_eq!(d.message.contains(m1b), hint.is_some(), "{xml}: {d}");
        assert!(d.line.is_some(), "{xml}");
    }
    // A terminate end event is supported.
    let p = proc(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#,
    );
    assert!(matches!(
        p.elements[1].behavior,
        Behavior::EndEvent(agata_model::model::EndResult::Terminate)
    ));
}

/// ADR-0024: inclusive and event-based gateways are parsed, then rejected.
#[test]
fn inclusive_and_event_based_gateways_parsed_but_rejected() {
    for tag in ["inclusiveGateway", "eventBasedGateway"] {
        let res = parse(process(&format!(
            r#"<bpmn:startEvent id="G0"/><bpmn:{tag} id="G"/>{}"#,
            flow("F", "G0", "G")
        )));
        let e = res.unwrap_err();
        // Exactly one error: the gateway. The flow to it still resolves.
        assert_eq!(e.diagnostics.len(), 1, "{:#?}", e.diagnostics);
        let d = &e.diagnostics[0];
        assert_eq!(
            (d.code, d.element_id.as_deref()),
            (Code::UnsupportedElement, Some("G"))
        );
        assert!(d.message.contains("ENG-4"), "{d}");
    }
}

/// ADR-0024: data associations are dropped with a warning.
#[test]
fn data_associations_warn() {
    let p = ok(process(
        r#"<bpmn:startEvent id="S"/><bpmn:task id="T"><bpmn:dataInputAssociation id="DI"/><bpmn:dataOutputAssociation id="DO"/></bpmn:task><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#,
    ));
    let got: Vec<_> = p
        .warnings
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            (Code::DataAssociationIgnored, Some("T")),
            (Code::DataAssociationIgnored, Some("T"))
        ]
    );
}

/// ADR-0023: a condition is stored with dialect, owner and offset.
#[test]
fn condition_stored_with_dialect_owner_and_offset() {
    let xml = process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>
{}"#,
        cond_flow("F", "S", "E", "${x &gt; 1}")
    ));
    let p = ok(&xml).processes.remove(0);
    let f = &p.flows[0];
    assert_eq!(f.condition, Some(ExprId(0)));
    let e = &p.expressions[0];
    assert_eq!((e.dialect, e.source.as_str()), (Dialect::Juel, "${x > 1}"));
    assert_eq!(e.owner, Owner::Flow(FlowIdx(0)));
    assert_eq!(e.offset as usize, xml.find("${x &gt;").unwrap());
    assert_eq!(e.line, 5);

    let p = proc(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{}"#,
        cond_flow("F", "S", "E", "x &gt; 1")
    ));
    assert_eq!(p.expressions[0].dialect, Dialect::Feel);
}

/// ADR-0023: CDATA and escaped text yield the decoded source.
#[test]
fn condition_in_cdata_and_escaped_text() {
    let p = proc(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{}{}"#,
        cond_flow("F1", "S", "E", "<![CDATA[a < b]]>"),
        cond_flow("F2", "S", "E", "a &lt; b &amp;&amp; c")
    ));
    assert_eq!(p.expressions[0].source, "a < b");
    assert_eq!(p.expressions[1].source, "a < b && c");
}

/// ADR-0023 condition rules 1 and 2.
#[test]
fn condition_xsi_type_resource_and_empty_are_invalid() {
    let wrap = |inner: &str| {
        format!(
            r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E">{inner}</bpmn:sequenceFlow>"#
        )
    };
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    for inner in [
        format!(
            r#"<bpmn:conditionExpression {xsi} xsi:type="bpmn:tExpression">a</bpmn:conditionExpression>"#
        ),
        r#"<bpmn:conditionExpression camunda:resource="a.js">a</bpmn:conditionExpression>"#
            .to_owned(),
        r#"<bpmn:conditionExpression/>"#.to_owned(),
        r#"<bpmn:conditionExpression>  </bpmn:conditionExpression>"#.to_owned(),
    ] {
        let res = parse(process(&wrap(&inner)));
        assert_diag(&res, Code::InvalidAttribute, Some("F"));
        assert!(res.is_err(), "{inner}");
    }
    let res = parse(process(&wrap(
        r#"<bpmn:conditionExpression language="javascript">a</bpmn:conditionExpression>"#,
    )));
    assert_diag(&res, Code::UnsupportedExpressionLanguage, Some("F"));
    let p = proc(&wrap(
        r#"<bpmn:conditionExpression language="feel">a</bpmn:conditionExpression>"#,
    ));
    assert_eq!(p.expressions[0].dialect, Dialect::Feel);
}

/// NFR-15: expressions per document are capped.
#[test]
fn expression_limit_is_enforced() {
    let body = format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{}{}"#,
        cond_flow("F1", "S", "E", "a"),
        cond_flow("F2", "S", "E", "b")
    );
    let opts = |n| ParseOptions {
        limits: Limits {
            max_expressions: n,
            ..Limits::default()
        },
        ..ParseOptions::default()
    };
    let xml = process(&body);
    assert!(parse_bpmn(xml.as_bytes(), &opts(2)).is_ok());
    let res = parse_bpmn(xml.as_bytes(), &opts(1));
    assert_diag(&res, Code::LimitExpressions, None);
}

/// Rule 9: `default` on an activity and an exclusive gateway.
#[test]
fn default_flow_on_activity_and_exclusive_gateway() {
    let p = proc(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:task id="T" default="F1"/><bpmn:exclusiveGateway id="X" default="F3"/>
<bpmn:endEvent id="E"/>{}{}{}{}"#,
        flow("F0", "S", "T"),
        flow("F1", "T", "X"),
        cond_flow("F2", "X", "E", "a"),
        flow("F3", "X", "E"),
    ));
    let t = &p.elements[idx(&p, "T").0 as usize];
    assert_eq!(t.default_flow, Some(p.flow_by_id["F1"]));
    let x = &p.elements[idx(&p, "X").0 as usize];
    assert_eq!(x.default_flow, Some(p.flow_by_id["F3"]));
}

/// Rule 9: errors for a wrong `default`.
#[test]
fn default_must_be_outgoing_of_same_element() {
    let base = |attr: &str| {
        format!(
            r#"<bpmn:startEvent id="S"/><bpmn:task id="T" {attr}/><bpmn:endEvent id="E"/>{}{}"#,
            flow("F0", "S", "T"),
            flow("F1", "T", "E"),
        )
    };
    // F0 exists but leaves S, not T.
    let res = parse(process(&base(r#"default="F0""#)));
    assert_diag(&res, Code::InvalidDefaultFlow, Some("T"));
    let res = parse(process(&base(r#"default="Nope""#)));
    assert_diag(&res, Code::UnresolvedReference, Some("T"));
    assert!(parse(process(&base(r#"default="F1""#))).is_ok());
}

#[test]
fn default_attribute_elsewhere_is_invalid() {
    for node in [
        r#"<bpmn:startEvent id="X" default="F"/>"#,
        r#"<bpmn:endEvent id="X" default="F"/>"#,
        r#"<bpmn:parallelGateway id="X" default="F"/>"#,
    ] {
        let res = parse(process(&format!(
            r#"{node}<bpmn:endEvent id="E"/>{}"#,
            flow("F", "X", "E")
        )));
        assert_diag(&res, Code::InvalidAttribute, Some("X"));
    }
}

/// Rule 7: every case of the exclusive gateway rules.
#[test]
fn exclusive_gateway_rules() {
    // (outgoing flows as (has condition), default index, expected)
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Want {
        Pass,
        Warn,
        Fail(Code),
    }
    let gw = Code::ExclusiveGatewayFlows;
    let cases: &[(&[bool], Option<usize>, Want)] = &[
        (&[], None, Want::Fail(Code::GatewayWithoutOutgoing)),
        (&[true], None, Want::Fail(gw)),
        (&[false], None, Want::Pass),
        (&[false], Some(0), Want::Pass),
        (&[true], Some(0), Want::Fail(gw)),
        (&[true, true], None, Want::Pass),
        (&[true, false], Some(1), Want::Pass),
        (&[true, true], Some(1), Want::Fail(gw)),
        (&[true, false, false], Some(2), Want::Fail(gw)),
        (&[false, false], None, Want::Fail(gw)),
        (&[true, false], None, Want::Warn),
        (&[true, true, false], None, Want::Warn),
        (&[true, true, false, false], None, Want::Fail(gw)),
    ];
    for (conds, default, want) in cases {
        let mut body = String::from(r#"<bpmn:startEvent id="S"/>"#);
        let attr = default
            .map(|d| format!(r#" default="F{d}""#))
            .unwrap_or_default();
        body += &format!(r#"<bpmn:exclusiveGateway id="X"{attr}/><bpmn:endEvent id="E"/>"#);
        body += &flow("F", "S", "X");
        body += &flow("FE", "S", "E");
        for (i, c) in conds.iter().enumerate() {
            body += &if *c {
                cond_flow(&format!("F{i}"), "X", "E", "a")
            } else {
                flow(&format!("F{i}"), "X", "E")
            };
        }
        let res = parse(process(&body));
        let diags: Vec<_> = match &res {
            Ok(p) => p.warnings.iter().collect(),
            Err(e) => e.diagnostics.iter().collect(),
        };
        let got = match diags.as_slice() {
            [] => Want::Pass,
            [d] if d.severity == Severity::Warning && d.code == gw => Want::Warn,
            [d] if d.severity == Severity::Error => Want::Fail(d.code),
            other => panic!("{conds:?} {default:?}: {other:#?}"),
        };
        assert_eq!(got, *want, "{conds:?} default={default:?}: {diags:#?}");
        assert_eq!(res.is_err(), matches!(want, Want::Fail(_)), "{conds:?}");
        if let Some(d) = diags.first() {
            assert_eq!(d.element_id.as_deref(), Some("X"));
        }
    }
}

/// Rule 9: a condition on an activity's default flow is ignored.
#[test]
fn condition_on_activity_default_flow_warns() {
    let p = ok(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:task id="T" default="F1"/><bpmn:endEvent id="E"/>{}{}"#,
        flow("F0", "S", "T"),
        cond_flow("F1", "T", "E", "a"),
    )));
    assert_eq!(p.warnings.len(), 1, "{:#?}", p.warnings);
    assert_eq!(
        (p.warnings[0].code, p.warnings[0].element_id.as_deref()),
        (Code::ConditionIgnored, Some("F1"))
    );
    assert!(p.processes[0].flows[1].condition.is_none());
}

/// Rule 8: conditions after a parallel gateway are ignored.
#[test]
fn condition_after_parallel_gateway_warns() {
    let p = ok(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:parallelGateway id="G"/><bpmn:endEvent id="E"/>{}{}{}"#,
        flow("F0", "S", "G"),
        cond_flow("F1", "G", "E", "a"),
        flow("F2", "G", "E"),
    )));
    let got: Vec<_> = p
        .warnings
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    assert_eq!(got, [(Code::ConditionIgnored, Some("F1"))]);

    let res = parse(process(r#"<bpmn:parallelGateway id="G"/>"#));
    assert_diag(&res, Code::GatewayWithoutOutgoing, Some("G"));
}

/// Rule 10: conditions on flows that leave events are kept.
#[test]
fn condition_on_event_outgoing_is_kept() {
    let p = ok(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{}"#,
        cond_flow("F", "S", "E", "${ok}"),
    )));
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    assert_eq!(p.processes[0].flows[0].condition, Some(ExprId(0)));
}
