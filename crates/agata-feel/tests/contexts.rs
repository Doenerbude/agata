//! The context functions and `is` (DMN-2).

use agata_feel::{
    Context, DefaultZone, EvalContext, Evaluated, LimitExceeded, Limits, Names, Now, Value,
    WarningKind, compile,
};

fn evaluate(
    source: &str,
    variables: &Context,
    limits: &Limits,
) -> Result<Evaluated, LimitExceeded> {
    let now = Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap();
    compile(source, &Names::default(), limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span))
        .evaluate(&EvalContext {
            variables,
            limits,
            now: &now,
        })
}

fn run_with(source: &str, variables: &Context) -> Evaluated {
    evaluate(source, variables, &Limits::default()).unwrap()
}

/// Each source has the value of its expected expression, without warnings.
#[track_caller]
fn gives(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let result = run_with(source, &Context::new([]));
        let expected = run_with(expected, &Context::new([])).value;
        assert_eq!(result.value, expected, "{source}");
        assert_eq!(result.warnings, [], "{source}");
    }
}

/// Each source is `null` with one warning of this kind.
#[track_caller]
fn warns(kind: WarningKind, sources: &[&str]) {
    for source in sources {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        let kinds: Vec<_> = result.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, [kind], "{source}");
    }
}

#[test]
fn get_value() {
    gives(&[
        (r#"get value({a: 1}, "a")"#, "1"),
        (r#"get value({a: null}, "a")"#, "null"),
        (r#"get value({"a b": {c: 1}}, "a b")"#, "{c: 1}"),
        (r#"get value(m: {a: 1}, key: "a")"#, "1"),
        (r#"get value(key: "a", m: {a: 1})"#, "1"),
    ]);
    warns(
        WarningKind::UnknownKey,
        &[r#"get value({a: 1}, "b")"#, r#"get value({}, "")"#],
    );
    warns(
        WarningKind::TypeMismatch,
        &[
            r#"get value(null, "a")"#,
            "get value({a: 1}, null)",
            "get value({a: 1}, 1)",
            r#"get value([{a: 1}], "a")"#,
        ],
    );
}

#[test]
fn get_entries() {
    gives(&[
        (
            "get entries({b: 1, a: [2]})",
            r#"[{key: "b", value: 1}, {key: "a", value: [2]}]"#,
        ),
        ("get entries({})", "[]"),
        ("get entries(m: {a: null})", r#"[{key: "a", value: null}]"#),
        (r#"get entries({a: 1, b: 2})[key = "b"].value"#, "[2]"),
        ("context(get entries({a: 1, b: 2}))", "{a: 1, b: 2}"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &["get entries(null)", "get entries([])", "get entries(1)"],
    );
}

#[test]
fn context_from_entries() {
    gives(&[
        (
            r#"context([{key: "a", value: 1}, {key: "b", value: null}])"#,
            "{a: 1, b: null}",
        ),
        (r#"context({key: "a", value: 1})"#, "{a: 1}"),
        (r#"context(entries: [{key: "a", value: 1}])"#, "{a: 1}"),
        // Other entries do not matter.
        (r#"context([{key: "a", value: 1, note: 2}])"#, "{a: 1}"),
        ("context([])", "{}"),
    ]);
    warns(
        WarningKind::NoResult,
        &[r#"context([{key: "a", value: 1}, {key: "a", value: 1}])"#],
    );
    warns(
        WarningKind::TypeMismatch,
        &[
            "context(null)",
            "context([null])",
            "context([1])",
            "context([{value: 1}])",
            r#"context([{key: "a"}])"#,
            "context([{key: null, value: 1}])",
            "context([{key: 1, value: 1}])",
        ],
    );
}

#[test]
fn context_put_one_key() {
    gives(&[
        (r#"context put({a: 1}, "b", 2)"#, "{a: 1, b: 2}"),
        (r#"context put({a: 1}, "a", null)"#, "{a: null}"),
        (r#"context put({}, "a b", {})"#, r#"{"a b": {}}"#),
        (
            r#"context put(value: 2, key: "b", context: {a: 1})"#,
            "{a: 1, b: 2}",
        ),
        // A changed entry keeps its place, a new one is the last.
        (
            r#"string(context put(context put({a: 1, b: 2}, "a", 3), "c", 4))"#,
            r#"string({a: 3, b: 2, c: 4})"#,
        ),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            r#"context put(null, "a", 1)"#,
            "context put({}, null, 1)",
            "context put({}, 1, 1)",
        ],
    );
}

#[test]
fn context_put_a_path_of_keys() {
    gives(&[
        (r#"context put({a: 1}, ["b"], 2)"#, "{a: 1, b: 2}"),
        (
            r#"context put({a: {b: {c: 1, d: 2}}, e: 3}, ["a", "b", "c"], 9)"#,
            "{a: {b: {c: 9, d: 2}}, e: 3}",
        ),
        // `=` ignores the order of the entries, the text does not.
        (
            r#"string(context put({a: {b: 1, c: 2}, d: 3}, ["a", "b"], 9))"#,
            "string({a: {b: 9, c: 2}, d: 3})",
        ),
        (
            r#"string(context put({a: {b: 1}, d: 3}, ["a", "c"], 9))"#,
            "string({a: {b: 1, c: 9}, d: 3})",
        ),
        (r#"context put({a: {}}, ["a", "b"], 1)"#, "{a: {b: 1}}"),
        (
            r#"context put(context: {a: {}}, keys: ["a", "b"], value: 1)"#,
            "{a: {b: 1}}",
        ),
    ]);
    warns(WarningKind::NoResult, &["context put({}, [], 1)"]);
    warns(
        WarningKind::UnknownKey,
        &[r#"context put({a: 1}, ["b", "c"], 1)"#],
    );
    warns(
        WarningKind::TypeMismatch,
        &[
            r#"context put({a: 1}, ["a", "b"], 1)"#,
            r#"context put({a: null}, ["a", "b"], 1)"#,
            r#"context put({a: {}}, ["a", null], 1)"#,
            r#"context put({a: {}}, [1, "a"], 1)"#,
        ],
    );
}

#[test]
fn context_merge() {
    gives(&[
        ("context merge([{a: 1}, {b: 2}])", "{a: 1, b: 2}"),
        (
            "string(context merge([{a: 1, b: 1}, {c: 3, a: 2}]))",
            "string({a: 2, b: 1, c: 3})",
        ),
        ("context merge([{a: {b: 1}}, {a: {c: 1}}])", "{a: {c: 1}}"),
        ("context merge({a: 1})", "{a: 1}"),
        ("context merge(contexts: [{a: 1}, {}])", "{a: 1}"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            "context merge(null)",
            "context merge([{a: 1}, null])",
            "context merge([1])",
        ],
    );
}

#[test]
fn is_compares_without_conversion() {
    let same = [
        "null",
        "1",
        r#""a""#,
        "true",
        r#"@"2026-12-22""#,
        r#"@"10:00:00+01:00""#,
        r#"@"2026-12-22T10:00:00@Europe/Berlin""#,
        r#"@"P1D""#,
        r#"@"P1Y""#,
        r#"[1, @"10:00:00"]"#,
        "{a: [null], b: 2}",
        "[1..2)",
    ];
    for (i, a) in same.iter().enumerate() {
        for (j, b) in same.iter().enumerate() {
            let expected = if i == j { "true" } else { "false" };
            gives(&[(&format!("is({a}, {b})"), expected)]);
        }
    }
    gives(&[
        ("is(1, 1.0)", "true"),
        ("is(value1: 1, value2: 2)", "false"),
        ("is({a: 1, b: 2}, {b: 2, a: 1})", "true"),
        (r#"is(@"10:00:00Z", @"10:00:00+00:00")"#, "true"),
        (r#"is(@"P1D", @"PT24H")"#, "true"),
        // The same instant, but not the same value.
        (r#"is(@"10:00:00Z", @"11:00:00+01:00")"#, "false"),
        (
            r#"is(@"2026-12-22T10:00:00Z", @"2026-12-22T11:00:00+01:00")"#,
            "false",
        ),
        // `=` cannot decide these.
        (r#"is(@"10:00:00Z", @"10:00:00")"#, "false"),
        (r#"is([@"10:00:00Z"], [@"10:00:00"])"#, "false"),
        (r#"is({a: 1}, {a: "1"})"#, "false"),
        ("is([1..2], [1..2))", "false"),
        ("is((< 1), (< 1))", "true"),
    ]);
}
