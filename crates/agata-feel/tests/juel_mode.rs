//! The JUEL mode of the evaluator (ADR-0053), with FEEL text as the translator
//! writes it. `juel.rs` tests the way from JUEL to the result.

use agata_feel::juel::{self, EvalError};
use agata_feel::{
    Context, DefaultZone, EvalContext, Evaluated, LimitExceeded, Limits, List, Names, Now, Value,
    Warning, WarningKind, compile,
};

fn variables() -> Context {
    let date = Context::new([("due".into(), run_feel("@\"2026-07-01T10:00:00\""))]);
    Context::new([
        ("none".into(), Value::Null),
        ("five".into(), 5.into()),
        ("text".into(), "secret".into()),
        ("list".into(), List::new([1.into(), 2.into()]).into()),
        ("empty".into(), List::new([]).into()),
        ("map".into(), date.into()),
    ])
}

fn evaluate(source: &str, limits: &Limits) -> Result<Evaluated, EvalError> {
    let expr = compile(source, &Names::default(), limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span));
    juel::Expr::new(expr).evaluate(&EvalContext {
        variables: &variables(),
        limits,
        now: &now(),
    })
}

fn now() -> Now {
    Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap()
}

/// The value in plain FEEL.
fn run_feel(source: &str) -> Value {
    let limits = Limits::default();
    compile(source, &Names::default(), &limits)
        .unwrap()
        .evaluate(&EvalContext {
            variables: &Context::new([]),
            limits: &limits,
            now: &now(),
        })
        .unwrap()
        .value
}

#[track_caller]
fn gives(expected: &str, sources: &[&str]) {
    for source in sources {
        let result = evaluate(source, &Limits::default());
        let value = result.unwrap_or_else(|e| panic!("{source}: {e}")).value;
        assert_eq!(value, run_feel(expected), "{source}");
    }
}

fn failure(source: &str) -> Warning {
    match evaluate(source, &Limits::default()) {
        Err(EvalError::Failed(why)) => *why,
        other => panic!("{source}: {other:?}"),
    }
}

#[track_caller]
fn fails(kind: WarningKind, sources: &[&str]) {
    for source in sources {
        let why = failure(source);
        assert_eq!(why.kind, kind, "{source}: {why:?}");
        assert!(source.get(why.span.clone()).is_some(), "{source}: {why:?}");
        assert!(!why.message.contains("secret"), "{source}: {why:?}");
    }
}

#[test]
fn null_in_comparisons() {
    gives(
        "false",
        &[
            "none < 1",
            "none > 1",
            "none <= 1",
            "1 >= none",
            "none < text",
            "list > none",
            "none < none",
            "none > none",
            "none = 5",
            "none != none",
        ],
    );
    gives("true", &["none <= none", "none >= none", "none = none"]);
}

#[test]
fn null_counts_as_false() {
    gives(
        "false",
        &[
            "none and true",
            "true and none",
            "none or false",
            "none and typo",
        ],
    );
    gives("true", &["not(none)", "none or true"]);
    gives("2", &["if none then 1 else 2"]);
    let result = evaluate("if none then 1 else 2", &Limits::default()).unwrap();
    assert_eq!(result.warnings, []);
}

#[test]
fn null_counts_as_zero() {
    gives(
        "0",
        &[
            "none + none",
            "none - none",
            "none * none",
            "none / none",
            "-none",
            "none * 3",
            "3 * none",
            "none / 3",
        ],
    );
    gives("3", &["none + 3", "3 + none", "3 - none"]);
    gives("-3", &["none - 3"]);
}

#[test]
fn null_in_paths_and_positions() {
    gives(
        "null",
        &[
            "none.a",
            "none[1]",
            "get value(none, \"a\")",
            "map.a",
            "map.a.b",
            "get value(map, \"a\")",
            "list[3]",
            "empty[1]",
            "string(none)",
        ],
    );
    gives("\"\"", &["string join([string(none)])"]);
}

/// The engine tells them apart from other warnings by their kind (ADR-0061).
#[test]
fn a_missing_key_or_position_has_a_kind_of_its_own() {
    for source in [
        "map.a",
        "map.a.b",
        "get value(map, \"a\")",
        "list[3]",
        "empty[1]",
    ] {
        let warnings = evaluate(source, &Limits::default()).unwrap().warnings;
        let kinds: Vec<_> = warnings.iter().map(|warning| warning.kind).collect();
        assert_eq!(kinds, [WarningKind::UnknownKey], "{source}");
    }
}

/// They are errors at once and never become `null` first.
#[test]
fn operations_without_a_result_are_errors() {
    fails(
        WarningKind::NoResult,
        &[
            "five / 0",
            "five / 0 != 1",
            "five / none",
            "none / 0",
            "five / 0 = 1 and false",
        ],
    );
    fails(
        WarningKind::TypeMismatch,
        &[
            "text > 1",
            "text = 1",
            "text != 1",
            "text + 1",
            "text + text",
            "none + text",
            "map.due - map.due",
            "map.due < now()",
            "-text",
            "-duration(\"P1D\")",
            "not(text)",
            "if five then 1 else 2",
            "five.a",
            "list.a",
            "text[1]",
            "map[1]",
            "map.due.year",
            "get value(five, \"a\")",
            "get value(list, \"a\")",
            "string join([five])",
            "(text > 1) = null",
        ],
    );
    fails(
        WarningKind::UnknownVariable,
        &["typo", "typo != 1", "typo.a", "none or typo"],
    );
}

/// An operand that is no boolean leaves the result open.
#[test]
fn logic_with_an_operand_that_is_no_boolean() {
    gives("false", &["text and false", "five and none"]);
    gives("true", &["text or true"]);
    fails(
        WarningKind::TypeMismatch,
        &[
            "text and true",
            "true and text",
            "text or false",
            "none or five",
        ],
    );
}

#[test]
fn errors_name_the_operator_and_the_kinds() {
    for (source, message, part) in [
        (
            "1 = 1 and text > 1",
            "`>`: cannot compare a string with a number",
            "text > 1",
        ),
        (
            "true and text",
            "`and`: expected a boolean, found a string",
            "text",
        ),
        (
            "not(five)",
            "`not`: expected a boolean, found a number",
            "five",
        ),
        (
            "text * 2",
            "`*` does not accept a string and a number",
            "text * 2",
        ),
        ("text[1]", "a position needs a list, found a string", "1"),
    ] {
        let why = failure(source);
        assert_eq!(why.message, message, "{source}");
        assert_eq!(&source[why.span], part, "{source}");
    }
}

#[test]
fn empty_values() {
    let test = |x: &str| format!("{x} in [null, \"\", [], {{}}]");
    for x in ["none", "\"\"", "empty", "{}"] {
        gives("true", &[&test(x)]);
    }
    for x in [
        "0", "five", "false", "text", "list", "map", "map.due", "[null]",
    ] {
        gives("false", &[&test(x)]);
    }
}

/// The limits and prices are those of plain FEEL.
#[test]
fn limits_stop_the_evaluation() {
    for source in [
        "none + 1 * 2",
        "none < 1",
        "list[1]",
        "none and true",
        "map.a",
    ] {
        let steps = |max_steps| Limits {
            max_steps,
            ..Limits::default()
        };
        let needed = (0..100)
            .find(|max| evaluate(source, &steps(*max)).is_ok())
            .unwrap();
        assert!(needed > 1, "{source}");
        let stopped = evaluate(source, &steps(needed - 1));
        assert_eq!(
            stopped,
            Err(EvalError::Limit(LimitExceeded::Steps)),
            "{source}"
        );
    }
}
