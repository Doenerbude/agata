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
    let m5 = "planned: M5";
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
            r#"<bpmn:intermediateCatchEvent id="X"><bpmn:messageEventDefinition/></bpmn:intermediateCatchEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m5),
        ),
        (
            r#"<bpmn:boundaryEvent id="X" attachedToRef="T"/>"#,
            Code::UnsupportedElement,
            Some(m5),
        ),
        (
            r#"<bpmn:receiveTask id="X"/>"#,
            Code::UnsupportedElement,
            Some(m5),
        ),
        (
            r#"<bpmn:sendTask id="X"/>"#,
            Code::UnsupportedElement,
            Some(m5),
        ),
        (
            r#"<bpmn:subProcess id="X"/>"#,
            Code::UnsupportedElement,
            Some(m5),
        ),
        (
            r#"<bpmn:callActivity id="X"/>"#,
            Code::UnsupportedElement,
            Some(m5),
        ),
        (
            r#"<bpmn:task id="X"><bpmn:multiInstanceLoopCharacteristics/></bpmn:task>"#,
            Code::UnsupportedElement,
            Some(m5),
        ),
        (
            r#"<bpmn:startEvent id="X"><bpmn:messageEventDefinition/></bpmn:startEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m5),
        ),
        (
            r#"<bpmn:startEvent id="X"><bpmn:timerEventDefinition/></bpmn:startEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m5),
        ),
        (
            r#"<bpmn:startEvent id="X"><bpmn:signalEventDefinition/></bpmn:startEvent>"#,
            Code::UnsupportedEventDefinition,
            None,
        ),
        (
            r#"<bpmn:endEvent id="X"><bpmn:errorEventDefinition/></bpmn:endEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m5),
        ),
        (
            r#"<bpmn:endEvent id="X"><bpmn:messageEventDefinition/></bpmn:endEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m5),
        ),
        (
            r#"<bpmn:intermediateThrowEvent id="X"><bpmn:messageEventDefinition/></bpmn:intermediateThrowEvent>"#,
            Code::UnsupportedEventDefinition,
            Some(m5),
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
        assert_eq!(d.message.contains(m5), hint.is_some(), "{xml}: {d}");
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

/// A process with one flow `F` that has `attributes` and `content`.
fn one_flow(attributes: &str, content: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E"{attributes}>{content}</bpmn:sequenceFlow>"#
    ))
}

/// DEP-3: everything in a flow that is not read is an error.
#[test]
fn unexpected_content_of_a_flow_is_an_error() {
    let condition = "<bpmn:conditionExpression>a</bpmn:conditionExpression>";
    let second = r#"<bpmn:conditionExpression id="C2">b</bpmn:conditionExpression>"#;
    for (content, at) in [
        (
            "<conditionExpression>a</conditionExpression>".to_owned(),
            "<conditionE",
        ),
        (
            r#"<x:conditionExpression xmlns:x="urn:x">a</x:conditionExpression>"#.to_owned(),
            "<x:cond",
        ),
        (
            "<camunda:conditionExpression>a</camunda:conditionExpression>".to_owned(),
            "<camunda:cond",
        ),
        (
            "<bpmn:conditionExpresion>a</bpmn:conditionExpresion>".to_owned(),
            "<bpmn:cond",
        ),
        (
            "<bpmn:incoming>S</bpmn:incoming>".to_owned(),
            "<bpmn:incoming",
        ),
        ("<camunda:executionListener/>".to_owned(), "<camunda:exec"),
        ("<other/>".to_owned(), "<other"),
        (r#"<other xmlns=""/>"#.to_owned(), "<other"),
        (
            format!("{condition}{second}"),
            r#"<bpmn:conditionExpression id="C2""#,
        ),
        ("\n  ${a}\n".to_owned(), "${a}"),
        (format!("{condition}<![CDATA[b]]>"), "b]]>"),
    ] {
        assert_only_error_at(&one_flow("", &content), Code::UnsupportedElement, "F", at);
    }
}

/// DEP-3: an expression has no child elements that are not read.
#[test]
fn unexpected_content_of_a_condition_is_an_error() {
    for child in [
        "<b/>",
        "<bpmn:text>and b</bpmn:text>",
        r#"<x:b xmlns:x="urn:x">and b</x:b>"#,
        "<camunda:script>b</camunda:script>",
    ] {
        let xml = one_flow(
            "",
            &format!("<bpmn:conditionExpression>a{child}</bpmn:conditionExpression>"),
        );
        assert_only_error_at(&xml, Code::UnsupportedElement, "F", child);
    }
}

/// DEP-3: what the BPMN schema allows in a flow has no diagnostics.
#[test]
fn schema_content_of_a_flow_is_accepted() {
    let xml = one_flow(
        r#" name="n" isImmediate="true" xmlns:m="urn:m" m:color="red""#,
        r#"
<bpmn:documentation>d</bpmn:documentation>
<bpmn:extensionElements><m:x/><camunda:properties><camunda:property name="a" value="b"/></camunda:properties></bpmn:extensionElements>
<bpmn:auditing/><bpmn:monitoring/><bpmn:categoryValueRef>C</bpmn:categoryValueRef>
<!-- c --><m:note>n</m:note>
<bpmn:conditionExpression id="C" evaluatesToTypeRef="x" m:y="z"><bpmn:documentation>d</bpmn:documentation>a<!-- c --> = 1<bpmn:extensionElements><m:x/></bpmn:extensionElements></bpmn:conditionExpression>"#,
    );
    let p = ok(&xml);
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
    assert_eq!(p.processes[0].expressions[0].source, "a = 1");
}

/// DEP-3: attributes that BPMN does not know on a flow or its condition.
#[test]
fn unexpected_attributes_of_a_flow_are_errors() {
    for attribute in [
        r#"conditionExpression="a""#,
        r#"sourceref="S""#,
        r#"bpmn:name="a""#,
    ] {
        let xml = one_flow(&format!(" {attribute}"), "");
        assert_only_error_at(&xml, Code::InvalidAttribute, "F", attribute);
    }
    for attribute in [
        r#"Language="juel""#,
        r#"bpmn:language="juel""#,
        r#"type="x""#,
    ] {
        let xml = one_flow(
            "",
            &format!("<bpmn:conditionExpression {attribute}>a</bpmn:conditionExpression>"),
        );
        assert_only_error_at(&xml, Code::InvalidAttribute, "F", attribute);
    }
}

/// ADR-0024 point 4: extensions of a flow are reported as on flow nodes.
#[test]
fn extensions_of_a_flow_are_reported() {
    let p = ok(one_flow(
        r#" camunda:async="true""#,
        r#"<bpmn:extensionElements><camunda:executionListener event="take"/><camunda:odd/></bpmn:extensionElements><bpmn:conditionExpression camunda:language="juel">a</bpmn:conditionExpression>"#,
    ));
    let got: Vec<_> = p
        .warnings
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            (Code::UnknownExtension, Some("F")),
            (Code::IgnoredExtension, Some("F")),
            (Code::UnknownExtension, Some("F")),
            (Code::UnknownExtension, Some("F")),
        ]
    );
}

/// DEP-3: the content is checked although a reference of the flow is wrong.
#[test]
fn content_of_an_unresolved_flow_is_checked() {
    let res = parse(process(
        r#"<bpmn:startEvent id="S"/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="Nope"><other/></bpmn:sequenceFlow>"#,
    ));
    assert_diag(&res, Code::UnresolvedReference, Some("F"));
    assert_diag(&res, Code::UnsupportedElement, Some("F"));
}

/// ENG-4: the warning names the flow and what happens to the ones after it.
#[test]
fn warning_for_a_gateway_flow_without_condition_says_what_happens() {
    let p = ok(process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:exclusiveGateway id="X"/><bpmn:endEvent id="E"/>{}{}{}{}"#,
        flow("F0", "S", "X"),
        cond_flow("F1", "X", "E", "a"),
        flow("F2", "X", "E"),
        cond_flow("F3", "X", "E", "b"),
    )));
    let [d] = p.warnings.as_slice() else {
        panic!("{:#?}", p.warnings);
    };
    assert_eq!(d.code, Code::ExclusiveGatewayFlows);
    for part in [
        "'F2'",
        "no flow before it matches",
        "after it are never evaluated",
    ] {
        assert!(d.message.contains(part), "{d}");
    }
}

/// DEP-3: unknown children of a flow node.
#[test]
fn unexpected_content_of_a_flow_node_is_an_error() {
    for child in [
        "<bpmn:terminateEventDefiniton/>",
        "<terminateEventDefinition/>",
        r#"<x:terminateEventDefinition xmlns:x="urn:x"/>"#,
        "<bpmn:conditionExpression>a</bpmn:conditionExpression>",
        "<camunda:inputOutput/>",
    ] {
        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/>
<bpmn:endEvent id="E">{child}</bpmn:endEvent>
{}"#,
            flow("F", "S", "E")
        ));
        assert_only_error_at(&xml, Code::UnsupportedElement, "E", child);
    }
}

/// DEP-3: the children that the BPMN schema allows give no error.
#[test]
fn schema_content_of_flow_nodes_is_accepted() {
    let common = r#"<bpmn:documentation>d</bpmn:documentation><bpmn:extensionElements><m:x xmlns:m="urn:m"/></bpmn:extensionElements><bpmn:auditing/><bpmn:monitoring/><bpmn:categoryValueRef>C</bpmn:categoryValueRef><bpmn:incoming>F</bpmn:incoming><bpmn:outgoing>F</bpmn:outgoing><m:note xmlns:m="urn:m"/>"#;
    let event = "<bpmn:property/>";
    let p = ok(process(&format!(
        r#"<bpmn:startEvent id="S">{common}{event}<bpmn:dataOutput/><bpmn:outputSet/></bpmn:startEvent>
<bpmn:userTask id="T">{common}<bpmn:property/><bpmn:rendering/></bpmn:userTask>
<bpmn:exclusiveGateway id="X">{common}</bpmn:exclusiveGateway>
<bpmn:endEvent id="E">{common}{event}<bpmn:dataInput/><bpmn:inputSet/></bpmn:endEvent>{}{}{}"#,
        flow("F1", "S", "T"),
        flow("F2", "T", "X"),
        flow("F3", "X", "E"),
    )));
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
}

/// DEP-3: elements of a process with a wrong namespace.
#[test]
fn unexpected_content_of_a_process_is_an_error() {
    for (child, id) in [
        (r#"<sequenceFlow id="G" sourceRef="S" targetRef="E"/>"#, "G"),
        (r#"<x:task id="G" xmlns:x="urn:x"/>"#, "G"),
        (r#"<camunda:properties id="G"/>"#, "G"),
        (r#"<other id="G"/>"#, "G"),
    ] {
        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>
{}{child}<m:note xmlns:m="urn:m"/>"#,
            flow("F", "S", "E")
        ));
        assert_only_error_at(&xml, Code::UnsupportedElement, id, child);
    }
}

/// DEP-3: flow nodes, flows and conditions stand where BPMN has them.
#[test]
fn elements_in_a_wrong_place_are_errors() {
    let g = r#"<bpmn:sequenceFlow id="G" sourceRef="S" targetRef="E"/>"#;
    let bare = r#"<sequenceFlow id="G" sourceRef="S" targetRef="E"/>"#;
    let task = r#"<bpmn:userTask id="G"/>"#;
    let doc = |in_process: &str, in_flow: &str, after: &str| {
        definitions(&format!(
            r#"<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{in_process}
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E">{in_flow}</bpmn:sequenceFlow>
</bpmn:process>{after}"#
        ))
    };
    for element in [g, bare, task] {
        for xml in [
            doc("", "", element),
            doc(
                &format!("<bpmn:laneSet><bpmn:lane>{element}</bpmn:lane></bpmn:laneSet>"),
                "",
                "",
            ),
            doc(
                &format!("<bpmn:monitoring>{element}</bpmn:monitoring>"),
                "",
                "",
            ),
            doc(
                "",
                "",
                &format!("<bpmn:collaboration>{element}</bpmn:collaboration>"),
            ),
        ] {
            assert_only_error_at(&xml, Code::UnsupportedElement, "G", element);
        }
    }
    for condition in [
        "<bpmn:conditionExpression>a</bpmn:conditionExpression>",
        "<conditionExpression>a</conditionExpression>",
    ] {
        for parent in [
            "monitoring",
            "auditing",
            "documentation",
            "categoryValueRef",
        ] {
            let xml = doc(
                "",
                &format!("<bpmn:{parent}>{condition}</bpmn:{parent}>"),
                "",
            );
            assert_only_error_at(&xml, Code::UnsupportedElement, "F", condition);
        }
        let xml = doc(condition, "", "");
        assert!(parse(xml).is_err());
    }
}

/// ADR-0024: other tools may store what they like in their extensions, and a
/// process that is skipped has no other diagnostics.
#[test]
fn extensions_and_skipped_processes_are_not_searched() {
    let g = r#"<bpmn:sequenceFlow id="G"><bpmn:documentation><bpmn:conditionExpression/></bpmn:documentation></bpmn:sequenceFlow>"#;
    let p = ok(definitions(&format!(
        r#"<bpmn:extensionElements><m:x xmlns:m="urn:m">{g}</m:x></bpmn:extensionElements>
<bpmn:process id="Q" isExecutable="false"><bpmn:laneSet>{}</bpmn:laneSet></bpmn:process>
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"><bpmn:extensionElements><m:x xmlns:m="urn:m">{}</m:x></bpmn:extensionElements></bpmn:startEvent></bpmn:process>
<bpmn:choreography id="C">{}</bpmn:choreography>"#,
        g.replace("\"G\"", "\"G2\""),
        g.replace("\"G\"", "\"G3\""),
        r#"<bpmn:sequenceFlow id="G4"/>"#,
    )));
    assert!(p.warnings.is_empty(), "{:#?}", p.warnings);
}

/// DEP-3: a reference to an event definition is not read.
#[test]
fn event_definition_references_are_rejected() {
    let reference = "<bpmn:eventDefinitionRef>D</bpmn:eventDefinitionRef>";
    for (start, end, id) in [(reference, "", "S"), ("", reference, "E")] {
        let xml = process(&format!(
            r#"<bpmn:startEvent id="S">{start}</bpmn:startEvent><bpmn:endEvent id="E">{end}</bpmn:endEvent>
{}"#,
            flow("F", "S", "E")
        ));
        assert_only_error_at(&xml, Code::UnsupportedElement, id, reference);
    }
}

/// DEP-3: positions of text and of a condition behind another element.
#[test]
fn text_behind_an_element_has_its_own_position() {
    let xml = one_flow("", "\n<bpmn:documentation>d</bpmn:documentation>\n  stray");
    assert_only_error_at(&xml, Code::UnsupportedElement, "F", "stray");

    let xml = one_flow(
        "",
        "<bpmn:conditionExpression>\n<bpmn:documentation>d</bpmn:documentation>\n  amount = 1</bpmn:conditionExpression>",
    );
    let p = ok(&xml).processes.remove(0);
    let e = &p.expressions[0];
    assert_eq!(e.source, "amount = 1");
    assert_eq!(e.offset as usize, xml.find("amount").unwrap());
}

/// DEP-3: the BPMN condition is compiled, whatever stands before it.
#[test]
fn a_condition_in_a_wrong_namespace_does_not_replace_the_real_one() {
    let xml = one_flow(
        "",
        r#"<conditionExpression language="odd"/><bpmn:conditionExpression>a</bpmn:conditionExpression>"#,
    );
    assert_only_error_at(&xml, Code::UnsupportedElement, "F", "<conditionE");
}

/// DEP-3: attributes that BPMN does not know are a warning on flow nodes and
/// processes.
#[test]
fn unknown_attributes_of_nodes_and_processes_warn() {
    let body = |attribute: &str| {
        format!(
            r#"<bpmn:startEvent id="S" isInterrupting="true"/><bpmn:exclusiveGateway id="X" gatewayDirection="Diverging" {attribute}/><bpmn:endEvent id="E"/>{}{}"#,
            flow("F1", "S", "X"),
            flow("F2", "X", "E"),
        )
    };
    for attribute in [r#"defualt="F2""#, r#"bpmn:default="F2""#] {
        let p = ok(process(&body(attribute)));
        let got: Vec<_> = p
            .warnings
            .iter()
            .map(|d| (d.code, d.element_id.as_deref()))
            .collect();
        assert_eq!(got, [(Code::InvalidAttribute, Some("X"))], "{attribute}");
    }
    assert!(
        ok(process(&body(r#"xmlns:x="urn:x" x:default="F2""#)))
            .warnings
            .is_empty()
    );
    let p = ok(process(&body("")).replace(
        "isExecutable=",
        r#"isClosed="true" executable="1" isExecutable="#,
    ));
    assert_eq!(p.warnings.len(), 1, "{:#?}", p.warnings);
    assert_eq!(p.warnings[0].element_id.as_deref(), Some("P"));
}

/// DEP-3: extensions of a flow node in a wrong namespace.
#[test]
fn extension_elements_in_a_foreign_namespace_warn() {
    let p = ok(process(
        r#"<bpmn:startEvent id="S"><x:extensionElements xmlns:x="urn:x"/></bpmn:startEvent>"#,
    ));
    let got: Vec<_> = p.warnings.iter().map(|d| d.code).collect();
    assert_eq!(got, [Code::UnknownExtension]);
}

/// NFR-15: many pieces of blank text in one element are read once each.
#[test]
fn many_blank_pieces_of_text_are_read_quickly() {
    let blank = " ".repeat(70);
    let run = format!("{blank}<!---->").repeat(900) + "<bpmn:documentation/>";
    let blanks = run.repeat(90);
    for condition in [
        format!("{blanks}true"),
        format!("true{blanks}"),
        blanks.clone(),
    ] {
        let xml = one_flow(
            "",
            &format!("<bpmn:conditionExpression>{condition}</bpmn:conditionExpression>"),
        );
        let _ = guarded(None, || parse(xml));
    }
}

/// DEP-3: what stands in an element that was reported is not reported again.
#[test]
fn the_content_of_an_unknown_container_is_not_reported_again() {
    let xml = process(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:endEvent id="E"/>{}
<bpmn:subProces id="C"><bpmn:userTask id="A"/><bpmn:userTask id="B"/>{}</bpmn:subProces>"#,
        flow("F", "S", "E"),
        flow("G", "A", "B"),
    ));
    assert_only_error_at(&xml, Code::UnsupportedElement, "C", "<bpmn:subProces ");
}
