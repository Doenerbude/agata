//! When a timer fires (ENG-6, ENG-20; ADR-0077 points 2 and 3, ADR-0085).

use agata_engine::clock::ManualClock;
use agata_engine::expr::{
    CompiledExpressions, Evaluation, ExprError, ExprOptions, compile_expressions,
};
use agata_feel::{Context, TemporalError, Value};
use agata_model::model::{Behavior, CompiledProcess, TimerDef};
use agata_model::{Code, Diagnostic, ParseOptions, Severity, parse_bpmn};
use jiff::Timestamp;

const NOW: &str = "2026-01-15T12:00:00Z";
const TAGS: [&str; 2] = ["timeDate", "timeDuration"];

fn at(text: &str) -> Timestamp {
    text.parse().expect("a timestamp")
}

fn process(tag: &str, source: &str) -> CompiledProcess {
    let source = source.replace('&', "&amp;").replace('<', "&lt;");
    let xml = format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
<bpmn:intermediateCatchEvent id="Wait"><bpmn:timerEventDefinition>
<bpmn:{tag}>{source}</bpmn:{tag}>
</bpmn:timerEventDefinition></bpmn:intermediateCatchEvent></bpmn:process></bpmn:definitions>"#
    );
    let mut parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid");
    parsed.processes.remove(0)
}

fn timer(process: &CompiledProcess) -> &TimerDef {
    let mut timers = process.elements.iter().filter_map(|e| e.behavior.timer());
    let timer = timers.next().expect("a timer");
    assert!(timers.next().is_none());
    assert!(matches!(
        process.element(process.by_id["Wait"]).behavior,
        Behavior::IntermediateCatchEvent(_)
    ));
    timer
}

fn compile(tag: &str, source: &str) -> (CompiledExpressions, Vec<Diagnostic>) {
    compile_expressions(&process(tag, source), &ExprOptions::default())
}

fn fires_in(
    zone: &str,
    now: &str,
    tag: &str,
    source: &str,
    x: impl Into<Value>,
) -> Result<Timestamp, ExprError> {
    let options = ExprOptions {
        default_zone: zone.parse().expect("a zone"),
        ..ExprOptions::default()
    };
    let process = process(tag, source);
    let (table, mut diagnostics) = compile_expressions(&process, &options);
    // It warns of numbers in a text, which only matters for those with a fraction.
    diagnostics.retain(|diagnostic| diagnostic.code != Code::JuelTextFormat);
    assert!(diagnostics.is_empty(), "{source}: {diagnostics:#?}");
    let clock = ManualClock::new(at(now));
    let variables = Context::new([("x".into(), x.into())]);
    let mut evaluation = Evaluation::new(&clock, &options);
    let result = table.timer(timer(&process), &variables, &mut evaluation);
    result.map(|typed| typed.value)
}

fn fires(tag: &str, source: &str, x: impl Into<Value>) -> Result<Timestamp, ExprError> {
    fires_in("Z", NOW, tag, source, x)
}

fn problem(result: Result<Timestamp, ExprError>) -> TemporalError {
    match result {
        Err(ExprError::InvalidDate { problem, .. }) => problem,
        other => panic!("{other:?}"),
    }
}

/// Literals, texts of variables and values of FEEL.
#[test]
fn every_form_of_a_date_and_a_duration() {
    // Both elements read a duration, as in Camunda 7.
    for (text, expected) in [
        ("PT15M", "2026-01-15T12:15:00Z"),
        ("P1D", "2026-01-16T12:00:00Z"),
        ("P1Y2M1W3DT4H5M6.5S", "2027-03-25T16:05:06.5Z"),
        ("PT0S", NOW),
        ("PT+5M", "2026-01-15T12:05:00Z"),
    ] {
        for tag in TAGS {
            assert_eq!(fires(tag, text, "").unwrap(), at(expected), "{tag} {text}");
            assert_eq!(fires(tag, "${x}", text).unwrap(), at(expected), "{tag}");
            assert_eq!(fires(tag, "=x", text).unwrap(), at(expected), "{tag}");
        }
    }
    // Text around an expression, which works in both engines.
    for (tag, source, expected) in [
        ("timeDuration", "P${x}D", "2026-01-18T12:00:00Z"),
        ("timeDate", "P${x}D", "2026-01-18T12:00:00Z"),
        ("timeDuration", "PT${x * 2}H", "2026-01-15T18:00:00Z"),
    ] {
        assert_eq!(fires(tag, source, 3).unwrap(), at(expected), "{source}");
    }
    // As in Camunda 7, only a date can be counted back.
    assert_eq!(
        fires("timeDate", "PT-1H", "").unwrap(),
        at("2026-01-15T11:00:00Z")
    );
    for (text, expected) in [
        ("2027-01-31T09:00:00Z", "2027-01-31T09:00:00Z"),
        ("2027-01-31T09:00:00+0100", "2027-01-31T08:00:00Z"),
        ("2027-01-31T09:00", "2027-01-31T09:00:00Z"),
        ("2027-01-31", "2027-01-31T00:00:00Z"),
        // In the past: it fires at once, but keeps its time.
        ("2001-01-01T00:00:00Z", "2001-01-01T00:00:00Z"),
        ("9999-12-30T00:00:00Z", "9999-12-30T00:00:00Z"),
    ] {
        assert_eq!(fires("timeDate", text, "").unwrap(), at(expected), "{text}");
        assert_eq!(fires("timeDate", "=x", text).unwrap(), at(expected));
        // A FEEL value says what it is, so it is clear in both.
        for tag in TAGS {
            if text.ends_with('Z') {
                let source = format!(r#"=date and time("{text}")"#);
                assert_eq!(fires(tag, &source, "").unwrap(), at(expected), "{source}");
            }
        }
    }
    for (source, expected) in [
        (r#"=duration("PT5M")"#, "2026-01-15T12:05:00Z"),
        (r#"=duration("P1M")"#, "2026-02-15T12:00:00Z"),
        (r#"=date("2026-02-01")"#, "2026-02-01T00:00:00Z"),
        (r#"=now() + duration("PT1M")"#, "2026-01-15T12:01:00Z"),
    ] {
        let result = fires("timeDuration", source, "").unwrap();
        assert_eq!(result, at(expected), "{source}");
    }
}

/// Berlin changes on 2026-03-29 and 2026-10-25, each at 01:00 UTC.
#[test]
fn a_day_keeps_the_time_of_day_and_24_hours_do_not() {
    for (now, source, expected) in [
        ("2026-03-28T09:00:00Z", "P1D", "2026-03-29T08:00:00Z"),
        ("2026-03-28T09:00:00Z", "PT24H", "2026-03-29T09:00:00Z"),
        ("2026-10-24T08:00:00Z", "P1D", "2026-10-25T09:00:00Z"),
        ("2026-10-24T08:00:00Z", "PT24H", "2026-10-25T08:00:00Z"),
        // A day of a FEEL duration has 24 hours (ADR-0042).
        (
            "2026-03-28T09:00:00Z",
            r#"=duration("P1D")"#,
            "2026-03-29T09:00:00Z",
        ),
        (
            "2026-03-28T09:00:00Z",
            r#"=duration("P1M")"#,
            "2026-04-28T08:00:00Z",
        ),
    ] {
        let result = fires_in("Europe/Berlin", now, "timeDuration", source, "").unwrap();
        assert_eq!(result, at(expected), "{now} {source}");
    }
    // 02:30 is skipped in March and comes twice in October.
    for (text, expected) in [
        ("2026-03-29T02:30:00", "2026-03-29T01:30:00Z"),
        ("2026-10-25T02:30:00", "2026-10-25T00:30:00Z"),
    ] {
        let result = fires_in("Europe/Berlin", NOW, "timeDate", text, "").unwrap();
        assert_eq!(result, at(expected), "{text}");
    }
}

#[test]
fn what_is_no_time_is_an_error_without_the_value() {
    let far = "P999999Y";
    for (tag, text, expected) in [
        ("timeDuration", "2027-01-31", TemporalError::Invalid),
        ("timeDuration", "15 minutes", TemporalError::Invalid),
        ("timeDuration", "", TemporalError::Invalid),
        ("timeDuration", far, TemporalError::OutOfRange),
        ("timeDuration", "PT-5M", TemporalError::Invalid),
        ("timeDuration", "P1M-3D", TemporalError::Invalid),
        ("timeDate", "tomorrow", TemporalError::Invalid),
        ("timeDate", "infinity", TemporalError::Invalid),
        (
            "timeDate",
            "0000-01-01T00:00:00Z",
            TemporalError::OutOfRange,
        ),
        ("timeDate", far, TemporalError::OutOfRange),
    ] {
        for source in ["=x", "${x}"] {
            assert_eq!(problem(fires(tag, source, text)), expected, "{tag} {text}");
        }
    }
    let result = fires("timeDuration", "PT${x}M", -5);
    assert_eq!(problem(result), TemporalError::Invalid);
    let long = format!("PT{}1S", "0".repeat(300));
    assert_eq!(
        problem(fires("timeDuration", "=x", long.as_str())),
        TemporalError::Invalid
    );
    for (tag, source, found) in [
        ("timeDuration", "=5", "number"),
        ("timeDuration", "=null", "null"),
        ("timeDuration", "=[x]", "list"),
        ("timeDate", "=true", "boolean"),
        // It is a time only together with a start.
        ("timeDate", r#"=duration("PT5M")"#, "days and time duration"),
    ] {
        let result = fires(tag, source, "");
        let is_right = matches!(&result, Err(ExprError::WrongType { found: f, .. }) if *f == found);
        assert!(is_right, "{source}: {result:?}");
    }
    for source in ["=missing", "${missing}"] {
        let result = fires("timeDuration", source, "");
        assert!(matches!(result, Err(ExprError::UnknownVariable(_))));
    }
}

fn only_error(tag: &str, source: &str) -> Diagnostic {
    let (_, mut diagnostics) = compile(tag, source);
    assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:#?}");
    let diagnostic = diagnostics.remove(0);
    assert_eq!(diagnostic.severity, Severity::Error, "{source}");
    assert_eq!(diagnostic.element_id.as_deref(), Some("Wait"));
    assert_eq!(diagnostic.line, Some(4));
    diagnostic
}

/// A literal is the same for every instance, so its mistake is known at the deployment.
#[test]
fn a_literal_with_a_mistake_is_refused() {
    for (tag, source, proposal) in [
        ("timeDuration", "15 minutes", "PT15M"),
        ("timeDuration", "2027-01-31", "PT15M"),
        ("timeDuration", "P999999Y", "PT15M"),
        ("timeDuration", "PT-5M", "PT15M"),
        ("timeDate", "31.01.2027", "2027-01-31T09:00:00"),
        ("timeDate", "infinity", "2027-01-31T09:00:00"),
    ] {
        let error = only_error(tag, source);
        assert_eq!(error.code, Code::InvalidAttribute, "{source}");
        assert!(error.message.contains(tag), "{}", error.message);
        assert!(error.message.contains(proposal), "{}", error.message);
    }
    for (tag, source) in [("timeDate", "2001-01-01"), ("timeDate", "PT-5M")] {
        assert!(compile(tag, source).1.is_empty(), "{source}");
    }
}

/// ADR-0085: elsewhere, this is a warning.
#[test]
fn juel_without_a_translation_is_refused() {
    for tag in TAGS {
        let error = only_error(tag, "${dateTime().plusDays(1).toDate()}");
        assert_eq!(error.code, Code::JuelUntranslatable);
        assert!(error.message.contains("P1D"), "{}", error.message);
        assert!(error.message.contains("FEEL"), "{}", error.message);
    }
    let error = only_error("timeDate", "${1 +}");
    assert_eq!(error.code, Code::JuelSyntax);
    assert!(!error.message.contains("P1D"), "{}", error.message);
}
