//! Boundary events with a timer (ENG-7, ADR-0079).

mod common;

use agata_model::model::{Behavior, BoundaryTrigger, CompiledProcess, RepeatingTimerDef};
use agata_model::{Code, Diagnostic, ParseError, ParsedBpmn, Severity};
use common::*;

const TIMER: &str = "<bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition>";

/// A process that goes through the user task `A` with its `content` and has `events`.
fn with(content: &str, events: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="S"/>{events}
<bpmn:userTask id="A">{content}</bpmn:userTask>
<bpmn:sequenceFlow id="F1" sourceRef="S" targetRef="A"/>"#
    ))
}

fn event(attributes: &str, inner: &str) -> String {
    format!(r#"<bpmn:boundaryEvent id="B" {attributes}>{inner}</bpmn:boundaryEvent>"#)
}

fn at_a(inner: &str) -> String {
    event(r#"attachedToRef="A""#, inner)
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
fn an_event_knows_its_activity_its_timer_and_whether_it_interrupts() {
    for (tag, text, attribute, interrupts) in [
        ("timeDate", "2027-01-31T09:00:00", "", true),
        ("timeDuration", "${wait}", r#"cancelActivity="true""#, true),
        ("timeDuration", "PT1H", r#"cancelActivity="false""#, false),
        ("timeCycle", "R/P1D", r#"cancelActivity="false""#, false),
    ] {
        let timer = format!(
            "<bpmn:timerEventDefinition><bpmn:{tag}>{text}</bpmn:{tag}></bpmn:timerEventDefinition>"
        );
        // The event stands before its activity in the document.
        let events = event(&format!(r#"attachedToRef="A" {attribute}"#), &timer);
        let (process, warnings) = accepted(&with("", &events));
        assert!(warnings.is_empty(), "{warnings:#?}");
        let element = process.element(process.by_id["B"]);
        let event = element.behavior.boundary().expect("a boundary event");
        assert_eq!(event.attached_to, process.by_id["A"]);
        assert_eq!(event.interrupts, interrupts, "{attribute}");
        let BoundaryTrigger::Timer(timer) = &event.trigger else {
            panic!("{event:?}");
        };
        let is_date = matches!(timer, RepeatingTimerDef::Date(_));
        assert_eq!(is_date, tag == "timeDate");
        let is_cycle = matches!(timer, RepeatingTimerDef::Cycle(_));
        assert_eq!(is_cycle, tag == "timeCycle");
        assert_eq!(process.expression(timer.expression()).source, text);
        assert_eq!(element.behavior.time(), Some(timer.expression()));
    }
}

#[test]
fn all_tasks_that_wait_can_have_several_events() {
    let external = r#"camunda:type="external" camunda:topic="t""#;
    for (tag, attributes) in [
        ("userTask", ""),
        ("serviceTask", external),
        ("businessRuleTask", external),
    ] {
        let events: String = ["X", "Y"]
            .map(|id| {
                format!(r#"<bpmn:boundaryEvent id="{id}" attachedToRef="A" camunda:asyncBefore="true" camunda:asyncAfter="true" camunda:jobPriority="3">{TIMER}</bpmn:boundaryEvent>"#)
            })
            .concat();
        let body = format!(
            r#"<bpmn:startEvent id="S"/><bpmn:{tag} id="A" {attributes}/>{events}<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="A"/>"#
        );
        let (process, warnings) = accepted(&common::process(&body));
        assert!(warnings.is_empty(), "{warnings:#?}");
        for id in ["X", "Y"] {
            let element = process.element(process.by_id[id]);
            assert!(element.asynchrony.before && element.asynchrony.after);
            assert!(element.job_priority.is_some());
        }
    }
}

#[test]
fn what_no_boundary_event_can_be_is_refused() {
    use Code::*;
    let a = r#"attachedToRef="A""#;
    let gateway = r#"<bpmn:exclusiveGateway id="G"/><bpmn:sequenceFlow id="F2" sourceRef="A" targetRef="G"/><bpmn:sequenceFlow id="F3" sourceRef="G" targetRef="E"/><bpmn:endEvent id="E"/>"#;
    let incoming = r#"<bpmn:sequenceFlow id="F2" sourceRef="A" targetRef="B"/>"#;
    let mapping = r#"<bpmn:extensionElements><camunda:inputOutput><camunda:outputParameter name="o">1</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements>"#;
    for (events, code, text) in [
        (event("", TIMER), MissingAttribute, "attachedToRef"),
        (
            event(r#"attachedToRef="Nobody""#, TIMER),
            UnresolvedReference,
            "'Nobody'",
        ),
        (
            event(r#"attachedToRef="F1""#, TIMER),
            UnresolvedReference,
            "'F1'",
        ),
        (
            event(r#"attachedToRef="S""#, TIMER),
            InvalidAttribute,
            "'S' is no activity",
        ),
        (
            event(r#"attachedToRef="B""#, TIMER),
            InvalidAttribute,
            "'B' is no activity",
        ),
        (
            event(r#"attachedToRef="G""#, TIMER) + gateway,
            InvalidAttribute,
            "'G' is no activity",
        ),
        (
            event(&format!(r#"{a} cancelActivity="maybe""#), TIMER),
            InvalidAttribute,
            "'cancelActivity' must be true or false",
        ),
        (at_a(TIMER) + incoming, BoundaryEventHasIncoming, "incoming"),
        (
            at_a(&format!("{mapping}{TIMER}")),
            InvalidIoMapping,
            "output",
        ),
        (
            at_a(""),
            UnsupportedEventDefinition,
            "without an event definition",
        ),
        (
            at_a(&format!("{TIMER}{TIMER}")),
            UnsupportedEventDefinition,
            "more than one",
        ),
        (
            at_a("<bpmn:timerEventDefinition/>"),
            MissingAttribute,
            "or a <timeCycle>",
        ),
        (
            at_a("<bpmn:messageEventDefinition/>"),
            MissingAttribute,
            "messageRef is missing",
        ),
        (
            at_a("<bpmn:errorEventDefinition/>"),
            UnsupportedEventDefinition,
            "(planned: M5)",
        ),
        (
            at_a("<bpmn:signalEventDefinition/>"),
            UnsupportedEventDefinition,
            "<signalEventDefinition> is not supported",
        ),
    ] {
        let errors = errors(parse(with("", &events)));
        let [(found, element, message)] = &errors[..] else {
            panic!("{events}: {errors:#?}");
        };
        assert_eq!((*found, element.as_deref()), (code, Some("B")), "{message}");
        assert!(message.contains(text), "{events}: {message}");
    }
}

/// The activity is refused itself, so the reference to it is no second mistake.
#[test]
fn an_event_at_a_refused_activity_is_no_mistake_of_its_own() {
    let body = format!(
        r#"<bpmn:startEvent id="S"/><bpmn:subProcess id="A"><bpmn:userTask id="Inner"/></bpmn:subProcess>{}"#,
        at_a(TIMER)
    );
    let errors_of = |body: &str| errors(parse(process(body)));
    let errors = errors_of(&body);
    let [(Code::UnsupportedElement, element, _)] = &errors[..] else {
        panic!("{errors:#?}");
    };
    assert_eq!(element.as_deref(), Some("A"));

    // What is in another scope is out of reach.
    let errors = errors_of(&body.replace(r#"attachedToRef="A""#, r#"attachedToRef="Inner""#));
    let found = errors.iter().find(|e| e.1.as_deref() == Some("B"));
    assert_eq!(
        found.map(|e| e.0),
        Some(Code::UnresolvedReference),
        "{errors:#?}"
    );
}

/// ADR-0079 point 7, ADR-0077 point 4.
#[test]
fn what_surprises_is_a_warning() {
    let output = r#"<bpmn:extensionElements><camunda:inputOutput><camunda:outputParameter name="o">1</camunda:outputParameter></camunda:inputOutput></bpmn:extensionElements>"#;
    let input = r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="i">1</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements>"#;
    let cycle = "<bpmn:timerEventDefinition><bpmn:timeCycle>R3/PT1H</bpmn:timeCycle></bpmn:timerEventDefinition>";
    let beside = r#"attachedToRef="A" cancelActivity="false""#;
    let twice = at_a(TIMER) + &at_a(TIMER).replace(r#"id="B""#, r#"id="C""#);
    for (content, events, expected) in [
        (output, at_a(TIMER), Some((Code::OutputsNotSet, "A", "'B'"))),
        // One is enough.
        (output, twice, Some((Code::OutputsNotSet, "A", "'B'"))),
        (output, event(beside, TIMER), None),
        (input, at_a(TIMER), None),
        ("", at_a(cycle), Some((Code::CycleFiresOnce, "B", "once"))),
        ("", event(beside, cycle), None),
    ] {
        let (_, warnings) = accepted(&with(content, &events));
        let found: Vec<_> = warnings
            .iter()
            .map(|d| (d.code, d.element_id.as_deref()))
            .collect();
        let codes: Vec<_> = expected.iter().map(|(c, id, _)| (*c, Some(*id))).collect();
        assert_eq!(found, codes, "{content}{events}: {warnings:#?}");
        if let Some((.., text)) = expected {
            assert!(warnings[0].message.contains(text), "{warnings:#?}");
        }
    }
}

/// BPMN allows an event at every activity, but these are over at once.
#[test]
fn an_event_at_a_task_that_never_waits_is_a_warning() {
    for tag in ["task", "manualTask"] {
        let body = format!(
            r#"<bpmn:startEvent id="S"/><bpmn:{tag} id="A"/>{}<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="A"/>"#,
            at_a(TIMER)
        );
        let (process, warnings) = accepted(&common::process(&body));
        assert!(
            process
                .element(process.by_id["B"])
                .behavior
                .boundary()
                .is_some()
        );
        let [warning] = &warnings[..] else {
            panic!("{warnings:#?}");
        };
        assert_eq!(warning.code, Code::BoundaryEventNeverFires);
        assert_eq!(warning.element_id.as_deref(), Some("B"));
    }
}

/// What comes behind an event is reached if its activity is.
#[test]
fn a_path_behind_an_event_is_reachable() {
    let behind =
        r#"<bpmn:userTask id="L"/><bpmn:sequenceFlow id="F2" sourceRef="B" targetRef="L"/>"#;
    let (_, warnings) = accepted(&with("", &(at_a(TIMER) + behind)));
    assert!(warnings.is_empty(), "{warnings:#?}");

    let alone = format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/>{}{behind}"#,
        at_a(TIMER)
    );
    let (process, warnings) = accepted(&process(&alone));
    let mut found: Vec<_> = warnings
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    found.sort_by_key(|(_, id)| *id);
    let unreachable = |id| (Code::Unreachable, Some(id));
    assert_eq!(found, ["A", "B", "L"].map(unreachable));
    assert!(matches!(
        process.element(process.by_id["B"]).behavior,
        Behavior::BoundaryEvent(_)
    ));
}
