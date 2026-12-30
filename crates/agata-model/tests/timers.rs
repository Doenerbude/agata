//! Timer catch events (ENG-6, ADR-0077).

mod common;

use agata_model::expr::{Dialect, Expression, Owner};
use agata_model::model::{Behavior, CatchEvent, CompiledProcess, ElementIdx, TimerDef};
use agata_model::{Code, ParseError, ParsedBpmn, Severity};
use common::*;

fn xml(attributes: &str, inner: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="S"/>
<bpmn:intermediateCatchEvent id="Wait" {attributes}>{inner}</bpmn:intermediateCatchEvent>
<bpmn:endEvent id="E"/>
<bpmn:sequenceFlow id="F1" sourceRef="S" targetRef="Wait"/>
<bpmn:sequenceFlow id="F2" sourceRef="Wait" targetRef="E"/>"#
    ))
}

fn timer(content: &str) -> String {
    xml(
        "",
        &format!(r#"<bpmn:timerEventDefinition id="D">{content}</bpmn:timerEventDefinition>"#),
    )
}

fn accepted(xml: &str) -> CompiledProcess {
    let mut parsed = parse(xml).unwrap_or_else(|e| panic!("{xml}\n{:#?}", e.diagnostics));
    assert!(parsed.warnings.is_empty(), "{:#?}", parsed.warnings);
    parsed.processes.remove(0)
}

fn def(process: &CompiledProcess) -> (&TimerDef, &Expression) {
    let element = process.element(process.by_id["Wait"]);
    let Behavior::IntermediateCatchEvent(CatchEvent::Timer(timer)) = &element.behavior else {
        panic!("no timer: {element:?}");
    };
    let (TimerDef::Date(id) | TimerDef::Duration(id)) = timer;
    (timer, process.expression(*id))
}

fn errors(result: Result<ParsedBpmn, ParseError>) -> Vec<(Code, Option<String>, String)> {
    let error = result.expect_err("it must be refused");
    assert!(error.diagnostics.iter().all(|d| d.line.is_some()));
    let errors = error.diagnostics.into_iter();
    errors
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code, d.element_id, d.message))
        .collect()
}

#[test]
fn a_timer_has_a_date_or_a_duration() {
    let formal = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="bpmn:tFormalExpression""#;
    for (text, dialect, source) in [
        ("PT15M", Dialect::Literal, "PT15M"),
        ("\n  PT15M ", Dialect::Literal, "PT15M"),
        ("${wait}", Dialect::Juel, "${wait}"),
        (r#"=duration("PT5M")"#, Dialect::Feel, r#"duration("PT5M")"#),
        ("<![CDATA[=wait]]>", Dialect::Feel, "wait"),
    ] {
        for tag in ["timeDate", "timeDuration"] {
            let process = accepted(&timer(&format!("<bpmn:{tag} {formal}>{text}</bpmn:{tag}>")));
            let (timer, expression) = def(&process);
            assert_eq!(matches!(timer, TimerDef::Date(_)), tag == "timeDate");
            assert_eq!(
                (expression.dialect, expression.source.as_str()),
                (dialect, source)
            );
            assert_eq!(expression.owner, Owner::Element(ElementIdx(1)));
        }
    }
}

/// A job belongs to the timer, so its settings do, too.
#[test]
fn a_timer_has_mappings_and_the_settings_of_its_job() {
    let process = accepted(&xml(
        r#"camunda:asyncBefore="true" camunda:asyncAfter="true" camunda:jobPriority="7""#,
        r#"<bpmn:extensionElements><camunda:failedJobRetryTimeCycle>R5/PT1M</camunda:failedJobRetryTimeCycle><camunda:inputOutput>
<camunda:inputParameter name="a">1</camunda:inputParameter><camunda:outputParameter name="b">2</camunda:outputParameter>
</camunda:inputOutput></bpmn:extensionElements>
<bpmn:timerEventDefinition><bpmn:timeDuration>PT1S</bpmn:timeDuration></bpmn:timerEventDefinition>"#,
    ));
    let element = process.element(process.by_id["Wait"]);
    assert!(element.asynchrony.before && element.asynchrony.after);
    assert!(element.job_priority.is_some() && element.retry_time_cycle.is_some());
    assert_eq!((element.io.inputs.len(), element.io.outputs.len()), (1, 1));
}

/// Each problem is one error with the element.
#[test]
fn what_is_no_date_or_duration_is_refused() {
    let duration = "<bpmn:timeDuration>PT1S</bpmn:timeDuration>";
    for (content, code, text) in [
        ("", Code::MissingAttribute, "needs a <timeDate>"),
        (
            "<bpmn:timeDuration> </bpmn:timeDuration>",
            Code::MissingAttribute,
            "<timeDuration> is empty",
        ),
        (
            "<bpmn:timeDate>=</bpmn:timeDate>",
            Code::MissingAttribute,
            "<timeDate> is empty",
        ),
        (
            "<bpmn:timeCycle>R3/PT10M</bpmn:timeCycle>",
            Code::UnsupportedEventDefinition,
            "<timeCycle> is not supported (planned: M5)",
        ),
        (
            &format!("{duration}{duration}"),
            Code::UnsupportedElement,
            "more than one",
        ),
        (
            &format!("{duration}<bpmn:timeDate>2027-01-01</bpmn:timeDate>"),
            Code::UnsupportedElement,
            "more than one",
        ),
        (
            "<bpmn:timeDuration><bpmn:x/>PT1S</bpmn:timeDuration>",
            Code::UnsupportedElement,
            "<x> is not allowed",
        ),
        (
            &format!("{duration}<bpmn:message/>"),
            Code::UnsupportedElement,
            "<message> is not allowed",
        ),
        (
            &format!("PT1S{duration}"),
            Code::UnsupportedElement,
            "text is not allowed",
        ),
        (
            r#"<bpmn:timeDuration language="groovy">PT1S</bpmn:timeDuration>"#,
            Code::UnsupportedExpressionLanguage,
            "'groovy'",
        ),
        (
            r#"<bpmn:timeDuration language="feel">wait</bpmn:timeDuration>"#,
            Code::UnsupportedExpressionLanguage,
            "starts with '='",
        ),
    ] {
        let errors = errors(parse(timer(content)));
        let [(found, element, message)] = &errors[..] else {
            panic!("{content}: {errors:#?}");
        };
        assert_eq!(
            (*found, element.as_deref()),
            (code, Some("Wait")),
            "{content}"
        );
        assert!(message.contains(text), "{content}: {message}");
    }
}

#[test]
fn a_catch_event_waits_for_exactly_one_timer() {
    let timer = "<bpmn:timerEventDefinition><bpmn:timeDuration>PT1S</bpmn:timeDuration></bpmn:timerEventDefinition>";
    for (inner, text) in [
        (String::new(), "without an event definition"),
        (format!("{timer}{timer}"), "more than one event definition"),
        (
            format!("{timer}<bpmn:messageEventDefinition/>"),
            "more than one event definition",
        ),
        (
            "<bpmn:messageEventDefinition/>".into(),
            "<messageEventDefinition> is not supported (planned: M5)",
        ),
        (
            "<bpmn:signalEventDefinition/>".into(),
            "<signalEventDefinition> is not supported",
        ),
    ] {
        let errors = errors(parse(xml("", &inner)));
        let [(code, element, message)] = &errors[..] else {
            panic!("{inner}: {errors:#?}");
        };
        assert_eq!(*code, Code::UnsupportedEventDefinition, "{inner}");
        assert_eq!(element.as_deref(), Some("Wait"));
        assert!(message.contains(text), "{inner}: {message}");
    }
}

/// These come with later features (ADR-0077), and say so.
#[test]
fn other_events_with_a_timer_are_refused() {
    let timer = "<bpmn:timerEventDefinition><bpmn:timeDuration>PT1S</bpmn:timeDuration></bpmn:timerEventDefinition>";
    for event in [
        format!(r#"<bpmn:startEvent id="X">{timer}</bpmn:startEvent>"#),
        format!(r#"<bpmn:boundaryEvent id="X" attachedToRef="T">{timer}</bpmn:boundaryEvent>"#),
    ] {
        let errors = errors(parse(process(&format!(r#"<bpmn:task id="T"/>{event}"#))));
        let found = errors.iter().find(|e| e.1.as_deref() == Some("X"));
        let (_, _, message) = found.expect("an error with the element");
        assert!(message.contains("(planned: M5)"), "{message}");
    }
}
