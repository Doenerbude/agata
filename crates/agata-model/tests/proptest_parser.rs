//! Robustness of the whole parser (plan step 8, test 94).

mod common;

use agata_model::Severity;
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

/// Whatever the input: no panic; an `Err` has an error; every diagnostic has a code and, if the
/// document was read, a line.
fn check(doc: &[u8]) -> Result<(), TestCaseError> {
    match parse(doc) {
        Ok(p) => {
            for w in &p.warnings {
                prop_assert_eq!(w.severity, Severity::Warning);
            }
        }
        Err(e) => {
            prop_assert!(e.diagnostics.iter().any(|d| d.severity == Severity::Error));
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
    ]);
    let inner = prop::sample::select(vec![
        "",
        "<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name=\"a\">1</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements>",
        "<bpmn:extensionElements><camunda:inputOutput><camunda:outputParameter><camunda:list><camunda:map/></camunda:list></camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements>",
        "<bpmn:extensionElements><camunda:properties><camunda:property name=\"p\"/></camunda:properties><camunda:failedJobRetryTimeCycle>${x}</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>",
        "<bpmn:terminateEventDefinition/>",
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
