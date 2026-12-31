//! Receiving messages: receive tasks, message catch events and message boundary events
//! (ENG-5, ENG-6, ENG-7, ADR-0078).

mod common;

use agata_model::expr::Dialect;
use agata_model::model::{
    Behavior, BoundaryTrigger, CatchEvent, CompiledProcess, MAX_MESSAGE_NAME,
};
use agata_model::{Code, Diagnostic, ParseError, ParsedBpmn, Severity};
use common::*;

const PAID: &str = r#"<bpmn:message id="M1" name="paid"/>"#;
const DEFINITION: &str = r#"<bpmn:messageEventDefinition messageRef="M1"/>"#;

/// A document with `messages` and a process with `elements`.
fn document(messages: &str, elements: &str) -> String {
    definitions(&format!(
        r#"{messages}<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
{elements}</bpmn:process>"#
    ))
}

/// The element `X`, which waits for the message `M1`, at each of the three places.
fn places() -> [(&'static str, String); 3] {
    let flow = r#"<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="X"/>"#;
    let to_task = r#"<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#;
    [
        (
            "receiveTask",
            format!(r#"<bpmn:receiveTask id="X" messageRef="M1"/>{flow}"#),
        ),
        (
            "intermediateCatchEvent",
            format!(
                r#"<bpmn:intermediateCatchEvent id="X">{DEFINITION}</bpmn:intermediateCatchEvent>{flow}"#
            ),
        ),
        (
            "boundaryEvent",
            format!(
                r#"<bpmn:userTask id="T"/><bpmn:boundaryEvent id="X" attachedToRef="T">{DEFINITION}</bpmn:boundaryEvent>{to_task}"#
            ),
        ),
    ]
}

fn accepted(xml: &str) -> (CompiledProcess, Vec<Diagnostic>) {
    let mut parsed = parse(xml).unwrap_or_else(|e| panic!("{xml}\n{:#?}", e.diagnostics));
    (parsed.processes.remove(0), parsed.warnings)
}

fn errors(result: Result<ParsedBpmn, ParseError>) -> Vec<(Code, Option<String>, String)> {
    let error = result.expect_err("it must be refused");
    let errors = error.diagnostics.into_iter();
    errors
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code, d.element_id, d.message))
        .collect()
}

#[test]
fn each_element_knows_the_name_of_its_message() {
    for (place, elements) in places() {
        for (attribute, dialect, source) in [
            ("paid", Dialect::Literal, "paid"),
            // Names count without the spaces around them, also in a request.
            ("  paid ", Dialect::Literal, "paid"),
            ("paid-${order}", Dialect::Juel, "paid-${order}"),
        ] {
            // A message can stand behind the process.
            let message = format!(r#"<bpmn:message id="M1" name="{attribute}"/>"#);
            let behind = document("", &elements).replace(
                "</bpmn:definitions>",
                &(message.clone() + "</bpmn:definitions>"),
            );
            for xml in [document(&message, &elements), behind] {
                let (process, warnings) = accepted(&xml);
                assert!(warnings.is_empty(), "{warnings:#?}");
                let behavior = &process.element(process.by_id["X"]).behavior;
                assert!(match behavior {
                    Behavior::ReceiveTask(_) => place == "receiveTask",
                    Behavior::IntermediateCatchEvent(CatchEvent::Message(_)) =>
                        place == "intermediateCatchEvent",
                    Behavior::BoundaryEvent(event) =>
                        place == "boundaryEvent"
                            && matches!(event.trigger, BoundaryTrigger::Message(_)),
                    _ => false,
                });
                assert!(behavior.time().is_none());
                let name = behavior.message().expect("a message").name;
                let name = process.expression(name);
                assert_eq!((name.dialect, name.source.as_str()), (dialect, source));
            }
        }
    }
}

/// `=` begins an expression in FEEL, which Camunda 7 would take as text.
#[test]
fn a_name_in_feel_gives_a_warning() {
    let (_, elements) = &places()[0];
    let message = r#"<bpmn:message id="M1" name="= &quot;paid-&quot; + order"/>"#;
    let result = parse(document(message, elements));
    assert_diag(&result, Code::AmbiguousFeelPrefix, Some("X"));
    let process = &result.expect("a process").processes[0];
    let behavior = &process.element(process.by_id["X"]).behavior;
    let name = process.expression(behavior.message().expect("a message").name);
    assert_eq!(name.dialect, Dialect::Feel);
}

/// As `BpmnParse.resolveName` of Camunda 7: the prefix of the target namespace.
#[test]
fn a_reference_can_have_the_prefix_of_the_document() {
    let elements = |reference: &str| {
        format!(
            r#"<bpmn:receiveTask id="X" messageRef="{reference}"/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="X"/>"#
        )
    };
    let with = |reference: &str| {
        document(PAID, &elements(reference)).replacen(
            "<bpmn:definitions ",
            r#"<bpmn:definitions xmlns:own="http://bpmn.io/schema/bpmn" xmlns:other="urn:other" "#,
            1,
        )
    };
    accepted(&with("own:M1"));
    for reference in ["other:M1", "missing:M1", "own:M2"] {
        let errors = errors(parse(with(reference)));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, Code::UnresolvedReference);
    }
}

#[test]
fn an_element_without_a_usable_message_is_refused() {
    let long = "m".repeat(MAX_MESSAGE_NAME);
    for (_, elements) in places() {
        accepted(&document(
            &format!(r#"<bpmn:message id="M1" name="{long}"/>"#),
            &elements,
        ));
        for (messages, code) in [
            ("", Code::UnresolvedReference),
            // Something else has this ID.
            (
                r#"<bpmn:signal id="M1" name="paid"/>"#,
                Code::UnresolvedReference,
            ),
            (r#"<bpmn:message id="M1"/>"#, Code::MissingAttribute),
            (
                r#"<bpmn:message id="M1" name=" "/>"#,
                Code::MissingAttribute,
            ),
            (
                r#"<bpmn:message id="M1" name="a&#x202E;b"/>"#,
                Code::InvalidAttribute,
            ),
            (
                &format!(r#"<bpmn:message id="M1" name="{long}m"/>"#),
                Code::ValueTooLong,
            ),
        ] {
            let errors = errors(parse(document(messages, &elements)));
            let [(found, element, _)] = &errors[..] else {
                panic!("{messages}: {errors:?}");
            };
            assert_eq!(
                (*found, element.as_deref()),
                (code, Some("X")),
                "{messages}"
            );
        }
        let without = elements.replace(r#" messageRef="M1""#, "");
        let errors = errors(parse(document(PAID, &without)));
        let [(code, element, message)] = &errors[..] else {
            panic!("{errors:?}");
        };
        assert_eq!(
            (*code, element.as_deref()),
            (Code::MissingAttribute, Some("X"))
        );
        assert!(message.contains("messageRef"), "{message}");
    }
}

/// Nobody uses it, or an event that sends: Camunda 7 does not read it there either.
#[test]
fn a_message_that_nobody_waits_for_is_not_checked() {
    let long = "m".repeat(MAX_MESSAGE_NAME + 1);
    let messages = format!(r#"<bpmn:message id="M1"/><bpmn:message id="M2" name="{long}"/>"#);
    let end = r#"<bpmn:endEvent id="E"><bpmn:messageEventDefinition messageRef="M1"/></bpmn:endEvent><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E"/>"#;
    let (_, warnings) = accepted(&document(&messages, end));
    assert!(warnings.is_empty(), "{warnings:#?}");
}

/// Every message would fit both of them, so none would ever arrive. Camunda 7 refuses it,
/// too (`BpmnParse.addEventSubscriptionDeclaration`).
#[test]
fn one_activity_waits_for_a_name_only_once() {
    let messages = r#"<bpmn:message id="M1" name="paid"/><bpmn:message id="Same" name="paid"/><bpmn:message id="Other" name="late"/>"#;
    let event = |id: &str, message: &str| {
        format!(
            r#"<bpmn:boundaryEvent id="{id}" attachedToRef="T"><bpmn:messageEventDefinition messageRef="{message}"/></bpmn:boundaryEvent>"#
        )
    };
    let flow = r#"<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#;
    let user = r#"<bpmn:userTask id="T"/>"#.to_owned();
    let receive = r#"<bpmn:receiveTask id="T" messageRef="M1"/>"#.to_owned();
    accepted(&document(
        messages,
        &(user.clone() + &event("A", "M1") + &event("B", "Other") + flow),
    ));
    accepted(&document(
        messages,
        &(receive.clone() + &event("B", "Other") + flow),
    ));
    for elements in [
        user + &event("A", "M1") + &event("B", "Same"),
        receive + &event("B", "Same"),
    ] {
        let errors = errors(parse(document(messages, &(elements + flow))));
        let [(code, element, message)] = &errors[..] else {
            panic!("{errors:?}");
        };
        let found = (*code, element.as_deref());
        assert_eq!(found, (Code::DuplicateMessageName, Some("B")), "{message}");
    }
}

#[test]
fn a_receive_task_has_what_other_activities_have() {
    let elements = format!(
        r#"<bpmn:receiveTask id="X" messageRef="M1" camunda:asyncBefore="true" camunda:asyncAfter="true"><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="i">1</camunda:inputParameter><camunda:outputParameter name="o">2</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:receiveTask>
<bpmn:boundaryEvent id="B" attachedToRef="X" cancelActivity="false"><bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:boundaryEvent>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="X"/>"#
    );
    let (process, warnings) = accepted(&document(PAID, &elements));
    assert!(warnings.is_empty(), "{warnings:#?}");
    let element = process.element(process.by_id["X"]);
    assert!(element.behavior.is_activity());
    assert!(element.asynchrony.before && element.asynchrony.after);
    assert_eq!((element.io.inputs.len(), element.io.outputs.len()), (1, 1));
}

/// An attribute with an effect in a task of a worker has none here.
#[test]
fn a_receive_task_is_not_done_by_a_worker() {
    let elements = r#"<bpmn:receiveTask id="X" messageRef="M1" camunda:type="external" camunda:topic="t"/><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="X"/>"#;
    let result = parse(document(PAID, elements));
    assert_diag(&result, Code::UnknownExtension, Some("X"));
    let process = &result.expect("a process").processes[0];
    assert!(
        process
            .element(process.by_id["X"])
            .behavior
            .external_task()
            .is_none()
    );
}

#[test]
fn an_interrupting_message_warns_about_outputs() {
    let elements = format!(
        r#"<bpmn:receiveTask id="T" messageRef="M2"><bpmn:extensionElements><camunda:inputOutput><camunda:outputParameter name="o">2</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:receiveTask>
<bpmn:boundaryEvent id="B" attachedToRef="T">{DEFINITION}</bpmn:boundaryEvent><bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#
    );
    let messages = format!(r#"{PAID}<bpmn:message id="M2" name="done"/>"#);
    assert_diag(
        &parse(document(&messages, &elements)),
        Code::OutputsNotSet,
        Some("T"),
    );
}

/// Until a later feature brings them.
#[test]
fn a_message_start_event_and_a_choice_of_events_are_refused() {
    let start = definitions(&format!(
        r#"{PAID}<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="X">{DEFINITION}</bpmn:startEvent></bpmn:process>"#
    ));
    let (code, _, message) = &errors(parse(start))[0];
    assert_eq!(*code, Code::UnsupportedEventDefinition);
    assert!(message.contains("planned"), "{message}");
    let choice = format!(
        r#"<bpmn:eventBasedGateway id="G"/><bpmn:receiveTask id="X" messageRef="M1"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="G"/><bpmn:sequenceFlow id="F2" sourceRef="G" targetRef="X"/>"#
    );
    let (code, element, _) = &errors(parse(document(PAID, &choice)))[0];
    assert_eq!(
        (*code, element.as_deref()),
        (Code::UnsupportedElement, Some("G"))
    );
}

/// A small document cannot make a large process: each element has its own copy of the name.
#[test]
fn many_elements_with_a_long_expression_are_refused() {
    let long = "a".repeat(8_000);
    let message = format!(r#"<bpmn:message id="M1" name="${{{long}}}"/>"#);
    let tasks = |count: usize| {
        let tasks = (0..count).map(|i| format!(r#"<bpmn:receiveTask id="T{i}" messageRef="M1"/>"#));
        document(&message, &tasks.collect::<String>())
    };
    let (process, _) = accepted(&tasks(10));
    assert_eq!(process.expressions.len(), 10);
    let errors = errors(parse(tasks(1_000)));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, Code::LimitExpressions);
}
