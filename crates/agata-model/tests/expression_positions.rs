//! Where an expression starts in the document (ADR-0023).

use agata_model::{ParseOptions, parse_bpmn};

/// DEP-3: errors inside an expression are located from its line and column.
#[test]
fn expressions_carry_the_line_and_column_of_their_source() {
    let xml = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
<bpmn:task id="G"/>
<bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="G"/>
<bpmn:sequenceFlow id="C" sourceRef="G" targetRef="E">
<bpmn:conditionExpression>=a &gt; 1</bpmn:conditionExpression>
</bpmn:sequenceFlow>
</bpmn:process>
</bpmn:definitions>"#;
    let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).unwrap();
    let e = &parsed.processes[0].expressions[0];
    // `<bpmn:conditionExpression>` is 26 characters, then `=`.
    assert_eq!((e.line, e.column), (8, 28));
}
