//! QA exploratory patterns promoted to regression tests (DEP-3, DEP-5, ENG-12).
mod common;
use agata_model::{Code, ParseOptions, parse_bpmn};
use common::*;

/// DEP-3: a JUEL condition with method calls, `&&` and `<` stays one Juel expression.
#[test]
fn juel_condition_with_method_call_and_escapes_is_juel() {
    let xml = process(
        r#"<bpmn:startEvent id="s"/><bpmn:exclusiveGateway id="g" default="f2"/>
<bpmn:endEvent id="e1"/><bpmn:endEvent id="e2"/>
<bpmn:sequenceFlow id="f0" sourceRef="s" targetRef="g"/>
<bpmn:sequenceFlow id="f1" sourceRef="g" targetRef="e1"><bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">${a.compareTo(b) &lt; 0 &amp;&amp; execution.getVariable("x") != null}</bpmn:conditionExpression></bpmn:sequenceFlow>
<bpmn:sequenceFlow id="f2" sourceRef="g" targetRef="e2"/>"#,
    )
    .replace("<bpmn:definitions ", r#"<bpmn:definitions xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#);
    let p = parse(xml).expect("parses");
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    let proc = &p.processes[0];
    let src = proc
        .expressions
        .iter()
        .find(|e| e.source.contains("compareTo"))
        .unwrap();
    assert_eq!(src.dialect, agata_model::expr::Dialect::Juel);
    assert!(src.source.contains("a.compareTo(b) < 0 && "));
}

/// DEP-3: a two-pool collaboration with a message flow compiles into two processes, no warnings.
#[test]
fn two_pool_collaboration_compiles_two_processes() {
    let xml = definitions(
        r#"<bpmn:collaboration id="c"><bpmn:participant id="p1" processRef="A"/><bpmn:participant id="p2" processRef="B"/><bpmn:messageFlow id="mf" sourceRef="ta" targetRef="sb"/></bpmn:collaboration>
<bpmn:process id="A" isExecutable="true"><bpmn:startEvent id="sa"/><bpmn:task id="ta"/><bpmn:endEvent id="ea"/><bpmn:sequenceFlow id="a1" sourceRef="sa" targetRef="ta"/><bpmn:sequenceFlow id="a2" sourceRef="ta" targetRef="ea"/></bpmn:process>
<bpmn:process id="B" isExecutable="true"><bpmn:startEvent id="sb"/><bpmn:endEvent id="eb"/><bpmn:sequenceFlow id="b1" sourceRef="sb" targetRef="eb"/></bpmn:process>"#,
    );
    let p = parse(xml).expect("parses");
    assert_eq!(p.processes.len(), 2);
    assert!(p.warnings.is_empty());
}

/// DEP-3: a Zeebe (C8) service task is rejected with a positioned error, not silently accepted.
#[test]
fn zeebe_task_definition_is_rejected_with_position() {
    let xml = process(
        r#"<bpmn:startEvent id="s"/><bpmn:serviceTask id="t"/><bpmn:endEvent id="e"/>
<bpmn:sequenceFlow id="f1" sourceRef="s" targetRef="t"/><bpmn:sequenceFlow id="f2" sourceRef="t" targetRef="e"/>"#,
    );
    let res = parse_bpmn(xml.as_bytes(), &ParseOptions::default());
    let d = assert_diag(&res, Code::ServiceTaskWithoutImplementation, Some("t"));
    assert!(d.line.is_some() && d.column.is_some());
}
