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

/// A process whose flow `C` has `condition` written from line 8, column 27.
/// The task `T` has `performer` and `input` on lines 10 and 11.
fn model(condition: &str, performer: &str, input: &str) -> String {
    format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
<bpmn:task id="G"/>
<bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="G"/>
<bpmn:sequenceFlow id="C" sourceRef="G" targetRef="T">
<bpmn:conditionExpression>{condition}</bpmn:conditionExpression>
</bpmn:sequenceFlow>
<bpmn:userTask id="T"><bpmn:humanPerformer><bpmn:resourceAssignmentExpression><bpmn:formalExpression>{performer}</bpmn:formalExpression></bpmn:resourceAssignmentExpression></bpmn:humanPerformer>
<bpmn:extensionElements><agata:inputOutput><agata:inputParameter name="x">{input}</agata:inputParameter></agata:inputOutput></bpmn:extensionElements></bpmn:userTask>
<bpmn:sequenceFlow id="H" sourceRef="T" targetRef="E"/>
</bpmn:process>
</bpmn:definitions>"#
    )
}

/// (line, column) of the expression whose source, trimmed, is `source`.
fn position_of(xml: &str, source: &str) -> (u32, u32) {
    let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).unwrap();
    let e = parsed.processes[0]
        .expressions
        .iter()
        .find(|e| e.source.trim() == source)
        .unwrap();
    (e.line, e.column)
}

/// Line and column of the first `needle` in `xml`.
fn found_at(xml: &str, needle: &str) -> (u32, u32) {
    let before = &xml[..xml.find(needle).unwrap()];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
    (line as u32, column as u32)
}

/// The position is that of the text, however it is wrapped.
#[test]
fn position_skips_cdata_markers_whitespace_and_comments() {
    for wrapped in [
        "=a + 1",
        "a + 1",
        "<![CDATA[=a + 1]]>",
        "<![CDATA[a + 1]]>",
        "\n   <![CDATA[=a + 1]]>",
        "  <![CDATA[a + 1]]>\n",
        "<![CDATA[\n  =a + 1]]>",
        "<![CDATA[  a + 1  ]]>",
        "<!-- note -->\n <![CDATA[=a + 1]]>",
        "\n <!-- note -->  =a + 1",
        "<![CDATA[]]><![CDATA[=a + 1]]>",
    ] {
        for xml in [
            model(wrapped, "u", "v"),
            model(wrapped, "u", "v").replace('\n', "\r\n"),
        ] {
            assert_eq!(
                position_of(&xml, "a + 1"),
                found_at(&xml, "a + 1"),
                "{wrapped:?}"
            );
        }
    }
}

#[test]
fn position_is_right_for_performers_and_mappings_too() {
    for wrapped in ["=b + 1", "<![CDATA[=b + 1]]>", "\n  <![CDATA[=b + 1]]>\n"] {
        for xml in [model("a", wrapped, "v"), model("a", "u", wrapped)] {
            for xml in [xml.replace('\n', "\r\n"), xml] {
                assert_eq!(
                    position_of(&xml, "b + 1"),
                    found_at(&xml, "b + 1"),
                    "{wrapped:?}"
                );
            }
        }
    }
}

/// Inside CDATA, what looks like a comment or an instruction is text.
#[test]
fn position_of_cdata_text_that_looks_like_markup() {
    for content in ["<?a", "<?a ?> b", "<!--a", "<!--a--> b"] {
        for wrapped in [
            format!("<![CDATA[{content}]]>"),
            format!("\n  <![CDATA[\n  {content}]]>"),
            format!("<!-- note --><![CDATA[={content}]]>"),
        ] {
            for xml in [
                model(&wrapped, "u", "v"),
                model(&wrapped, "u", "v").replace('\n', "\r\n"),
            ] {
                assert_eq!(
                    position_of(&xml, content),
                    found_at(&xml, content),
                    "{wrapped:?}"
                );
                let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).unwrap();
                let offset = parsed.processes[0]
                    .expressions
                    .iter()
                    .find(|e| e.source.trim() == content)
                    .map(|e| e.offset as usize + e.source.len() - e.source.trim_start().len());
                assert_eq!(offset, xml.find(content), "{wrapped:?}");
            }
        }
    }
}
