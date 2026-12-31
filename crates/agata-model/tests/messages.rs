//! Sending messages: send tasks, message throw events and message end events
//! (ENG-3, ENG-5, ENG-6). Camunda 7.24.0 runs them like service tasks
//! (`BpmnParse.parseSendTask`, `parseIntermediateThrowEvent`, `parseEndEvents`).

mod common;

use agata_model::model::{
    Behavior, CompiledProcess, Element, EndResult, ExternalTaskDef, TopicOrigin,
};
use agata_model::{
    Code, JavaDelegatePolicy, Limits, ParseError, ParseOptions, ParsedBpmn, Severity, parse_bpmn,
};
use common::*;

/// The implementations of a service task, with the topic each one gives.
const IMPLEMENTATIONS: &[(&str, &str, TopicOrigin)] = &[
    (
        r#"camunda:type="external" camunda:topic="mail""#,
        "mail",
        TopicOrigin::External,
    ),
    (
        r#"camunda:class="com.acme.Mail""#,
        "com.acme.Mail",
        TopicOrigin::JavaClass,
    ),
    (
        r#"camunda:delegateExpression="${mailer}""#,
        "mailer",
        TopicOrigin::DelegateExpression,
    ),
    (
        r#"camunda:expression="${mailer.send(order)}""#,
        "${mailer.send(order)}",
        TopicOrigin::Expression,
    ),
];

/// A process with the element `M` between a start and, unless it is one, an end.
fn model(element: &str) -> String {
    let after = if element.starts_with("<bpmn:endEvent") {
        ""
    } else {
        r#"<bpmn:endEvent id="E"/><bpmn:sequenceFlow id="F2" sourceRef="M" targetRef="E"/>"#
    };
    process(&format!(
        r#"<bpmn:startEvent id="S"/>{element}<bpmn:sequenceFlow id="F1" sourceRef="S" targetRef="M"/>{after}"#
    ))
}

fn send_task(attributes: &str, inner: &str) -> String {
    model(&format!(
        r#"<bpmn:sendTask id="M" {attributes}>{inner}</bpmn:sendTask>"#
    ))
}

/// An event with a message definition: `event` is `endEvent` or
/// `intermediateThrowEvent`.
fn event(event: &str, on_event: &str, on_definition: &str, inner: &str) -> String {
    model(&format!(
        r#"<bpmn:{event} id="M">{on_event}<bpmn:messageEventDefinition id="D" {on_definition}>{inner}</bpmn:messageEventDefinition></bpmn:{event}>"#
    ))
}

const EVENTS: &[&str] = &["endEvent", "intermediateThrowEvent"];

fn accepted(xml: &str) -> (CompiledProcess, Vec<(Code, String)>) {
    let mut parsed = parse(xml).unwrap_or_else(|e| panic!("{xml}\n{:#?}", e.diagnostics));
    let warnings = parsed
        .warnings
        .iter()
        .map(|d| (d.code, d.message.clone()))
        .collect();
    (parsed.processes.remove(0), warnings)
}

fn element(process: &CompiledProcess) -> &Element {
    process.element(process.by_id["M"])
}

/// The external task of the element `M`, whose kind must be that of its XML.
fn task<'a>(process: &'a CompiledProcess, xml: &str) -> &'a ExternalTaskDef {
    match &element(process).behavior {
        Behavior::SendTask(task) if xml.contains("<bpmn:sendTask") => task,
        Behavior::EndEvent(EndResult::Message(task)) if xml.contains("<bpmn:endEvent id=\"M\"") => {
            task
        }
        Behavior::MessageThrowEvent(task) if xml.contains("<bpmn:intermediateThrowEvent") => task,
        other => panic!("{xml}: {other:?}"),
    }
}

fn source(process: &CompiledProcess, id: agata_model::expr::ExprId) -> &str {
    &process.expression(id).source
}

fn errors(result: Result<ParsedBpmn, ParseError>) -> Vec<(Code, Option<String>, String)> {
    let error = result.expect_err("it must be refused");
    let errors = error.diagnostics.into_iter();
    errors
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code, d.element_id, d.message))
        .collect()
}

/// Every form of the three elements, with `attributes` where Camunda 7 reads the
/// implementation.
fn all_three(attributes: &str) -> Vec<String> {
    let mut models = vec![send_task(attributes, "")];
    models.extend(EVENTS.iter().map(|e| event(e, "", attributes, "")));
    models
}

#[test]
fn with_an_implementation_they_are_external_tasks() {
    for (attributes, topic, origin) in IMPLEMENTATIONS {
        for xml in all_three(attributes) {
            let (process, warnings) = accepted(&xml);
            let task = task(&process, &xml);
            assert_eq!(source(&process, task.topic), *topic, "{xml}");
            assert_eq!(task.origin, *origin, "{xml}");
            let expected: &[Code] = match origin {
                TopicOrigin::External => &[],
                _ => &[Code::JavaDelegateAsExternalTask],
            };
            let codes: Vec<Code> = warnings.iter().map(|w| w.0).collect();
            assert_eq!(codes, expected, "{xml}: {warnings:?}");
        }
    }
}

/// Camunda 7 reads the implementation of an event at its definition, and all
/// else at the event (`parseServiceTaskLike`, `parseExternalServiceTask`).
#[test]
fn they_have_every_setting_of_a_service_task() {
    let external = r#"camunda:type="external" camunda:topic="mail" camunda:taskPriority="7""#;
    let settings = r#"camunda:asyncBefore="true" camunda:asyncAfter="true" camunda:exclusive="false" camunda:jobPriority="3""#;
    let extensions = |outputs: &str| {
        format!(
            r#"<bpmn:extensionElements>
  <camunda:failedJobRetryTimeCycle>R3/PT1M</camunda:failedJobRetryTimeCycle>
  <camunda:properties><camunda:property name="channel" value="sms"/></camunda:properties>
  <camunda:inputOutput><camunda:inputParameter name="to">${{customer}}</camunda:inputParameter>{outputs}</camunda:inputOutput>
</bpmn:extensionElements>"#
        )
    };
    let output = r#"<camunda:outputParameter name="sent">yes</camunda:outputParameter>"#;
    let models = [
        send_task(&format!("{external} {settings}"), &extensions(output)),
        model(&format!(
            r#"<bpmn:intermediateThrowEvent id="M" {settings}>{}<bpmn:messageEventDefinition {external}/></bpmn:intermediateThrowEvent>"#,
            extensions(output)
        )),
        // An end event has no outputs.
        model(&format!(
            r#"<bpmn:endEvent id="M" {settings}>{}<bpmn:messageEventDefinition {external}/></bpmn:endEvent>"#,
            extensions("")
        )),
    ];
    for xml in models {
        let (process, warnings) = accepted(&xml);
        assert_eq!(warnings, [], "{xml}");
        let task = task(&process, &xml);
        let priority = task.priority.expect("a priority");
        assert_eq!(source(&process, priority), "7", "{xml}");
        let element = element(&process);
        assert!(
            element.asynchrony.before && element.asynchrony.after,
            "{xml}"
        );
        assert!(!element.asynchrony.exclusive, "{xml}");
        assert!(element.job_priority.is_some(), "{xml}");
        let cycle = element.retry_time_cycle.expect("a retry cycle");
        assert_eq!(source(&process, cycle), "R3/PT1M", "{xml}");
        assert_eq!(element.properties, [("channel".into(), "sms".into())]);
        assert_eq!(element.io.inputs.len(), 1, "{xml}");
        let outputs = usize::from(!xml.contains("<bpmn:endEvent id=\"M\""));
        assert_eq!(element.io.outputs.len(), outputs, "{xml}");
    }
}

#[test]
fn a_throw_or_end_without_an_implementation_passes_through() {
    // Camunda 7 does not read `messageRef` at them, so it may name nothing.
    for definition in ["", r#"messageRef="Unknown""#] {
        let (process, warnings) = accepted(&event("endEvent", "", definition, ""));
        assert_eq!(warnings, []);
        assert_eq!(
            element(&process).behavior,
            Behavior::EndEvent(EndResult::None)
        );
        let (process, warnings) = accepted(&event("intermediateThrowEvent", "", definition, ""));
        assert_eq!(warnings, []);
        assert_eq!(element(&process).behavior, Behavior::IntermediateThrowEvent);
    }
    // A message of the model, as a modeler writes it.
    let xml = definitions(
        r#"<bpmn:message id="Msg" name="shipped"/>
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
<bpmn:endEvent id="M"><bpmn:messageEventDefinition messageRef="Msg"/></bpmn:endEvent>
<bpmn:sequenceFlow id="F1" sourceRef="S" targetRef="M"/></bpmn:process>"#,
    );
    assert_eq!(accepted(&xml).1, []);
}

/// What Camunda 7 does not read where it is written is not silently lost.
#[test]
fn what_is_written_at_the_wrong_place_is_a_warning() {
    for name in EVENTS {
        // Camunda 7 passes through all of them.
        for (on_event, on_definition, expected) in [
            (
                r#"camunda:type="external" camunda:topic="mail""#,
                "",
                &[
                    "attribute 'type' is read only at the messageEventDefinition",
                    "attribute 'topic' is read only at the messageEventDefinition",
                ][..],
            ),
            (
                r#"camunda:class="a.B" camunda:unheard="1""#,
                "",
                &[
                    "attribute 'unheard' is unknown and is ignored",
                    "attribute 'class' is read only at the messageEventDefinition",
                ],
            ),
            (
                "",
                r#"camunda:topic="mail" camunda:taskPriority="7" camunda:unheard="1""#,
                &[
                    "attribute 'unheard' is unknown and is ignored",
                    "attribute 'topic' is ignored without an implementation, such as camunda:type=\"external\"",
                    "attribute 'taskPriority' is ignored without an implementation, such as camunda:type=\"external\"",
                ],
            ),
        ] {
            let xml = model(&format!(
                r#"<bpmn:{name} id="M" {on_event}><bpmn:messageEventDefinition {on_definition}/></bpmn:{name}>"#
            ));
            let (process, warnings) = accepted(&xml);
            assert!(
                element(&process).behavior.external_task().is_none(),
                "{xml}"
            );
            let messages: Vec<&str> = warnings.iter().map(|w| w.1.as_str()).collect();
            assert_eq!(messages, expected, "{xml}");
            for (code, message) in &warnings {
                let unknown = message.contains("unknown");
                let expected = match unknown {
                    true => Code::UnknownExtension,
                    false => Code::IgnoredExtension,
                };
                assert_eq!(*code, expected, "{message}");
            }
        }
        // Camunda 7 reads mappings and properties only at the event.
        for extension in [
            r#"<camunda:inputOutput><camunda:inputParameter name="a">1</camunda:inputParameter></camunda:inputOutput>"#,
            r#"<camunda:properties><camunda:property name="a" value="1"/></camunda:properties>"#,
            r#"<camunda:field name="a" stringValue="1"/>"#,
        ] {
            let inner = format!("<bpmn:extensionElements>{extension}</bpmn:extensionElements>");
            let xml = event(name, "", IMPLEMENTATIONS[0].0, &inner);
            let (process, warnings) = accepted(&xml);
            assert!(element(&process).io.inputs.is_empty(), "{xml}");
            assert!(element(&process).properties.is_empty(), "{xml}");
            assert!(
                warnings.iter().any(|w| w.0 == Code::IgnoredExtension),
                "{xml}: {warnings:?}"
            );
        }
    }
}

#[test]
fn a_send_task_without_an_implementation_is_an_error() {
    for attributes in ["", r#"messageRef="Msg""#, r#"camunda:topic="mail""#] {
        let errors = errors(parse(send_task(attributes, "")));
        let [(code, id, message)] = &errors[..] else {
            panic!("{errors:?}");
        };
        assert_eq!(*code, Code::ServiceTaskWithoutImplementation, "{message}");
        assert_eq!(id.as_deref(), Some("M"));
        assert!(!message.contains("decisionRef"), "{message}");
    }
}

/// An implementation that cannot be used is an error, and does not make the
/// event pass through (`isServiceTaskLike`, `validateServiceTaskLike`).
#[test]
fn an_unusable_implementation_is_an_error() {
    for (attributes, expected) in [
        (r#"camunda:type="external""#, Code::MissingAttribute),
        (r#"camunda:type="mail""#, Code::InvalidAttribute),
        (
            r#"camunda:class="a.B" camunda:expression="${a}""#,
            Code::InvalidAttribute,
        ),
        (
            r#"camunda:class="""#,
            Code::ServiceTaskWithoutImplementation,
        ),
        (r#"camunda:type="""#, Code::ServiceTaskWithoutImplementation),
    ] {
        for xml in all_three(attributes) {
            let errors = errors(parse(&xml));
            let found: Vec<_> = errors.iter().map(|e| (e.0, e.1.as_deref())).collect();
            assert_eq!(found, [(expected, Some("M"))], "{xml}: {errors:?}");
        }
    }
}

/// Also in the extensions of the definition, which Camunda 7 reads for these
/// (`parseCamundaErrorEventDefinitions`, `hasConnector`).
#[test]
fn a_connector_or_an_error_definition_is_refused() {
    let external = IMPLEMENTATIONS[0].0;
    for (attributes, extension) in [
        (
            external,
            r#"<camunda:errorEventDefinition id="x" errorRef="e" expression="${true}"/>"#,
        ),
        (external, "<camunda:connector/>"),
        ("", "<camunda:connector/>"),
    ] {
        let inner = format!("<bpmn:extensionElements>{extension}</bpmn:extensionElements>");
        for name in EVENTS {
            let xml = event(name, "", attributes, &inner);
            let errors = errors(parse(&xml));
            assert!(
                errors.iter().all(|e| e.0 == Code::UnsupportedElement),
                "{xml}: {errors:?}"
            );
        }
        let errors = errors(parse(send_task(attributes, &inner)));
        assert!(
            errors.iter().any(|e| e.0 == Code::UnsupportedElement),
            "{errors:?}"
        );
    }
}

/// Camunda 7 reads error definitions only with `camunda:type="external"`.
#[test]
fn an_error_definition_at_a_java_delegate_is_ignored() {
    let inner = r#"<bpmn:extensionElements><camunda:errorEventDefinition id="x" errorRef="e" expression="${true}"/></bpmn:extensionElements>"#;
    let class = r#"camunda:class="com.acme.Mail""#;
    let mut models = vec![send_task(class, inner)];
    models.extend(EVENTS.iter().map(|e| event(e, "", class, inner)));
    for xml in models {
        let (process, warnings) = accepted(&xml);
        assert_eq!(task(&process, &xml).origin, TopicOrigin::JavaClass);
        let ignored = warnings
            .iter()
            .filter(|w| w.0 == Code::IgnoredExtension && w.1.contains("errorEventDefinition"));
        assert_eq!(ignored.count(), 1, "{xml}: {warnings:?}");
    }
}

/// DEP-3: what BPMN has in a message definition is accepted, all else is an error.
#[test]
fn the_content_of_a_message_definition_is_checked() {
    let external = IMPLEMENTATIONS[0].0;
    for name in EVENTS {
        for attributes in ["", external] {
            let inner = "<bpmn:documentation>Why</bpmn:documentation><bpmn:extensionElements/><bpmn:operationRef>op</bpmn:operationRef>";
            let xml = event(name, "", attributes, inner);
            assert_eq!(accepted(&xml).1, [], "{xml}");

            for (more, inner, code, part) in [
                ("", "<bpmn:task/>", Code::UnsupportedElement, "<task>"),
                (
                    "",
                    "<bpmn:extensionElements><bpmn:task/></bpmn:extensionElements>",
                    Code::UnsupportedElement,
                    "<task>",
                ),
                (
                    "",
                    r#"<camunda:inputOutput/>"#,
                    Code::UnsupportedElement,
                    "<inputOutput>",
                ),
                ("", "send it", Code::UnsupportedElement, "text"),
                (
                    r#"messageReff="Msg""#,
                    "",
                    Code::InvalidAttribute,
                    "messageReff",
                ),
            ] {
                let xml = event(name, "", &format!("{attributes} {more}"), inner);
                let errors = errors(parse(&xml));
                let [(found, id, message)] = &errors[..] else {
                    panic!("{xml}: {errors:?}");
                };
                assert_eq!((*found, id.as_deref()), (code, Some("M")), "{xml}");
                assert!(message.contains(part), "{xml}: {message}");
            }
        }
    }
}

/// The limits and refusals of a service task hold at a definition, too (NFR-15).
#[test]
fn the_attributes_have_the_limits_of_a_service_task() {
    let max = Limits::default().max_name_len;
    let external = |topic: &str, priority: &str| {
        format!(
            r#"camunda:type="external" camunda:topic="{topic}" camunda:taskPriority="{priority}""#
        )
    };
    let class = |name: &str| format!(r#"camunda:class="{name}""#);
    let (longest, too_long) = ("x".repeat(max), "x".repeat(max + 1));
    for attributes in [external(&longest, "7"), class(&longest)] {
        all_three(&attributes).iter().for_each(|xml| {
            accepted(xml);
        });
    }
    let operaton = r#"xmlns:o="http://operaton.org/schema/1.0/bpmn""#;
    for (attributes, code) in [
        (external(&too_long, "7"), Code::ValueTooLong),
        (class(&too_long), Code::ValueTooLong),
        (external("mail", &"7".repeat(max + 1)), Code::ValueTooLong),
        (
            format!(r#"{operaton} o:topic="sms" {}"#, external("mail", "7")),
            Code::ConflictingExtension,
        ),
        (
            format!(r#"{operaton} o:class="a.C" {}"#, class("a.B")),
            Code::ConflictingExtension,
        ),
    ] {
        for xml in all_three(&attributes) {
            let errors = errors(parse(&xml));
            // A topic that is too long is missing, too.
            assert!(errors.iter().any(|e| e.0 == code), "{errors:?}");
            assert!(errors.iter().all(|e| e.1.as_deref() == Some("M")));
        }
    }
}

#[test]
fn the_reject_policy_refuses_java_delegates() {
    let options = ParseOptions {
        java_delegates: JavaDelegatePolicy::Reject,
        ..ParseOptions::default()
    };
    for (attributes, _, origin) in IMPLEMENTATIONS {
        for xml in all_three(attributes) {
            let result = parse_bpmn(xml.as_bytes(), &options);
            if *origin == TopicOrigin::External {
                assert!(result.is_ok(), "{xml}");
                continue;
            }
            let errors = errors(result);
            let found: Vec<_> = errors.iter().map(|e| (e.0, e.1.as_deref())).collect();
            assert_eq!(found, [(Code::JavaDelegateRejected, Some("M"))], "{xml}");
        }
    }
}

/// Camunda 7 compares the type without case (`parseServiceTaskLike`).
#[test]
fn the_type_can_be_written_in_any_case() {
    for name in ["External", "EXTERNAL", " external "] {
        let attributes = format!(r#"camunda:type="{name}" camunda:topic="mail""#);
        let mut models = all_three(&attributes);
        for tag in ["serviceTask", "businessRuleTask"] {
            models.push(model(&format!(r#"<bpmn:{tag} id="M" {attributes}/>"#)));
        }
        for xml in models {
            let (process, warnings) = accepted(&xml);
            assert_eq!(warnings, [], "{xml}");
            let task = element(&process).behavior.external_task();
            let task = task.unwrap_or_else(|| panic!("{xml}"));
            assert_eq!(task.origin, TopicOrigin::External);
            assert_eq!(source(&process, task.topic), "mail");
        }
        // Also where error definitions are refused.
        let inner = r#"<bpmn:extensionElements><camunda:errorEventDefinition id="x" errorRef="e" expression="${true}"/></bpmn:extensionElements>"#;
        let mut models = vec![send_task(&attributes, inner)];
        models.extend(EVENTS.iter().map(|e| event(e, "", &attributes, inner)));
        for xml in models {
            let errors = errors(parse(&xml));
            let codes: Vec<Code> = errors.iter().map(|e| e.0).collect();
            assert_eq!(codes, [Code::UnsupportedElement], "{xml}");
        }
    }
}

#[test]
fn an_event_with_a_message_has_no_other_definition() {
    for name in EVENTS {
        for other in [
            "<bpmn:messageEventDefinition/>",
            "<bpmn:terminateEventDefinition/>",
            "<bpmn:signalEventDefinition/>",
        ] {
            let definition = r#"<bpmn:messageEventDefinition/>"#;
            for both in [
                format!("{definition}{other}"),
                format!("{other}{definition}"),
            ] {
                let xml = model(&format!(r#"<bpmn:{name} id="M">{both}</bpmn:{name}>"#));
                let errors = errors(parse(&xml));
                assert_eq!(errors.len(), 1, "{xml}: {errors:?}");
                assert_eq!(errors[0].0, Code::UnsupportedEventDefinition, "{xml}");
            }
        }
    }
}

#[test]
fn a_result_variable_is_ignored_with_a_warning() {
    let attributes = r#"camunda:type="external" camunda:topic="mail" camunda:resultVariable="r""#;
    for xml in all_three(attributes) {
        let (_, warnings) = accepted(&xml);
        assert!(
            matches!(&warnings[..], [(Code::IgnoredExtension, m)] if m.contains("resultVariable")),
            "{xml}: {warnings:?}"
        );
    }
}

/// A send task is an activity, the events are not.
#[test]
fn a_send_task_has_boundary_events_and_a_default_flow() {
    let boundary = r#"<bpmn:boundaryEvent id="B" attachedToRef="M"><bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:boundaryEvent><bpmn:endEvent id="Late"/><bpmn:sequenceFlow id="F3" sourceRef="B" targetRef="Late"/>"#;
    let external = IMPLEMENTATIONS[0].0;
    let xml = model(&format!(
        r#"<bpmn:sendTask id="M" default="F2" {external}/>{boundary}"#
    ));
    let (process, warnings) = accepted(&xml);
    assert_eq!(warnings, []);
    assert!(element(&process).default_flow.is_some());

    let xml = model(&format!(
        r#"<bpmn:intermediateThrowEvent id="M"><bpmn:messageEventDefinition {external}/></bpmn:intermediateThrowEvent>{boundary}"#
    ));
    assert!(!errors(parse(&xml)).is_empty());
}
