//! Evaluated identifiers, priorities and dates (ENG-12, NFR-15; ADR-0036
//! point 5, ADR-0042).

use std::sync::atomic::{AtomicUsize, Ordering};

use agata_engine::Clock;
use agata_engine::clock::ManualClock;
use agata_engine::expr::{
    CompiledExpressions, Evaluation, ExprError, ExprOptions, MapKeyError, Typed,
    compile_expressions,
};
use agata_feel::{
    Context, Date, DateTime, LimitExceeded, List, StepBudget, TemporalError, Value, Warning,
    WarningKind,
};
use agata_model::expr::{Dialect, ExprId};
use agata_model::identifier::IdentifierError;
use agata_model::model::MappingValue;
use agata_model::{ParseOptions, parse_bpmn};
use jiff::Timestamp;

fn xml(text: &str) -> String {
    text.chars()
        .map(|c| format!("&#{};", u32::from(c)))
        .collect()
}

fn model(assignee: &str) -> String {
    format!(
        r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:agata="http://agata.dev/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true">
<bpmn:startEvent id="S"/>
<bpmn:userTask id="T" agata:assignee="{}"/>
</bpmn:process>
</bpmn:definitions>"#,
        xml(assignee)
    )
}

/// The table of a process whose only expression is the value field `source`.
fn table_with(source: &str, options: &ExprOptions) -> CompiledExpressions {
    let parsed = parse_bpmn(model(source).as_bytes(), &ParseOptions::default()).expect("valid");
    assert_eq!(parsed.processes[0].expressions.len(), 1);
    compile_expressions(&parsed.processes[0], options).0
}

fn table(source: &str) -> CompiledExpressions {
    table_with(source, &ExprOptions::default())
}

fn clock() -> ManualClock {
    ManualClock::new("2026-01-15T12:00:00Z".parse().expect("a timestamp"))
}

/// The evaluations of one command with the default budget.
fn on(clock: &dyn Clock) -> Evaluation<'_> {
    Evaluation::new(clock, &ExprOptions::default())
}

fn with(value: impl Into<Value>) -> Context {
    Context::new([("x".into(), value.into())])
}

fn list(items: &[&str]) -> Value {
    Value::List(List::new(items.iter().map(|s| Value::from(*s))))
}

fn identifier(source: &str, value: impl Into<Value>) -> Result<String, ExprError> {
    table(source)
        .identifier(ExprId(0), &with(value), &mut on(&clock()))
        .map(|typed| typed.value)
}

fn candidates(source: &str, value: impl Into<Value>) -> Result<Vec<String>, ExprError> {
    table(source)
        .identifier_list(&[ExprId(0)], &with(value), &mut on(&clock()))
        .map(|typed| typed.value)
}

/// The candidate users of one task, which has one expression per entry.
fn field(users: &str, value: impl Into<Value>) -> Result<Typed<Vec<String>>, ExprError> {
    field_at(users, value, &clock())
}

fn field_at(
    users: &str,
    value: impl Into<Value>,
    clock: &dyn Clock,
) -> Result<Typed<Vec<String>>, ExprError> {
    let model = model("demo").replace("agata:assignee", "agata:candidateUsers");
    let model = model.replace(&xml("demo"), &xml(users));
    let parsed = parse_bpmn(model.as_bytes(), &ParseOptions::default()).expect("valid");
    let count = parsed.processes[0].expressions.len();
    let ids: Vec<_> = (0..count).map(|i| ExprId(i as u32)).collect();
    let (table, found) = compile_expressions(&parsed.processes[0], &ExprOptions::default());
    assert_eq!(found, []);
    table.identifier_list(&ids, &with(value), &mut on(clock))
}

fn priority(source: &str, value: impl Into<Value>) -> Result<i32, ExprError> {
    table(source)
        .priority(ExprId(0), &with(value), &mut on(&clock()))
        .map(|typed| typed.value.expect("not null"))
}

fn instant(source: &str, value: impl Into<Value>) -> Result<Timestamp, ExprError> {
    table(source)
        .timestamp(ExprId(0), &with(value), &mut on(&clock()))
        .map(|typed| typed.value.expect("not null"))
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("a timestamp")
}

fn problem(result: Result<impl std::fmt::Debug, ExprError>) -> IdentifierError {
    match result {
        Err(ExprError::Identifier { problem, .. }) => problem,
        other => panic!("{other:?}"),
    }
}

fn found(result: Result<impl std::fmt::Debug, ExprError>) -> &'static str {
    match result {
        Err(ExprError::WrongType { found, .. }) => found,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_evaluated_identifier_is_returned_like_a_literal() {
    assert_eq!(identifier("=x", " demo ").unwrap(), "demo");
    assert_eq!(identifier("demo", 0).unwrap(), "demo");
}

/// NFR-15: a literal and an evaluated value are accepted or rejected by the
/// same rule.
#[test]
fn literals_and_values_follow_one_rule() {
    let long = "a".repeat(1025);
    let longest = "a".repeat(1024);
    for text in [
        "demo",
        "a b",
        "Ärger",
        "a\u{202E}b",
        "a\u{200B}",
        "a\u{AD}b",
        "a\u{2028}b",
        "a\u{85}b",
        &long,
        &longest,
    ] {
        let literal = parse_bpmn(model(text).as_bytes(), &ParseOptions::default()).is_ok();
        let evaluated = identifier("=x", text).is_ok();
        assert_eq!(literal, evaluated, "{}", text.escape_unicode());
    }
}

#[test]
fn a_bad_identifier_is_an_error_without_the_value() {
    let result = identifier("=x", "sec\u{202E}ret");
    let message = result.as_ref().unwrap_err().to_string();
    assert_eq!(
        message,
        "the identifier has control or invisible characters"
    );
    assert_eq!(problem(result), IdentifierError::UnsafeCharacter);
    assert_eq!(problem(identifier("=x", " ")), IdentifierError::Empty);
    assert_eq!(
        problem(identifier("=x", "a".repeat(1025).as_str())),
        IdentifierError::TooLong { max: 1024 }
    );
}

#[test]
fn the_identifier_limit_is_an_option() {
    let options = ExprOptions {
        max_identifier_len: 3,
        ..ExprOptions::default()
    };
    for source in ["=\"abcd\"", "abcd"] {
        let result =
            table_with(source, &options).identifier(ExprId(0), &with(0), &mut on(&clock()));
        assert_eq!(problem(result), IdentifierError::TooLong { max: 3 });
    }
}

#[test]
fn an_identifier_must_be_a_string() {
    assert_eq!(found(identifier("=x", Value::Null)), "null");
    assert_eq!(found(identifier("=x", 1)), "number");
    assert_eq!(found(identifier("=x", true)), "boolean");
    assert_eq!(found(identifier("=x", list(&["a"]))), "list");
    let error = identifier("=typo", 0).unwrap_err();
    assert_eq!(error.warnings()[0].kind, WarningKind::UnknownVariable);
}

#[test]
fn warnings_are_kept_on_success() {
    let Typed { value, warnings } = table("=if typo = 1 then \"a\" else \"b\"")
        .identifier(ExprId(0), &with(0), &mut on(&clock()))
        .unwrap();
    assert_eq!(value, "b");
    assert_eq!(warnings[0].kind, WarningKind::UnknownVariable);
}

/// ADR-0036 point 5: the source is never used as the value.
#[test]
fn an_expression_without_a_result_never_yields_its_source() {
    let juel = table("${demo()}");
    let error = juel
        .identifier(ExprId(0), &with(0), &mut on(&clock()))
        .unwrap_err();
    assert!(matches!(error, ExprError::NotTranslated), "{error:?}");
    assert!(matches!(
        juel.identifier_list(&[ExprId(0)], &with(0), &mut on(&clock())),
        Err(ExprError::NotTranslated)
    ));
    assert!(matches!(
        table("=demo +").identifier(ExprId(0), &with(0), &mut on(&clock())),
        Err(ExprError::NotCompiled)
    ));
    assert!(matches!(
        table("=demo +").priority(ExprId(0), &with(0), &mut on(&clock())),
        Err(ExprError::NotCompiled)
    ));
    let parsed = parse_bpmn(model("${demo()}").as_bytes(), &ParseOptions::default()).unwrap();
    assert_eq!(parsed.processes[0].expressions[0].dialect, Dialect::Juel);
}

/// As in Camunda 7: a list, or a string that is split at commas.
#[test]
fn candidates_are_a_list_or_a_comma_separated_string() {
    assert_eq!(candidates("=x", list(&["a", " b "])).unwrap(), ["a", "b"]);
    assert_eq!(candidates("=x", "a, b,,").unwrap(), ["a", "b"]);
    assert_eq!(candidates("=x", list(&["a,b"])).unwrap(), ["a,b"]);
    assert_eq!(candidates("sales", 0).unwrap(), ["sales"]);
    assert!(candidates("=x", list(&[])).unwrap().is_empty());
}

#[test]
fn every_candidate_is_checked() {
    for value in [list(&["a", "b\u{202E}"]), Value::from("a,b\u{202E}")] {
        assert_eq!(
            problem(candidates("=x", value)),
            IdentifierError::UnsafeCharacter
        );
    }
    for value in [list(&["a", " "]), Value::from(" , "), Value::from("")] {
        assert_eq!(problem(candidates("=x", value)), IdentifierError::Empty);
    }
    assert_eq!(found(candidates("=x", Value::Null)), "null");
    assert_eq!(found(candidates("=x", 1)), "number");
    assert_eq!(found(candidates("=[\"a\", 1]", 0)), "number");
    assert_eq!(found(candidates("=[\"a\", null]", 0)), "null");
}

/// NFR-15: as many entries as a literal list may have.
#[test]
fn the_number_of_candidates_is_limited() {
    let text = |n| vec!["a"; n].join(",");
    assert_eq!(candidates("=x", text(256).as_str()).unwrap().len(), 256);
    for value in [Value::from(text(257).as_str()), list(&vec!["a"; 257])] {
        assert!(matches!(
            candidates("=x", value),
            Err(ExprError::TooManyEntries { max: 256, .. })
        ));
    }
}

#[test]
fn the_entries_of_a_field_are_collected_in_order() {
    let typed = field("a,=x,=typo = 1,d", list(&["b", "c"]));
    // `typo = 1` is no string.
    assert_eq!(found(typed), "boolean");
    let typed = field("a,=x,=if typo = 1 then \"z\" else \"d\"", list(&["b", "c"])).unwrap();
    assert_eq!(typed.value, ["a", "b", "c", "d"]);
    assert_eq!(typed.warnings[0].kind, WarningKind::UnknownVariable);
    let none = table("demo")
        .identifier_list(&[], &with(0), &mut on(&clock()))
        .unwrap();
    assert!(none.value.is_empty());
}

/// NFR-15: the expressions of one field share the limit.
#[test]
fn the_entries_of_a_field_share_one_limit() {
    let half = vec!["a"; 128].join(",");
    assert_eq!(field("=x,=x", half.as_str()).unwrap().value.len(), 256);
    let more = vec!["a"; 129];
    for value in [Value::from(more.join(",").as_str()), list(&more)] {
        assert!(matches!(
            field("=x,=x", value),
            Err(ExprError::TooManyEntries { max: 256, .. })
        ));
    }
    assert!(matches!(
        field("=x,b", vec!["a"; 256].join(",").as_str()),
        Err(ExprError::TooManyEntries { .. })
    ));
}

#[test]
fn an_over_long_candidate_is_too_long() {
    let long = "a".repeat(1025);
    for value in [Value::from(long.as_str()), list(&["a", &long])] {
        assert_eq!(
            problem(candidates("=x", value)),
            IdentifierError::TooLong { max: 1024 }
        );
    }
}

#[test]
fn a_list_literal_keeps_a_value_with_a_comma_as_one_entry() {
    assert_eq!(candidates("=[x]", "a,b").unwrap(), ["a,b"]);
}

#[test]
fn a_priority_is_a_whole_number() {
    assert_eq!(priority("=x", 7).unwrap(), 7);
    assert_eq!(priority("=x", " -7 ").unwrap(), -7);
    assert_eq!(priority("50", 0).unwrap(), 50);
    assert_eq!(priority("=x", "+5").unwrap(), 5);
    assert_eq!(priority("=2.5 * 2", 0).unwrap(), 5);
    assert_eq!(priority("=10.0", 0).unwrap(), 10);
    assert_eq!(priority("=x", i64::from(i32::MIN)).unwrap(), i32::MIN);
    assert_eq!(priority("=x", i64::from(i32::MAX)).unwrap(), i32::MAX);
}

/// ADR-0061: `null` is "not set", but not if a mistake made it `null`.
#[test]
fn null_is_no_value_unless_it_comes_from_a_mistake() {
    type Target = fn(&CompiledExpressions, &Context) -> Result<bool, ExprError>;
    let targets: [Target; 3] = [
        |t, v| {
            t.optional_identifier(ExprId(0), v, &mut on(&clock()))
                .map(|typed| typed.value.is_none())
        },
        |t, v| {
            t.priority(ExprId(0), v, &mut on(&clock()))
                .map(|typed| typed.value.is_none())
        },
        |t, v| {
            t.timestamp(ExprId(0), v, &mut on(&clock()))
                .map(|typed| typed.value.is_none())
        },
    ];
    for target in targets {
        let run = |source| target(&table(source), &with(Value::Null));
        for source in ["=x", "=null", "${x}"] {
            assert!(run(source).unwrap(), "{source}");
        }
        for source in ["=typo", "=[typo, null][2]", "${typo}"] {
            assert!(
                matches!(run(source), Err(ExprError::UnknownVariable(_))),
                "{source}"
            );
        }
        assert_eq!(found(run("=x + 1")), "null");
        assert_eq!(found(run("=true")), "boolean");
    }
}

/// ADR-0061 point 3 is about task fields only: a retry cycle with a missing key
/// is a mistake (ADR-0066 point 5).
#[test]
fn a_retry_cycle_with_a_missing_key_is_an_error() {
    let empty = with(Value::from(Context::new([])));
    let cycle = |source| table(source).retry_cycle(ExprId(0), &empty, &mut on(&clock()));
    for source in ["${x.cycle}", "=x.cycle"] {
        assert_eq!(found(cycle(source)), "null", "{source}");
    }
    assert!(cycle("=null").unwrap().value.is_none());
}

#[test]
fn a_priority_of_the_wrong_type_is_an_error() {
    assert_eq!(found(priority("=x", true)), "boolean");
    assert_eq!(found(priority("=x", list(&["1"]))), "list");
    for result in [
        priority("=1.5", 0),
        priority("=x", i64::from(i32::MAX) + 1),
        priority("=x", "high"),
        priority("=x", "2147483648"),
        priority("=x", "1.0"),
        priority("=x", ""),
        priority("high", 0),
    ] {
        match result {
            Err(error @ ExprError::InvalidPriority { .. }) => assert_eq!(
                error.to_string(),
                "the priority is not a whole number from -2147483648 to 2147483647"
            ),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_date_is_a_date_time_or_iso_8601_text() {
    let expected = at("2026-02-01T09:00:00Z");
    for source in [
        "2026-02-01T10:00:00+01:00",
        "=\"2026-02-01T09:00:00Z\"",
        "=date and time(\"2026-02-01T09:00:00Z\")",
        "=date and time(\"2026-02-01T10:00:00@Europe/Berlin\")",
    ] {
        assert_eq!(instant(source, 0).unwrap(), expected, "{source}");
    }
    assert_eq!(
        instant("=now() + duration(\"P1D\")", 0).unwrap(),
        at("2026-01-16T12:00:00Z")
    );
}

/// ADR-0042: a value without an offset or zone is in the default zone.
#[test]
fn a_local_date_is_in_the_default_zone() {
    let berlin = ExprOptions {
        default_zone: "Europe/Berlin".parse().unwrap(),
        ..ExprOptions::default()
    };
    for (source, expected) in [
        ("2026-02-01T10:00:00", "2026-02-01T09:00:00Z"),
        ("2026-02-01", "2026-01-31T23:00:00Z"),
        ("=date(\"2026-07-01\")", "2026-06-30T22:00:00Z"),
        (
            "=date and time(\"2026-02-01T10:00:00\")",
            "2026-02-01T09:00:00Z",
        ),
        // A skipped time moves forward (ADR-0035).
        ("2026-03-29T02:30:00", "2026-03-29T01:30:00Z"),
    ] {
        let result = table_with(source, &berlin).timestamp(ExprId(0), &with(0), &mut on(&clock()));
        assert_eq!(result.unwrap().value, Some(at(expected)), "{source}");
    }
    assert_eq!(
        instant("2026-02-01T10:00:00", 0).unwrap(),
        at("2026-02-01T10:00:00Z")
    );
}

#[test]
fn a_date_of_the_wrong_type_is_an_error() {
    assert_eq!(found(instant("=x", 1_700_000_000)), "number");
    assert_eq!(found(instant("=time(\"10:00:00Z\")", 0)), "time");
    assert_eq!(
        found(instant("=duration(\"P1D\")", 0)),
        "days and time duration"
    );
}

/// The calendar of FEEL ends later than that of a timestamp.
#[test]
fn an_unusable_date_is_an_error_without_the_value() {
    for (source, message) in [
        ("tomorrow", "not a valid date, time or duration"),
        ("2026-02-30", "not a valid date, time or duration"),
        ("10000-01-01", "the date, time or duration is out of range"),
        (
            "9999-12-31T23:59:59Z",
            "the date, time or duration is out of range",
        ),
        (
            "=date(\"9999-12-31\")",
            "the date, time or duration is out of range",
        ),
    ] {
        match instant(source, 0) {
            Err(error @ ExprError::InvalidDate { .. }) => {
                assert_eq!(error.to_string(), message, "{source}");
            }
            other => panic!("{source}: {other:?}"),
        }
    }
    assert_eq!(
        instant("9999-12-30T00:00:00Z", 0).unwrap().to_string(),
        "9999-12-30T00:00:00Z"
    );
}

#[test]
fn date_variables_are_converted() {
    let date: Date = "2026-02-01".parse().unwrap();
    assert_eq!(instant("=x", date).unwrap(), at("2026-02-01T00:00:00Z"));
    let date_time: DateTime = "2026-02-01T10:00:00+01:00".parse().unwrap();
    assert_eq!(
        instant("=x", date_time).unwrap(),
        at("2026-02-01T09:00:00Z")
    );
    assert_eq!(
        instant("=x", "2026-07-01T10:00:00@Europe/Berlin").unwrap(),
        at("2026-07-01T08:00:00Z")
    );
    assert_eq!(
        instant("=x", "1969-12-31T23:59:59.5Z").unwrap(),
        at("1969-12-31T23:59:59.5Z")
    );
}

#[test]
fn a_local_date_follows_the_default_zone_through_offsets_and_overlaps() {
    for (zone, source, expected) in [
        ("+02:00", "2026-02-01T10:00:00", "2026-02-01T08:00:00Z"),
        // A repeated time has the earlier offset (ADR-0035).
        (
            "Europe/Berlin",
            "2026-10-25T02:30:00",
            "2026-10-25T00:30:00Z",
        ),
    ] {
        let options = ExprOptions {
            default_zone: zone.parse().unwrap(),
            ..ExprOptions::default()
        };
        let result = table_with(source, &options).timestamp(ExprId(0), &with(0), &mut on(&clock()));
        assert_eq!(result.unwrap().value, Some(at(expected)), "{source}");
    }
}

/// ADR-0047 point 5.
#[test]
fn dates_from_year_1_to_the_end_of_timestamp_are_accepted() {
    for text in ["0001-01-01T00:00:00Z", "9999-12-30T22:00:00.999999999Z"] {
        assert_eq!(instant("=x", text).unwrap(), at(text));
    }
    for text in [
        "0000-12-31T23:59:59.999999999Z",
        "0001-01-01T00:00:00+01:00",
        "-0001-01-01T00:00:00Z",
        "-9000-01-01",
        "9999-12-30T22:00:01Z",
    ] {
        match instant("=x", text) {
            Err(ExprError::InvalidDate { problem, .. }) => {
                assert_eq!(problem, TemporalError::OutOfRange, "{text}");
            }
            other => panic!("{text}: {other:?}"),
        }
    }
}

/// ADR-0047: forms that are errors for now.
#[test]
fn durations_and_short_forms_are_not_dates() {
    for text in ["P2D", "2026-02-01T10:00", "2026-02-01T10:00:00+0100"] {
        assert!(
            matches!(instant("=x", text), Err(ExprError::InvalidDate { .. })),
            "{text}"
        );
    }
}

struct CountingClock(AtomicUsize);

impl Clock for CountingClock {
    fn now(&self) -> Timestamp {
        self.0.fetch_add(1, Ordering::SeqCst);
        Timestamp::UNIX_EPOCH
    }
}

/// `n` candidate expressions that each warn once and name nobody.
fn empty_entries(n: usize) -> String {
    vec!["=if typo = 1 then [] else []"; n].join(",")
}

fn kinds(warnings: &[Warning]) -> (usize, usize) {
    let truncated = |w: &&Warning| w.kind == WarningKind::Truncated;
    (warnings.len(), warnings.iter().filter(truncated).count())
}

/// NFR-15: the warnings of a field have the limit of one evaluation.
#[test]
fn the_warnings_of_a_field_are_limited() {
    let typed = field(&empty_entries(32), 0).unwrap();
    assert_eq!(kinds(&typed.warnings), (32, 0));
    let typed = field(&empty_entries(40), 0).unwrap();
    assert!(typed.value.is_empty());
    assert_eq!(kinds(&typed.warnings), (33, 1));
    assert_eq!(typed.warnings[32].kind, WarningKind::Truncated);
    // A marker of one expression does not stay in the middle.
    let noisy = format!("=if {} = 1 then [] else []", vec!["typo"; 40].join(" + "));
    for users in [
        format!("{noisy},{}", empty_entries(2)),
        format!("{noisy},{noisy}"),
    ] {
        let typed = field(&users, 0).unwrap();
        assert_eq!(kinds(&typed.warnings), (33, 1));
        assert_eq!(typed.warnings[32].kind, WarningKind::Truncated);
    }
    let error = field(&format!("{},=1", empty_entries(40)), 0).unwrap_err();
    assert_eq!(kinds(error.warnings()), (33, 1));
}

/// NFR-15: more expressions than entries may be listed are not evaluated.
#[test]
fn the_expressions_of_a_field_are_limited() {
    let table = table("=if now() = now() then [] else []");
    let clock = CountingClock(AtomicUsize::new(0));
    let ids = vec![ExprId(0); 256];
    assert!(
        table
            .identifier_list(&ids, &with(0), &mut on(&clock))
            .is_ok()
    );
    assert_eq!(clock.0.load(Ordering::SeqCst), 1);
    let ids = vec![ExprId(0); 257];
    let error = table
        .identifier_list(&ids, &with(0), &mut on(&clock))
        .unwrap_err();
    assert!(matches!(error, ExprError::TooManyEntries { max: 256, .. }));
    assert!(error.warnings().is_empty());
    assert_eq!(clock.0.load(Ordering::SeqCst), 1);
}

/// NFR-15: a text is measured before it is split. Spaces count.
#[test]
fn the_length_of_a_candidate_text_is_limited() {
    let max = 256 * 1025;
    let padded = |len: usize| format!("a{}", " ".repeat(len - 1));
    assert_eq!(candidates("=x", padded(max).as_str()).unwrap(), ["a"]);
    assert!(matches!(
        candidates("=x", padded(max + 1).as_str()),
        Err(ExprError::TooManyEntries { max: 256, .. })
    ));
    let options = ExprOptions {
        max_identifier_len: usize::MAX,
        ..ExprOptions::default()
    };
    let result =
        table_with("a", &options).identifier_list(&[ExprId(0)], &with(0), &mut on(&clock()));
    assert_eq!(result.unwrap().value, ["a"]);
}

#[test]
fn the_clock_is_read_once_per_field() {
    let clock = CountingClock(AtomicUsize::new(0));
    let entry = "=if now() = now() then \"a\" else \"b\"";
    let typed = field_at(&format!("{entry},{entry}"), 0, &clock).unwrap();
    assert_eq!(typed.value, ["a", "a"]);
    assert_eq!(clock.0.load(Ordering::SeqCst), 1);
}

/// A task with one map parameter, whose entries have `keys`.
fn map_model(keys: &[&str]) -> String {
    let entries: String = keys
        .iter()
        .map(|key| format!(r#"<agata:entry key="{}">1</agata:entry>"#, xml(key)))
        .collect();
    let task = format!(
        r#"<bpmn:userTask id="T"><bpmn:extensionElements><agata:inputOutput><agata:inputParameter name="m"><agata:map>{entries}</agata:map></agata:inputParameter></agata:inputOutput></bpmn:extensionElements></bpmn:userTask>"#
    );
    let user_task = format!(
        r#"<bpmn:userTask id="T" agata:assignee="{}"/>"#,
        xml("demo")
    );
    model("demo").replace(&user_task, &task)
}

fn map_keys_with(
    keys: &[&str],
    value: impl Into<Value>,
    options: &ExprOptions,
    clock: &dyn Clock,
) -> Result<Typed<Vec<String>>, MapKeyError> {
    let parsed = parse_bpmn(map_model(keys).as_bytes(), &ParseOptions::default()).expect("valid");
    let process = &parsed.processes[0];
    let task = &process.elements[process.by_id["T"].0 as usize];
    let MappingValue::Map(entries) = &task.io.inputs[0].value else {
        panic!("{:?}", task.io);
    };
    assert_eq!(keys.len(), entries.len());
    let (table, _) = compile_expressions(process, options);
    table.map_keys(entries, &with(value), &mut Evaluation::new(clock, options))
}

fn map_keys(keys: &[&str], value: impl Into<Value>) -> Result<Vec<String>, ExprError> {
    map_keys_with(keys, value, &ExprOptions::default(), &clock())
        .map(|typed| typed.value)
        .map_err(|error| error.error)
}

/// ENG-13, #77: the keys keep their order and their white space.
#[test]
fn map_keys_are_evaluated() {
    let keys = ["${x}", "=x + \"2\"", "k-${x}", " lit ", " ${x} ", r"\${x}"];
    assert_eq!(
        map_keys(&keys, "a").unwrap(),
        ["a", "a2", "k-a", " lit ", " a ", "${x}"]
    );
    assert_eq!(map_keys(&["${x}"], " a ").unwrap(), [" a "]);
    assert_eq!(map_keys(&["k-${x}"], 5).unwrap(), ["k-5"]);
    assert_eq!(map_keys(&[], 0).unwrap(), Vec::<String>::new());
}

/// In Camunda 7, `null` fails too, but a number stays a number as a key.
#[test]
fn a_map_key_must_be_a_string() {
    let date = Value::from("2026-01-15".parse::<Date>().unwrap());
    for source in ["${x}", "#{x}", "=x"] {
        assert_eq!(found(map_keys(&[source], Value::Null)), "null");
        assert_eq!(found(map_keys(&[source], 1)), "number");
        assert_eq!(found(map_keys(&[source], true)), "boolean");
        assert_eq!(found(map_keys(&[source], list(&["a"]))), "list");
        assert_eq!(found(map_keys(&[source], date.clone())), "date");
    }
    assert!(matches!(
        map_keys(&["a", "${typo}"], 0),
        Err(ExprError::UnknownVariable(_))
    ));
    let error = map_keys(&["=typo"], 0).unwrap_err();
    assert_eq!(error.warnings()[0].kind, WarningKind::UnknownVariable);
}

/// NFR-15: only the length limit of the engine is new to a literal key.
#[test]
fn literal_and_evaluated_map_keys_follow_one_rule() {
    let long = "a".repeat(1025);
    let longest = "a".repeat(1024);
    let padded = format!("{longest} ");
    for text in [
        "a",
        " a ",
        "",
        " ",
        "\na",
        "a\n",
        "a\u{202E}b",
        "a\u{200B}",
        &long,
        &longest,
        &padded,
    ] {
        let literal = parse_bpmn(map_model(&[text]).as_bytes(), &ParseOptions::default()).is_ok();
        let evaluated = map_keys(&["=x"], text).is_ok();
        assert_eq!(literal, evaluated, "{}", text.escape_unicode());
    }
    assert_eq!(problem(map_keys(&["=x"], " ")), IdentifierError::Empty);
    let options = ExprOptions {
        max_identifier_len: 3,
        ..ExprOptions::default()
    };
    for source in ["abcd", "=\"abcd\""] {
        let result = map_keys_with(&[source], 0, &options, &clock());
        let result = result.map_err(|error| error.error);
        assert_eq!(problem(result), IdentifierError::TooLong { max: 3 });
    }
}

/// Camunda 7 silently drops one of the entries.
#[test]
fn map_keys_that_become_equal_are_an_error() {
    for keys in [["a", "${x}"], ["${x}", "a"], ["${x}", "=x"], ["=x", "= x"]] {
        let error = map_keys(&keys, "a").unwrap_err();
        assert!(matches!(error, ExprError::DuplicateKey { .. }), "{error:?}");
        assert_eq!(error.to_string(), "the map has the same key twice");
    }
    assert_eq!(map_keys(&["a", "${x}"], "A").unwrap(), ["a", "A"]);
    let error = map_keys(&["a", "=if typo = 1 then \"b\" else \"a\""], 0).unwrap_err();
    assert_eq!(error.warnings()[0].kind, WarningKind::UnknownVariable);
}

#[test]
fn the_keys_of_a_map_share_the_clock_and_the_warnings() {
    let clock = CountingClock(AtomicUsize::new(0));
    let keys: Vec<_> = (0..60)
        .map(|i| format!("=if typo = now() then \"\" else \"{i}\""))
        .collect();
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    let typed = map_keys_with(&keys, 0, &ExprOptions::default(), &clock).unwrap();
    assert_eq!(typed.value.len(), 60);
    assert_eq!(clock.0.load(Ordering::SeqCst), 1);
    assert_eq!(typed.warnings.len(), agata_feel::MAX_WARNINGS + 1);
    assert_eq!(typed.warnings.last().unwrap().kind, WarningKind::Truncated);
}

#[test]
fn an_error_of_map_keys_names_the_entry() {
    let run =
        |keys: &[&str]| map_keys_with(keys, "a", &ExprOptions::default(), &clock()).unwrap_err();
    // The third expression is not evaluated after the duplicate.
    let error = run(&["b", "a", "=x", "=1"]);
    assert_eq!(error.index, 2);
    assert!(matches!(error.error, ExprError::DuplicateKey { .. }));
    assert_eq!(
        error.to_string(),
        "entry 3 of the map: the map has the same key twice"
    );
    for key in ["=1", "=\"\"", "${typo}"] {
        assert_eq!(run(&["b", key, "=2"]).index, 1, "{key}");
    }
}

/// NFR-15, ADR-0059: their number is not limited, but their steps are.
#[test]
fn the_keys_of_a_map_share_one_budget() {
    let keys: Vec<_> = (0..500).map(|i| format!("=\"{i}\"")).collect();
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    let run = |max_command_steps: u64| {
        let options = ExprOptions {
            max_command_steps,
            ..ExprOptions::default()
        };
        map_keys_with(&keys, 0, &options, &clock())
    };
    assert_eq!(run(500).unwrap().value.len(), 500);
    let error = run(499).unwrap_err();
    assert_eq!(error.index, 499);
    assert!(matches!(
        error.error,
        ExprError::Limit(LimitExceeded::Budget)
    ));
}

/// NFR-15: literal keys count as well.
#[test]
fn the_keys_of_a_map_are_limited_in_size() {
    let keys = ["ab", "=\"cd\"", "ef"];
    let run = |max_variable_size: usize| {
        let options = ExprOptions {
            max_variable_size,
            ..ExprOptions::default()
        };
        map_keys_with(&keys, 0, &options, &clock())
    };
    assert_eq!(run(6).unwrap().value, ["ab", "cd", "ef"]);
    let error = run(5).unwrap_err();
    assert_eq!(error.index, 2);
    assert!(matches!(
        error.error,
        ExprError::KeysTooLarge { max: 5, .. }
    ));
    assert_eq!(run(3).unwrap_err().index, 1);
}

/// NFR-15: a text is paid for before it is trimmed, split or parsed.
#[test]
fn converting_a_long_text_takes_steps() {
    let long = |text: &str| with(format!("{}{text}", " ".repeat(64 * 1000)).as_str());
    let clock = clock();
    let kinds: [(&str, Convert); 4] = [
        ("name", |t, v, e| t.identifier(ExprId(0), v, e).map(drop)),
        ("name", |t, v, e| {
            t.identifier_list(&[ExprId(0)], v, e).map(drop)
        }),
        ("7", |t, v, e| t.priority(ExprId(0), v, e).map(drop)),
        ("2026-01-15", |t, v, e| {
            t.timestamp(ExprId(0), v, e).map(drop)
        }),
    ];
    for source in ["=x", "${x}"] {
        let table = table(source);
        for (i, (text, convert)) in kinds.iter().enumerate() {
            let run = |variables: &Context, steps: u64| {
                let mut evaluation = on(&clock);
                evaluation.budget = StepBudget::new(steps);
                let result = convert(&table, variables, &mut evaluation);
                (result, steps - evaluation.budget.left())
            };
            let (result, short) = run(&with(*text), 100);
            assert!(result.is_ok(), "{source} {i}: {result:?}");
            assert!(short <= 2, "{source} {i}: {short}");
            let (result, used) = run(&long(text), 100_000);
            assert!(result.is_ok(), "{source} {i}: {result:?}");
            assert!(used >= 1000, "{source} {i}: {used}");
            let (result, used) = run(&long(text), 1000);
            let budget = matches!(result, Err(ExprError::Limit(LimitExceeded::Budget)));
            assert!(budget, "{source} {i}: {result:?}");
            assert_eq!(used, 1000);
        }
    }
}

type Convert = fn(&CompiledExpressions, &Context, &mut Evaluation<'_>) -> Result<(), ExprError>;

#[test]
fn the_texts_of_a_list_field_share_the_budget() {
    let padded = format!("a{}", " ".repeat(20_000));
    let clock = clock();
    let table = table("=x");
    let items = Value::List(List::new(vec![Value::from(padded.as_str()); 256]));
    for (ids, value) in [
        (vec![ExprId(0); 256], Value::from(padded.as_str())),
        (vec![ExprId(0)], items),
    ] {
        let mut evaluation = on(&clock);
        let result = table.identifier_list(&ids, &with(value.clone()), &mut evaluation);
        assert_eq!(result.unwrap().value.len(), 256);
        evaluation.budget = StepBudget::new(10_000);
        let result = table.identifier_list(&ids, &with(value), &mut evaluation);
        assert!(matches!(
            result,
            Err(ExprError::Limit(LimitExceeded::Budget))
        ));
        assert_eq!(evaluation.budget.left(), 0);
    }
}

/// An evaluation without a result has no warnings of the ones before it.
#[test]
fn the_warnings_before_a_failed_evaluation_are_not_kept() {
    let warns = "=if typo = 1 then \"b\" else \"a\"";
    let error = map_keys(&[warns, "${f()}"], 0).unwrap_err();
    assert!(matches!(error, ExprError::NotTranslated));
    assert!(error.warnings().is_empty());
    let table = {
        let model = model("demo").replace("agata:assignee", "agata:candidateUsers");
        let model = model.replace(&xml("demo"), &xml(&format!("{warns},${{f()}}")));
        let parsed = parse_bpmn(model.as_bytes(), &ParseOptions::default()).expect("valid");
        compile_expressions(&parsed.processes[0], &ExprOptions::default()).0
    };
    let result = table.identifier_list(&[ExprId(0), ExprId(1)], &with(0), &mut on(&clock()));
    assert!(result.unwrap_err().warnings().is_empty());
}
