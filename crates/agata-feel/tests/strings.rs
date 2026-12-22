//! The built-in string functions (DMN 1.3 §10.3.4, DMN-2) and their limits
//! (NFR-15, ADR-0037).

use agata_feel::{
    CompileErrorKind, Context, DefaultZone, EvalContext, Evaluated, LimitExceeded, Limits, List,
    Names, Now, Value, WarningKind, compile,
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
fn string_length_counts_characters() {
    gives(&[
        (r#"string length("")"#, "0"),
        (r#"string length("abc")"#, "3"),
        (r#"string length("äöü€🐎")"#, "5"),
        (r#"string length(string: "ab")"#, "2"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &["string length(null)", "string length(1)"],
    );
}

#[test]
fn substring_counts_characters_from_one() {
    gives(&[
        (r#"substring("foobar", 3)"#, r#""obar""#),
        (r#"substring("foobar", 3, 3)"#, r#""oba""#),
        (r#"substring("foobar", -2, 1)"#, r#""a""#),
        (r#"substring("a€🐎b", 2, 2)"#, r#""€🐎""#),
        (r#"substring("a€🐎b", -2)"#, r#""🐎b""#),
        (r#"substring("abc", 2.9, 1.9)"#, r#""b""#),
        (r#"substring("abc", 4)"#, r#""""#),
        (r#"substring("abc", 2, 100)"#, r#""bc""#),
        (r#"substring("abc", 2, 0)"#, r#""""#),
        (r#"substring("abc", -10, 2)"#, r#""ab""#),
        (r#"substring("abc", -1.5)"#, r#""c""#),
        (r#"substring("abc", 10 ** 30)"#, r#""""#),
        (r#"substring("abc", 10 ** 100)"#, r#""""#),
        (r#"substring("abc", -(10 ** 100), 2)"#, r#""ab""#),
        (r#"substring("abc", 2, 10 ** 100)"#, r#""bc""#),
        (r#"substring("", 1)"#, r#""""#),
        (
            r#"substring(length: 1, start position: 2, string: "abc")"#,
            r#""b""#,
        ),
    ]);
    warns(
        WarningKind::NoResult,
        &[
            r#"substring("abc", 0)"#,
            r#"substring("abc", 1, -1)"#,
            r#"substring("abc", -0.5)"#,
            r#"substring("abc", 1, -0.5)"#,
            r#"substring("abc", 1, -(10 ** 100))"#,
        ],
    );
    warns(
        WarningKind::TypeMismatch,
        &[
            "substring(null, 1)",
            r#"substring("abc", "1")"#,
            r#"substring("abc", 1, null)"#,
        ],
    );
}

#[test]
fn substring_before_and_after() {
    gives(&[
        (r#"substring before("foobar", "bar")"#, r#""foo""#),
        (r#"substring before("foobar", "xyz")"#, r#""""#),
        (r#"substring before("foobar", "")"#, r#""""#),
        (r#"substring before("a🐎b€b", "b")"#, r#""a🐎""#),
        (r#"substring after("foobar", "foo")"#, r#""bar""#),
        (r#"substring after("foobar", "xyz")"#, r#""""#),
        (r#"substring after("foobar", "")"#, r#""foobar""#),
        (r#"substring after("a🐎b€b", "b")"#, r#""€b""#),
        (r#"substring after(match: "a", string: "bab")"#, r#""b""#),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            r#"substring before(null, "a")"#,
            r#"substring after("a", 1)"#,
        ],
    );
}

#[test]
fn upper_and_lower_case() {
    gives(&[
        (r#"upper case("aBc4 ä")"#, r#""ABC4 Ä""#),
        (r#"upper case("straße")"#, r#""STRASSE""#),
        (r#"lower case("ABC4 Ä")"#, r#""abc4 ä""#),
        (r#"upper case(string: "a")"#, r#""A""#),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &["upper case(null)", "lower case(true)"],
    );
}

#[test]
fn contains_starts_with_and_ends_with() {
    gives(&[
        (r#"contains("foobar", "ob")"#, "true"),
        (r#"contains("foobar", "x")"#, "false"),
        (r#"contains("", "")"#, "true"),
        (r#"starts with("🐎ab", "🐎a")"#, "true"),
        (r#"starts with("ab", "b")"#, "false"),
        (r#"ends with("ab€", "b€")"#, "true"),
        (r#"ends with("ab", "a")"#, "false"),
        (r#"contains(match: "a", string: "ba")"#, "true"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            r#"contains(null, "a")"#,
            r#"starts with("a", null)"#,
            r#"ends with(1, "1")"#,
        ],
    );
}

#[test]
fn string_join_ignores_null_entries() {
    gives(&[
        (r#"string join(["a", "b", "c"])"#, r#""abc""#),
        (r#"string join(["a", "b"], ", ")"#, r#""a, b""#),
        (r#"string join(["a", null, "b"], "-")"#, r#""a-b""#),
        (r#"string join([null, "b", null], "-")"#, r#""b""#),
        (r#"string join(["", ""], "-")"#, r#""-""#),
        (r#"string join([], "-")"#, r#""""#),
        (r#"string join(["a", "b"], null)"#, r#""ab""#),
        (r#"string join("a", "-")"#, r#""a""#),
        (r#"string join(["a", "b"], "-", "<", ">")"#, r#""<a-b>""#),
        (r#"string join([], "-", "<", ">")"#, r#""<>""#),
        (r#"string join(["a", "b"], null, null, null)"#, r#""ab""#),
        (
            r#"string join(suffix: ">", prefix: "<", delimiter: "+", list: ["a", "b"])"#,
            r#""<a+b>""#,
        ),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            "string join(null)",
            r#"string join(["a", 1])"#,
            r#"string join(["a"], 1)"#,
            r#"string join(["a"], "", 1, "")"#,
            "string join(1)",
        ],
    );
    let e = compile(
        r#"string join([], "", "")"#,
        &Names::default(),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(e.kind, CompileErrorKind::WrongArguments);
}

#[track_caller]
fn text_of(source: &str, expected: &str) {
    let result = run_with(&format!("string({source})"), &Context::new([]));
    assert_eq!(result.value, Value::from(expected), "{source}");
    assert_eq!(result.warnings, [], "{source}");
}

#[test]
fn string_of_scalars() {
    gives(&[("string(null)", "null")]);
    text_of(r#""a\"b""#, r#"a"b"#);
    text_of("1.50", "1.5");
    text_of("-10 ** 3", "-1000");
    text_of("1 / 4", "0.25");
    text_of("true", "true");
    text_of(r#"date("2026-01-02")"#, "2026-01-02");
    text_of(r#"time("10:20:30+01:00")"#, "10:20:30+01:00");
    text_of(
        r#"date and time("2026-01-02T10:20:30@Europe/Berlin")"#,
        "2026-01-02T10:20:30@Europe/Berlin",
    );
    text_of(r#"duration("P1DT2H")"#, "P1DT2H");
    text_of(r#"duration("P14M")"#, "P1Y2M");
    gives(&[(r#"string(from: 1)"#, r#""1""#)]);
}

#[test]
fn string_of_lists_contexts_and_ranges_is_a_feel_literal() {
    text_of("[]", "[]");
    text_of(
        r#"[1, "a", null, true, [date("2026-01-02")]]"#,
        r#"[1, "a", null, true, [@"2026-01-02"]]"#,
    );
    text_of("{}", "{}");
    text_of(
        r#"{a: 1, "b c": {d: "e"}}"#,
        r#"{"a": 1, "b c": {"d": "e"}}"#,
    );
    text_of("[1..10)", "[1..10)");
    text_of(r#"("a".."b"]"#, r#"("a".."b"]"#);
    for source in [
        r#"["q\"uote", "back\\slash", "a\nb\tc\rd", "🐎"]"#,
        "(< 5)",
        "(<= 5)",
        "(> 5)",
        r#"(>= @"2026-01-02")"#,
        "[null..5]",
        r#"{"a\"b": -1.5, "": [duration("-P1D"), duration("P1M"), time("10:00:00Z")]}"#,
    ] {
        let value = run_with(source, &Context::new([])).value;
        let text = run_with(&format!("string({source})"), &Context::new([])).value;
        let Value::String(text) = text else {
            panic!("{source}: {text:?}");
        };
        assert_eq!(run_with(&text, &Context::new([])).value, value, "{text}");
    }
}

fn text(c: char, count: usize) -> Value {
    Value::from(c.to_string().repeat(count).as_str())
}

/// Every function pays for the characters it touches, before it works.
#[test]
fn every_string_function_pays_for_its_characters() {
    let variables = Context::new([
        ("s".into(), text('a', 10_000)),
        ("l".into(), List::new([text('a', 10_000)]).into()),
    ]);
    let limits = Limits {
        max_steps: 5_000,
        ..Limits::default()
    };
    for source in [
        "string length(s)",
        "substring(s, 1, 1)",
        r#"substring before(s, "a")"#,
        r#"substring after("a", s)"#,
        "upper case(s)",
        "lower case(s)",
        r#"contains(s, "a")"#,
        r#"starts with("a", s)"#,
        r#"ends with(s, "a")"#,
        "string join(l)",
        r#"string join(["a"], "", s, "")"#,
        "string(l)",
        "date(s)",
        "time(s)",
        "date and time(s)",
        "duration(s)",
    ] {
        assert_eq!(
            evaluate(source, &variables, &limits).map(|e| e.value),
            Err(LimitExceeded::Steps),
            "{source}"
        );
    }
}

/// Results that would be too large are not built.
#[test]
fn large_results_stop_at_the_weight_limit() {
    // Shared parts count every time: a small value with a huge text.
    let mut shared = Value::from(1);
    for _ in 0..60 {
        shared = List::new([shared.clone(), shared]).into();
    }
    let mut words = Value::from("abcdefgh");
    for _ in 0..60 {
        words = List::new([words]).into();
    }
    let many = List::new(vec![text('a', 100); 100]);
    let variables = Context::new([
        ("shared".into(), shared),
        ("many".into(), many.into()),
        ("s".into(), text('a', 600)),
        ("sharp".into(), text('ŉ', 400)),
        ("long".into(), text('a', 1_500)),
    ]);
    let limits = Limits {
        max_value_weight: 1_000,
        ..Limits::default()
    };
    for source in [
        "string(shared)",
        "string(many)",
        "string join(many)",
        r#"string join(["a", "b", "c"], s)"#,
        r#"string join(["a"], "", s, s)"#,
        "substring(long, 1)",
        r#"substring before(long + "b", "b")"#,
        r#"substring after(long, "a")"#,
        "upper case(sharp)",
    ] {
        assert_eq!(
            evaluate(source, &variables, &limits).map(|e| e.value),
            Err(LimitExceeded::ValueWeight),
            "{source}"
        );
    }
}

/// `string` recurses no deeper than a value may be nested.
#[test]
fn string_of_the_deepest_value_fits_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let limits = Limits::default();
            let mut value = Value::from(1);
            for _ in 0..limits.max_value_depth {
                value = List::new([value]).into();
            }
            let variables = Context::new([("v".into(), value.clone())]);
            let result = run_with("string length(string(v))", &variables);
            assert_eq!(result.value, Value::from(257));
            let deeper = Context::new([("v".into(), List::new([value]).into())]);
            assert_eq!(
                evaluate("string(v)", &deeper, &limits).map(|e| e.value),
                Err(LimitExceeded::ValueDepth)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The second occurrence of a repeated hour has its offset in the text, as the
/// zone name alone reads as the first one.
#[test]
fn string_of_a_repeated_hour_reads_back_as_the_same_instant() {
    let first = r#"@"2026-10-25T02:30:00@Europe/Berlin""#;
    let second = format!(r#"({first} + @"PT1H")"#);
    text_of(first, "2026-10-25T02:30:00@Europe/Berlin");
    text_of(&second, "2026-10-25T02:30:00+01:00");
    gives(&[
        (
            &format!("date and time(string({second})) = {second}"),
            "true",
        ),
        (
            &format!("string([{second}])"),
            r#""[@\"2026-10-25T02:30:00+01:00\"]""#,
        ),
    ]);
}

/// ADR-0037: a large input alone does not count, and `string` of a string
/// builds nothing.
#[test]
fn string_of_a_large_input_string_is_that_string() {
    let variables = Context::new([("s".into(), text('a', 2_000))]);
    let limits = Limits {
        max_value_weight: 1_000,
        ..Limits::default()
    };
    let result = evaluate("string(s)", &variables, &limits).map(|e| e.value);
    assert_eq!(result, Ok(text('a', 2_000)));
}

/// `Display` writes FEEL that reads back as the same value.
#[test]
fn values_are_displayed_as_feel() {
    for (source, text) in [
        ("null", "null"),
        ("true", "true"),
        ("-1.50", "-1.5"),
        (r#""a\"b\\c\nd""#, r#""a\"b\\c\nd""#),
        (r#"@"2026-01-02""#, r#"@"2026-01-02""#),
        (
            r#"@"2026-01-02T03:04:05@Europe/Berlin""#,
            r#"@"2026-01-02T03:04:05@Europe/Berlin""#,
        ),
        (r#"@"P1DT2H""#, r#"@"P1DT2H""#),
        (r#"[1, "a", null, []]"#, r#"[1, "a", null, []]"#),
        (r#"{a: 1, "b c": {}}"#, r#"{"a": 1, "b c": {}}"#),
        ("[1..5)", "[1..5)"),
        ("(>= 3)", "(>= 3)"),
    ] {
        let value = run_with(source, &Context::new([])).value;
        assert_eq!(value.to_string(), text, "{source}");
        assert_eq!(run_with(text, &Context::new([])).value, value, "{source}");
    }
}
