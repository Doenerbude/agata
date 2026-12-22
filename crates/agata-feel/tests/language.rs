//! Behavior of the FEEL core (ENG-12, DMN-2; ADR-0036, ADR-0038).

use agata_feel::{
    CompileErrorKind, Context, Date, DateTime, DaysTimeDuration, DefaultZone, EvalContext,
    Evaluated, Limits, Names, Now, Time, Value, WarningKind, YearsMonthsDuration, compile,
};

/// The start of 1970 UTC, for expressions that do not ask for the time.
fn epoch() -> Now {
    now_in(0, "Z")
}

fn run_with(source: &str, variables: &Context) -> Evaluated {
    evaluate_at(source, variables, &epoch())
}

fn evaluate_at(source: &str, variables: &Context, now: &Now) -> Evaluated {
    let limits = Limits::default();
    let expr = compile(source, &Names::default(), &limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span));
    expr.evaluate(&EvalContext {
        variables,
        limits: &limits,
        now,
    })
    .unwrap()
}

fn run(source: &str) -> Value {
    run_with(source, &Context::new([])).value
}

/// Both expressions have the same value.
#[track_caller]
fn same(source: &str, expected: &str) {
    assert_eq!(run(source), run(expected), "{source} should be {expected}");
}

fn fail(source: &str) -> (CompileErrorKind, std::ops::Range<usize>) {
    let e = compile(source, &Names::default(), &Limits::default()).expect_err(source);
    (e.kind, e.span)
}

#[test]
fn precedence_and_associativity() {
    same("1 + 2 * 3", "7");
    same("(1 + 2) * 3", "9");
    same("10 - 3 - 2", "5");
    same("2 * 3 ** 2", "18");
    same("2 ** 3 ** 2", "64");
    same("-3 ** 2", "9");
    same("--1", "1");
    same("1 + 1 = 2 and 2 < 3 or false", "true");
    same("true or true and false", "true");
}

/// DMN 1.3 table 50.
#[test]
fn ternary_logic() {
    for (a, b, and, or) in [
        ("true", "null", "null", "true"),
        ("null", "true", "null", "true"),
        ("false", "null", "false", "null"),
        ("null", "false", "false", "null"),
        ("null", "null", "null", "null"),
        ("true", "1", "null", "true"),
        ("false", "\"x\"", "false", "null"),
    ] {
        same(&format!("{a} and {b}"), and);
        same(&format!("{a} or {b}"), or);
    }
    same("not(true)", "false");
    same("not(null)", "null");
    same("not(1)", "null");
}

#[test]
fn equality_and_order() {
    same("null = null", "true");
    same("1 = null", "false");
    same("1 != null", "true");
    same("1 = \"1\"", "null");
    same("1 != \"1\"", "null");
    same("null > 1", "null");
    same("\"a\" < \"b\"", "true");
    same("[1, [2]] = [1, [2]]", "true");
    same("[1] = [1, 2]", "false");
    same("{a: 1, b: 2} = {b: 2, a: 1}", "true");
    same("{a: 1} = {b: 1}", "false");
    same("5 between 1 and 5", "true");
    same("0 between 1 and 5", "false");
}

#[test]
fn if_treats_null_as_false() {
    same("if 1 = 1 then \"y\" else \"n\"", "\"y\"");
    same("if null then 1 else 2", "2");
    same("if \"x\" then 1 else 2", "2");
}

#[test]
fn ranges_and_in() {
    for (source, expected) in [
        ("1 in [1..5]", "true"),
        ("1 in (1..5]", "false"),
        ("1 in ]1..5]", "false"),
        ("5 in [1..5)", "false"),
        ("5 in [1..5[", "false"),
        ("5 in (1, 5)", "true"),
        ("5 in [1, 5]", "true"),
        ("5 in < 10", "true"),
        ("5 in (> 9, < 6)", "true"),
        ("5 in (< 6)", "true"),
        ("5 in [[1..2], [4..6]]", "true"),
        ("[1] in [[1], [2]]", "true"),
        ("true in [false, 2, 3]", "false"),
        ("null in [1..5]", "null"),
        ("5 in [1..null]", "null"),
        ("(< 10) = (null..10)", "false"),
        ("5 in [1..2 + 3] and true", "true"),
    ] {
        same(source, expected);
    }
}

#[test]
fn contexts_and_paths() {
    same("{a: 1 + 2, b: a + 3}.b", "6");
    same("{a: 1, c: {d: a}}.c.d", "1");
    same("{first name: \"x\", b: first name}.b", "\"x\"");
    same("{first name: 1}.first name", "1");
    same("{\"a b\": 1}.`a b`", "1");
    same("{if: 1}.if", "1");
    same("{a+b: 1} = {\"a+b\": 1}", "true");
    same("{}", "{}");
    same("[{a: 1}, {a: 2}].a", "[1, 2]");
    same("{a: 1}.b", "null");
    same("null.b", "null");
    assert_eq!(fail("{a: 1, a: 2}"), (CompileErrorKind::Syntax, 7..8));
}

#[test]
fn strings_and_comments() {
    same("\"a\" + \"b\"", "\"ab\"");
    assert_eq!(
        run(r#""\n\"\\\u00e9\U01F40E\ud83d\udca9\d""#),
        Value::from("\n\"\\é🐎💩\\d")
    );
    same("1 // one\n + /* two */ 2", "3");
}

/// ADR-0038 point 1.
#[test]
fn names_with_operators() {
    let variables = Context::new([
        ("a".into(), Value::from(5)),
        ("b".into(), Value::from(3)),
        ("a-b".into(), Value::from(100)),
        ("if".into(), Value::from(1)),
    ]);
    assert_eq!(run_with("a-b", &variables).value, Value::from(2));
    assert_eq!(run_with("`a-b`", &variables).value, Value::from(100));
    assert_eq!(run_with("`if`", &variables).value, Value::from(1));

    let limits = Limits::default();
    let expr = compile("a-b", &Names::new(["a-b"]), &limits).unwrap();
    let cx = EvalContext {
        variables: &variables,
        limits: &limits,
        now: &epoch(),
    };
    assert_eq!(expr.evaluate(&cx).unwrap().value, Value::from(100));
}

/// ADR-0036 point 2.
#[test]
fn run_time_mistakes_give_null_and_a_warning() {
    for (source, kind, span) in [
        ("1 + typo", WarningKind::UnknownVariable, 4..8),
        ("{a: 1}.b", WarningKind::UnknownKey, 0..8),
        ("1 + \"a\"", WarningKind::TypeMismatch, 0..7),
        ("1 > \"a\"", WarningKind::TypeMismatch, 0..7),
        ("1 / 0", WarningKind::NoResult, 0..5),
        ("9e6144 * 10", WarningKind::NoResult, 0..11),
        ("[1..\"a\"]", WarningKind::TypeMismatch, 0..8),
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(
            (result.warnings[0].kind, &result.warnings[0].span),
            (kind, &span),
            "{source}"
        );
    }
    let result = run_with("typo = \"x\"", &Context::new([]));
    assert_eq!(result.value, Value::from(false));
    assert_eq!(result.warnings[0].kind, WarningKind::UnknownVariable);
}

/// ADR-0036 point 1.
#[test]
fn compile_errors_have_a_kind_and_a_position() {
    use CompileErrorKind::{Syntax, UnknownFunction, Unsupported, WrongArguments};
    for (source, kind, span) in [
        ("", Syntax, 0..0),
        ("1 +", Syntax, 3..3),
        ("1 2", Syntax, 2..3),
        ("a = b = c", Syntax, 6..7),
        ("(1", Syntax, 2..2),
        ("\"abc", Syntax, 0..4),
        ("1 /* x", Syntax, 2..6),
        ("a & b", Syntax, 2..3),
        ("é + ü ü", Syntax, 8..10),
        ("if a then b", Syntax, 11..11),
        ("then", Syntax, 0..4),
        ("\"\\uD800\"", Syntax, 1..7),
        ("1e9999", Syntax, 0..6),
        ("{a 1}", Syntax, 4..5),
        ("foo(1)", UnknownFunction, 0..3),
        ("not()", WrongArguments, 0..5),
        ("not(1, 2)", WrongArguments, 0..9),
        ("x(1)(2)", UnknownFunction, 0..1),
        ("1(2)", Unsupported, 1..2),
        ("x instance of tX", Unsupported, 14..16),
        ("@\"99999-01-01\"", Unsupported, 0..14),
    ] {
        assert_eq!(fail(source), (kind, span), "{source}");
    }
}

#[test]
fn wrong_arguments_are_counted() {
    for (source, expected) in [
        ("time()", "`time` does not take 0 arguments"),
        ("years and months duration(1)", "does not take 1 argument"),
        ("time(1, 2)", "`time` does not take 2 arguments"),
    ] {
        let e = compile(source, &Names::default(), &Limits::default()).unwrap_err();
        assert!(e.to_string().ends_with(expected), "{source}: {e}");
    }
}

/// ADR-0042 point 1.
#[test]
fn invalid_at_literals_are_compile_errors() {
    use CompileErrorKind::{Syntax, Unsupported};
    let digits = "9".repeat(30);
    for (text, kind) in [
        ("foo", Syntax),
        ("", Syntax),
        ("2023-02-29", Syntax),
        ("25:00:00", Syntax),
        ("2023-01-01T10:00:00@Europe/Nowhere", Syntax),
        ("P1Y1D", Syntax),
        ("99999-01-01", Unsupported),
        ("99999-01-01T10:00:00Z", Unsupported),
        ("9999-12-31T24:00:00", Unsupported),
        ("9999-12-31T24:00:00@Europe/Nowhere", Syntax),
        ("10:00:00.1234567891", Unsupported),
        (&format!("P{digits}D"), Unsupported),
        (&format!("-PT{digits}S"), Unsupported),
        (&format!("P{digits}Y"), Unsupported),
    ] {
        let source = format!("@\"{text}\"");
        assert_eq!(fail(&source), (kind, 0..source.len()), "{source}");
    }
    assert_eq!(fail("1 = @\"foo\" "), (Syntax, 4..10));
    assert_eq!(fail("@1"), (Syntax, 1..2));
    assert_eq!(fail("@"), (Syntax, 1..1));
    assert_eq!(fail("@\"P1D"), (Syntax, 1..5));
}

/// The form of the text decides the type.
#[test]
fn at_literals() {
    fn check<T>(text: &str, type_name: &str)
    where
        T: std::str::FromStr<Err: std::fmt::Debug> + Into<Value>,
    {
        let value = run(&format!("@\"{text}\""));
        assert_eq!(value, text.parse::<T>().unwrap().into(), "{text}");
        assert_eq!(value.type_name(), type_name, "{text}");
    }
    check::<Date>("2012-12-24", "date");
    check::<Date>("-2012-12-24", "date");
    check::<Time>("23:59:00", "time");
    check::<Time>("10:30:00+02:00", "time");
    check::<Time>("10:30:00@Europe/Tallinn", "time");
    check::<DateTime>("2012-12-24T23:59:00", "date and time");
    check::<DateTime>("9999-12-31T23:59:59Z", "date and time");
    check::<DateTime>("2012-12-24T23:59:00@Europe/Berlin", "date and time");
    check::<DaysTimeDuration>("P1D", "days and time duration");
    check::<DaysTimeDuration>("-PT5M", "days and time duration");
    check::<DaysTimeDuration>("P1DT2H", "days and time duration");
    check::<YearsMonthsDuration>("P1Y", "years and months duration");
    check::<YearsMonthsDuration>("-P2M", "years and months duration");
    // Escapes work as in every string.
    same(r#"@"P\u0031D""#, r#"@"P1D""#);
    same(r#"[@ "P1D"]"#, r#"[@"P1D"]"#);
}

/// `source` gives the value that `text` is read as.
#[track_caller]
fn gives<T>(source: &str, text: &str)
where
    T: std::str::FromStr<Err: std::fmt::Debug> + Into<Value>,
{
    let result = run_with(source, &Context::new([]));
    assert_eq!(result.value, text.parse::<T>().unwrap().into(), "{source}");
    assert!(
        result.warnings.is_empty(),
        "{source}: {:?}",
        result.warnings
    );
}

#[test]
fn date_function() {
    gives::<Date>(r#"date("2017-12-31")"#, "2017-12-31");
    gives::<Date>(r#"date("-2017-01-01")"#, "-2017-01-01");
    gives::<Date>("date(2017, 12, 31)", "2017-12-31");
    gives::<Date>("date(-2017, 1, 1)", "-2017-01-01");
    gives::<Date>("date(2024.0, 2, 29)", "2024-02-29");
    gives::<Date>(r#"date(@"2017-10-11")"#, "2017-10-11");
    // The local date, not the date in UTC.
    gives::<Date>(r#"date(@"2017-08-14T23:25:00-05:00")"#, "2017-08-14");
    gives::<Date>(r#"date(@"2017-09-06T00:45:30@Asia/Dhaka")"#, "2017-09-06");
}

#[test]
fn function_arity() {
    use CompileErrorKind::{Syntax, WrongArguments};
    for (source, kind, span) in [
        ("date()", WrongArguments, 0..6),
        ("date(1, 2)", WrongArguments, 0..10),
        ("date(1, 2, 3, 4)", WrongArguments, 0..16),
        ("time()", WrongArguments, 0..6),
        ("time(1, 2)", WrongArguments, 0..10),
        ("time(1, 2, 3, 4, 5)", WrongArguments, 0..19),
        ("duration()", WrongArguments, 0..10),
        ("duration(1, 2)", WrongArguments, 0..14),
        ("date(1", Syntax, 6..6),
    ] {
        assert_eq!(fail(source), (kind, span), "{source}");
    }
}

#[test]
fn time_function() {
    gives::<Time>(r#"time("11:22:33.444")"#, "11:22:33.444");
    gives::<Time>(r#"time("13:20:00-05:00")"#, "13:20:00-05:00");
    gives::<Time>(r#"time("00:01:00@Europe/Paris")"#, "00:01:00@Europe/Paris");
    gives::<Time>(r#"time(@"10:00:00+02:00")"#, "10:00:00+02:00");
    // A date is its midnight in UTC.
    gives::<Time>(r#"time(@"2017-08-10")"#, "00:00:00Z");
    gives::<Time>(r#"time(@"2017-08-10T10:20:00")"#, "10:20:00");
    gives::<Time>(r#"time(@"2017-08-10T10:20:00-01:00")"#, "10:20:00-01:00");
    gives::<Time>(
        r#"time(@"2017-09-04T11:20:00@Asia/Dhaka")"#,
        "11:20:00@Asia/Dhaka",
    );
    gives::<Time>("time(11, 59, 45)", "11:59:45");
    gives::<Time>("time(11, 59, 45, null)", "11:59:45");
    gives::<Time>(r#"time(11, 59, 0, @"-PT2H1M")"#, "11:59:00-02:01");
    gives::<Time>(r#"time(11, 59, 45, @"PT2H45M55S")"#, "11:59:45+02:45:55");
    gives::<Time>(r#"time(11, 59, 45, @"-PT0H")"#, "11:59:45Z");
    gives::<Time>(r#"time(23, 59, 59, @"PT14H")"#, "23:59:59+14:00");
    gives::<Time>(r#"time(12, 59, 1.3, @"-PT1H")"#, "12:59:01.3-01:00");
    // Cut to whole nanoseconds, not rounded.
    gives::<Time>("time(0, 0, 1.1234567899)", "00:00:01.123456789");
    gives::<Time>("time(0, 0, 59.9999999999)", "00:00:59.999999999");
    gives::<Time>("time(0, 0, 1e-6000)", "00:00:00");
}

#[test]
fn duration_function() {
    gives::<DaysTimeDuration>(r#"duration("P2DT274M")"#, "P2DT4H34M");
    gives::<DaysTimeDuration>(r#"duration("-PT1H2M")"#, "-PT1H2M");
    gives::<DaysTimeDuration>(r#"duration("PT0.S")"#, "PT0S");
    gives::<YearsMonthsDuration>(r#"duration("P1Y27M")"#, "P3Y3M");
    gives::<YearsMonthsDuration>(r#"duration("-P100M")"#, "-P8Y4M");
}

#[test]
fn bad_arguments_give_null_and_a_warning() {
    use WarningKind::{NoResult, TypeMismatch};
    for (source, kind) in [
        ("date(null)", TypeMismatch),
        ("date(1)", TypeMismatch),
        ("date([])", TypeMismatch),
        (r#"date(@"10:00:00")"#, TypeMismatch),
        (r#"date("2012/12/25")"#, NoResult),
        (r#"date("999999999-12-31")"#, NoResult),
        (r#"date(2017, "1", 1)"#, TypeMismatch),
        ("date(2017, null, 1)", TypeMismatch),
        ("date(2017, 13, 1)", NoResult),
        ("date(2017, 8, -2)", NoResult),
        ("date(2017, 8, 1.5)", NoResult),
        ("date(2017, 8, 257)", NoResult),
        ("date(1000999999, 12, 1)", NoResult),
        ("date(1e6000, 1, 1)", NoResult),
        ("time(null)", TypeMismatch),
        ("time(2017)", TypeMismatch),
        (r#"time("23:59:60")"#, NoResult),
        ("time(null, 0, 0)", TypeMismatch),
        ("time(12, 0, null)", TypeMismatch),
        ("time(24, 0, 0)", NoResult),
        ("time(12, 1.5, 0)", NoResult),
        ("time(12, -1, 0)", NoResult),
        ("time(12, 0, 60)", NoResult),
        ("time(12, 0, -1)", NoResult),
        ("time(12, 0, -0.0000000001)", NoResult),
        ("time(12, 0, 1e6000)", NoResult),
        ("time(12, 0, -1e6000)", NoResult),
        ("time(12, 0, 0, 1)", TypeMismatch),
        (r#"time(12, 0, 0, @"P1Y")"#, TypeMismatch),
        (r#"time(12, 0, 0, @"PT0.5S")"#, NoResult),
        (r#"time(12, 0, 0, @"PT14H1S")"#, NoResult),
        (r#"time(12, 0, 0, @"-P1D")"#, NoResult),
        ("duration(null)", TypeMismatch),
        ("duration(2017)", TypeMismatch),
        (r#"duration(@"P1D")"#, TypeMismatch),
        (r#"duration("")"#, NoResult),
        (r#"duration("P1H")"#, NoResult),
        (r#"duration("P999999999999999999999D")"#, NoResult),
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        let warning = &result.warnings[0];
        assert_eq!(
            (warning.kind, &warning.span),
            (kind, &(0..source.len())),
            "{source}"
        );
    }
    for function in ["date", "time", "duration"] {
        let result = run_with(&format!(r#"{function}("secret")"#), &Context::new([]));
        let message = &result.warnings[0].message;
        assert!(message.contains(function), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

#[test]
fn named_arguments_equal_positional_ones() {
    for (named, positional) in [
        (r#"date(from: "2026-01-02")"#, r#"date("2026-01-02")"#),
        ("date(year: 2026, month: 1, day: 2)", "date(2026, 1, 2)"),
        ("date(day: 2, year: 2026, month: 1)", "date(2026, 1, 2)"),
        (r#"time(from: "10:20:30")"#, r#"time("10:20:30")"#),
        ("time(second: 3, hour: 1, minute: 2)", "time(1, 2, 3)"),
        (
            r#"time(hour: 1, minute: 2, second: 3, offset: duration("PT1H"))"#,
            r#"time(1, 2, 3, duration("PT1H"))"#,
        ),
        (
            r#"date and time(from: "2026-01-02T10:00:00")"#,
            r#"date and time("2026-01-02T10:00:00")"#,
        ),
        (
            r#"date and time(time: time("10:00:00"), date: date(2026, 1, 2))"#,
            r#"date and time(date(2026, 1, 2), time("10:00:00"))"#,
        ),
        (r#"duration(from: "P1D")"#, r#"duration("P1D")"#),
        (
            r#"years and months duration(to: date("2026-03-01"), from: date("2025-01-01"))"#,
            r#"years and months duration(date("2025-01-01"), date("2026-03-01"))"#,
        ),
        ("not(negand: true)", "not(true)"),
        (
            "date( /* a */ year /* b */ : 2026,\n month\n: 1, day: 2)",
            "date(2026, 1, 2)",
        ),
        ("[date(year: 2026, month: 1, day: 2)]", "[date(2026, 1, 2)]"),
    ] {
        let expected = run(positional);
        assert_ne!(expected, Value::Null, "{positional}");
        assert_eq!(run(named), expected, "{named}");
    }
}

#[test]
fn wrong_named_arguments_are_compile_errors() {
    for (source, expected) in [
        ("date(form: 1)", "`date` has no parameter `form`"),
        ("now(from: 1)", "`now` has no parameter `from`"),
        ("not(value: true)", "`not` has no parameter `value`"),
        (
            "date(year: 1, month: 2)",
            "`date` needs the parameter `day`",
        ),
        (
            "date and time(time: 1)",
            "`date and time` needs the parameter `date`",
        ),
        (
            "time(hour: 1, offset: null)",
            "`time` needs the parameter `minute`",
        ),
        (
            "date(year: 1, year: 2)",
            "the parameter `year` is given twice",
        ),
        (
            "date(from: 1, year: 2)",
            "`date` does not take these parameters together",
        ),
        (
            "date(year: 1, 2, 3)",
            "named and positional arguments cannot be mixed",
        ),
        (
            "date(1, month: 2, day: 3)",
            "named and positional arguments cannot be mixed",
        ),
        (
            "date(start position: 1)",
            "`date` has no parameter `start position`",
        ),
    ] {
        let e = compile(source, &Names::default(), &Limits::default()).unwrap_err();
        assert_eq!(e.kind, CompileErrorKind::WrongArguments, "{source}");
        assert_eq!(e.span, 0..source.len(), "{source}");
        assert_eq!(e.to_string(), expected, "{source}");
    }
    assert_eq!(fail("date(from 1)").0, CompileErrorKind::Syntax);
    assert_eq!(fail("date(from: )").0, CompileErrorKind::Syntax);
    assert_eq!(fail("date(from: 1,)").0, CompileErrorKind::Syntax);
    assert_eq!(fail("date(1 + from: 1)").0, CompileErrorKind::Syntax);
    assert_eq!(fail("date(\"from\": 1)").0, CompileErrorKind::Syntax);
    let e = compile("date(a\u{202E}: 1)", &Names::default(), &Limits::default());
    assert!(!e.unwrap_err().to_string().contains('\u{202E}'));
}

/// Built-in names have spaces, so a misspelled one is several words.
#[test]
fn unknown_names_with_spaces_are_unknown_functions() {
    for (source, name, span) in [
        ("string lenght(x)", "string lenght", 0..13),
        ("1 + upper  /* c */ kase (x)", "upper kase", 4..23),
        ("day of week(x)", "day of week", 0..11),
        ("not found(x)", "not found", 0..9),
        ("years and months duraton(x, y)", "months duraton", 10..24),
    ] {
        let e = compile(source, &Names::default(), &Limits::default()).unwrap_err();
        assert_eq!(e.kind, CompileErrorKind::UnknownFunction, "{source}");
        assert_eq!(e.span, span, "{source}");
        let message = format!("there is no function or operator `{name}`");
        assert_eq!(e.to_string(), message);
    }
    // A mistyped operator looks the same.
    let e = compile("x nad (y)", &Names::default(), &Limits::default()).unwrap_err();
    assert_eq!(e.to_string(), "there is no function or operator `x nad`");
    assert_eq!(fail("string lenght /* (x)").0, CompileErrorKind::Syntax);
    // Without `(` it is no call.
    for source in ["string lenght", "a b + (1)", "a instance of(b)"] {
        assert_ne!(
            fail(source).0,
            CompileErrorKind::UnknownFunction,
            "{source}"
        );
    }
    let long = format!("{}(x)", "word ".repeat(500));
    let e = compile(&long, &Names::default(), &Limits::default()).unwrap_err();
    assert!(e.to_string().len() < 100, "{e}");
}

/// ADR-0038 point 1.
#[test]
fn spaced_names_only_match_calls() {
    let variables = Context::new([
        ("date".into(), Value::Boolean(true)),
        ("time".into(), Value::Boolean(false)),
    ]);
    for source in ["date and time", "date and time = false", "date and\ntime"] {
        let result = run_with(source, &variables);
        assert!(result.warnings.is_empty(), "{source}");
        assert_ne!(result.value, Value::Null, "{source}");
    }
    for source in [
        r#"date and time("2017-12-31T10:00:00")"#,
        "date  and\n\ttime (\"2017-12-31T10:00:00\")",
        "date/* a */and // b\n time/* c */(\"2017-12-31T10:00:00\")",
    ] {
        gives::<DateTime>(source, "2017-12-31T10:00:00");
    }
    // Other words are not the name.
    assert_eq!(
        fail("date and times(1)").0,
        CompileErrorKind::UnknownFunction
    );
    same("date and timer", "null");
    assert_eq!(fail("foo(1)"), (CompileErrorKind::UnknownFunction, 0..3));
    // `time offset` is a name with and without `(`.
    same("{time offset: 1}.time  offset", "1");
    same("{time offset: 2}.time/* */offset + 1", "3");
}

#[test]
fn date_and_time_function() {
    gives::<DateTime>(r#"date and time("2017-12-31")"#, "2017-12-31T00:00:00");
    gives::<DateTime>(
        r#"date and time("2017-12-31T11:22:33@Europe/Paris")"#,
        "2017-12-31T11:22:33@Europe/Paris",
    );
    gives::<DateTime>(
        r#"date and time(@"2017-12-31", @"11:22:33")"#,
        "2017-12-31T11:22:33",
    );
    // The time and the zone of the second argument, not those of the first.
    gives::<DateTime>(
        r#"date and time(@"2017-08-10T10:20:00+02:00", @"23:59:01-01:00")"#,
        "2017-08-10T23:59:01-01:00",
    );
    gives::<DateTime>(
        r#"date and time(@"2017-08-10T10:20:00@Europe/Paris", @"23:59:01")"#,
        "2017-08-10T23:59:01",
    );
    // A time that the zone skips moves forward (ADR-0035).
    gives::<DateTime>(
        r#"date and time(@"2017-03-26", @"02:30:00@Europe/Paris")"#,
        "2017-03-26T03:30:00@Europe/Paris",
    );

    use WarningKind::{NoResult, TypeMismatch};
    for (source, kind) in [
        ("date and time(null)", TypeMismatch),
        ("date and time(2017)", TypeMismatch),
        (r#"date and time("secret")"#, NoResult),
        (r#"date and time(null, @"10:00:00")"#, TypeMismatch),
        (r#"date and time(@"2017-01-01", null)"#, TypeMismatch),
        (r#"date and time("2017-01-01", "10:00:00")"#, TypeMismatch),
        (r#"date and time(@"10:00:00", @"10:00:00")"#, TypeMismatch),
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        assert_eq!(result.warnings[0].kind, kind, "{source}");
        assert!(!result.warnings[0].message.contains("secret"), "{source}");
    }
    for source in ["date and time()", "date and time(1, 2, 3)"] {
        assert_eq!(fail(source).0, CompileErrorKind::WrongArguments, "{source}");
    }
}

#[test]
fn years_and_months_duration_function() {
    let between =
        |from: &str, to: &str| format!(r#"years and months duration(@"{from}", @"{to}")"#);
    for (from, to, expected) in [
        ("2011-12-22", "2013-08-24", "P1Y8M"),
        // No month-end rule: the day numbers are compared as they are.
        ("2023-01-31", "2023-02-28", "P0M"),
        ("2023-01-31", "2023-03-30", "P1M"),
        ("2023-01-31", "2023-03-31", "P2M"),
        ("2023-03-15", "2023-03-01", "P0M"),
        ("-2017-01-01", "2017-01-01", "P4034Y"),
        // Only the local dates count.
        (
            "2017-01-01T23:00:00-10:00",
            "2017-02-01T01:00:00+10:00",
            "P1M",
        ),
        ("2017-01-01", "2017-02-01T00:00:00@Europe/Paris", "P1M"),
    ] {
        gives::<YearsMonthsDuration>(&between(from, to), expected);
        let negated = match expected {
            "P0M" => expected.to_owned(),
            _ => format!("-{expected}"),
        };
        gives::<YearsMonthsDuration>(&between(to, from), &negated);
    }

    for source in [
        r#"years and months duration(null, @"2017-01-01")"#,
        r#"years and months duration(@"2017-01-01", null)"#,
        r#"years and months duration("2017-01-01", "2018-01-01")"#,
        r#"years and months duration(@"10:00:00", @"2018-01-01")"#,
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        assert_eq!(result.warnings[0].kind, WarningKind::TypeMismatch);
    }
    assert_eq!(
        fail("years and months duration(1)").0,
        CompileErrorKind::WrongArguments
    );
    // Without `(` the words are a conjunction of names.
    let variables = Context::new([
        ("years".into(), Value::Boolean(true)),
        ("months duration".into(), Value::Boolean(true)),
    ]);
    let result = run_with("years and `months duration`", &variables);
    assert_eq!(result.value, Value::Boolean(true));
}

/// Each `source` is the given `true`, `false` or `null`; `null` comes with a
/// warning, the rest without one.
#[track_caller]
fn answers(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, run(expected), "{source}");
        assert_eq!(
            result.warnings.is_empty(),
            *expected != "null",
            "{source}: {:?}",
            result.warnings
        );
    }
}

/// Each `source` is `null`, and the warning says what to do.
#[track_caller]
fn undecided(advice: &str, sources: &[&str]) {
    for source in sources {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        assert_eq!(result.warnings[0].kind, WarningKind::TypeMismatch);
        let message = &result.warnings[0].message;
        assert!(message.ends_with(advice), "{source}: {message}");
    }
}

const ADD_ZONE: &str = "add an offset or zone";
const SAME_ZONE: &str = "use a time with the same zone name";

#[test]
fn temporal_equality() {
    answers(&[
        (r#"@"2024-02-29" = date(2024, 2, 29)"#, "true"),
        (r#"@"2024-02-29" != @"2024-03-01""#, "true"),
        (r#"@"2024-02-29" = @"2024-03-01""#, "false"),
        (r#"@"2024-01-01T10:00:00" = @"2024-01-01T10:00:00""#, "true"),
        (
            r#"@"2024-01-01T10:00:00" = @"2024-01-01T11:00:00""#,
            "false",
        ),
        (
            r#"@"2024-01-01T10:00:00+01:00" = @"2024-01-01T09:00:00Z""#,
            "true",
        ),
        (
            r#"@"2024-01-01T10:00:00+01:00" = @"2024-01-01T10:00:00@Europe/Paris""#,
            "true",
        ),
        (
            r#"@"2024-07-01T10:00:00+01:00" = @"2024-07-01T10:00:00@Europe/Paris""#,
            "false",
        ),
        (
            r#"@"9999-12-31T23:59:59Z" = @"9999-12-31T23:59:59Z""#,
            "true",
        ),
        (
            r#"@"9999-12-31T23:59:59-14:00" = @"9999-12-31T23:59:59+14:00""#,
            "false",
        ),
        (r#"@"10:00:00" = @"10:00:00""#, "true"),
        (r#"@"10:00:00" = @"10:00:01""#, "false"),
        (r#"@"P1D" = @"PT24H""#, "true"),
        (r#"@"P1D" != @"PT23H""#, "true"),
        (r#"@"P1Y" = @"P12M""#, "true"),
        (r#"@"P1Y" = @"P11M""#, "false"),
        (r#"@"P1D" = null"#, "false"),
        (r#"@"P1D" = @"P1M""#, "null"),
        (r#"@"2024-01-01" = @"2024-01-01T00:00:00""#, "null"),
        (r#"@"2024-01-01" != "2024-01-01""#, "null"),
        (
            r#"[@"2024-01-01", @"P1D"] = [@"2024-01-01", @"PT24H"]"#,
            "true",
        ),
    ]);
    // Different types have nothing to advise.
    let result = run_with(r#"@"2024-01-01" = @"10:00:00""#, &Context::new([]));
    assert_eq!(
        result.warnings[0].message,
        "cannot compare a date with a time"
    );
}

#[test]
fn times_with_an_offset_are_not_wrapped() {
    answers(&[
        (r#"@"23:30:00-01:00" < @"00:45:00Z""#, "false"),
        (r#"@"23:30:00-01:00" > @"00:45:00Z""#, "true"),
        (r#"@"23:30:00-01:00" = @"00:30:00Z""#, "false"),
        (r#"@"00:30:00+01:00" < @"00:00:00Z""#, "true"),
        (r#"@"10:00:00+01:00" = @"09:00:00Z""#, "true"),
        (r#"@"00:01:00Z" = @"00:01:00@Etc/UTC""#, "true"),
        (r#"@"05:00:00@Etc/GMT-5" = @"00:00:00@UTC""#, "true"),
    ]);
}

#[test]
fn times_in_zones_with_transitions() {
    answers(&[
        (
            r#"@"10:00:00@Europe/Berlin" = @"10:00:00@Europe/Berlin""#,
            "true",
        ),
        (
            r#"@"10:00:00@Europe/Berlin" < @"11:00:00@Europe/Berlin""#,
            "true",
        ),
        (
            r#"@"10:00:00@Asia/Calcutta" = @"10:00:00@Asia/Kolkata""#,
            "true",
        ),
        (
            r#"@"11:00:00@Asia/Calcutta" > @"10:00:00@Asia/Kolkata""#,
            "true",
        ),
    ]);
    undecided(
        SAME_ZONE,
        &[
            r#"@"10:00:00@Europe/Berlin" = @"09:00:00Z""#,
            r#"@"10:00:00@Europe/Berlin" != @"10:00:00+01:00""#,
            r#"@"10:00:00+01:00" < @"10:00:00@Europe/Berlin""#,
            r#"@"10:00:00@Europe/Berlin" = @"10:00:00@Europe/Paris""#,
            r#"@"10:00:00" = @"10:00:00@Europe/Berlin""#,
        ],
    );
}

#[test]
fn temporal_order_ranges_and_in() {
    for [low, middle, high] in [
        ["2023-12-31", "2024-01-01", "2024-01-02"],
        ["09:00:00", "10:00:00", "11:00:00"],
        ["09:00:00Z", "11:00:00+01:00", "11:00:00Z"],
        [
            "2024-01-01T09:00:00",
            "2024-01-01T10:00:00",
            "2024-01-02T00:00:00",
        ],
        [
            "2024-01-01T09:00:00Z",
            "2024-01-01T11:00:00@Europe/Paris",
            "2024-01-01T11:00:00Z",
        ],
        ["-P1D", "PT1H", "P1D"],
        ["-P1M", "P1M", "P1Y"],
    ] {
        let [low, middle, high] = [low, middle, high].map(|text| format!("@\"{text}\""));
        for (source, expected) in [
            (format!("{low} < {middle}"), "true"),
            (format!("{middle} <= {middle}"), "true"),
            (format!("{middle} > {high}"), "false"),
            (format!("{high} >= {middle}"), "true"),
            (format!("{middle} between {low} and {high}"), "true"),
            (format!("{high} between {low} and {middle}"), "false"),
            (format!("{middle} in [{low}..{high}]"), "true"),
            (format!("{low} in ({low}..{high}]"), "false"),
            (format!("{middle} in < {high}"), "true"),
            (format!("{middle} in [{low}, {middle}]"), "true"),
            (format!("{middle} in [{low}, {high}]"), "false"),
            (format!("{middle} in ({low}, {middle})"), "true"),
            (format!("[{low}..{high}] = [{low}..{high}]"), "true"),
        ] {
            answers(&[(&source, expected)]);
        }
    }
    answers(&[
        (r#"@"P1D" < @"P1M""#, "null"),
        (r#"@"2024-01-01" < @"2024-01-01T00:00:00""#, "null"),
    ]);
    let result = run_with(r#"[@"P1D"..@"P1M"]"#, &Context::new([]));
    assert_eq!(result.value, Value::Null);
}

/// Deviation from DMN 1.3 and the TCK, which compare whole seconds
/// (ADR-0042 point 2).
#[test]
fn fractions_of_a_second_count() {
    answers(&[
        (r#"@"10:00:00.5" = @"10:00:00""#, "false"),
        (r#"@"10:00:00" < @"10:00:00.000000001""#, "true"),
        (r#"@"10:00:00.5Z" > @"10:00:00Z""#, "true"),
        (
            r#"@"2024-01-01T10:00:00.5" = @"2024-01-01T10:00:00""#,
            "false",
        ),
        (
            r#"@"2024-01-01T10:00:00Z" < @"2024-01-01T10:00:00.1Z""#,
            "true",
        ),
        (r#"@"PT1.5S" = @"PT1S""#, "false"),
    ]);
}

#[test]
fn mixed_local_and_zoned_is_null_with_a_warning() {
    let local = r#"@"2024-01-01T10:00:00""#;
    let zoned = r#"@"2024-01-01T10:00:00Z""#;
    for source in [
        "L = Z",
        "Z != L",
        "L < Z",
        "Z in < L",
        "Z in [L]",
        "Z in (L)",
        "[L] = [Z]",
        "[1, [L]] = [1, [Z]]",
        "{a: L} = {a: Z}",
        "[[L]] in [[[Z]]]",
        "[L] in [Z]",
        "Z in [1, L]",
        "Z in [L, null]",
        "[1, L] = [\"a\", Z]",
    ] {
        let source = source.replace('L', local).replace('Z', zoned);
        undecided(ADD_ZONE, &[&source]);
    }
    // Every comparison warns for itself.
    for source in [
        "L between Z and Z",
        "Z in [L..L]",
        "Z in [[L..null]]",
        "Z in [[L..L]]",
    ] {
        let source = source.replace('L', local).replace('Z', zoned);
        let result = run_with(&source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.message.ends_with(ADD_ZONE)),
            "{source}: {:?}",
            result.warnings
        );
    }
    undecided(ADD_ZONE, &[r#"@"10:00:00" = @"10:00:00Z""#]);

    // The reason does not stick to the next comparison.
    let source = format!("[{local} = {zoned}, 1 = \"x\"]");
    let result = run_with(&source, &Context::new([]));
    let messages: Vec<_> = result.warnings.iter().map(|w| &*w.message).collect();
    assert_eq!(
        messages,
        [
            "cannot compare a date and time with a date and time: add an offset or zone",
            "cannot compare a number with a string",
        ]
    );

    // A match wins; elements of another type are no match.
    for (source, expected) in [
        ("Z in [L, Z]", "true"),
        ("Z in [[L..null], Z]", "true"),
        ("Z in (L, Z)", "true"),
        ("[L, 1] = [Z, 2]", "false"),
        ("Z in [1, \"a\", @\"2024-01-01\"]", "false"),
    ] {
        let source = source.replace('L', local).replace('Z', zoned);
        assert_eq!(run(&source), run(expected), "{source}");
    }
    answers(&[(r#"@"2024-01-01" in [1, "a", @"10:00:00"]"#, "false")]);
    // A match settles the answer, so earlier elements leave no warning.
    for source in [
        "Z in [L, Z]",
        "Z in [[L..null], Z]",
        "Z in [[L..L], [Z..Z]]",
    ] {
        let source = source.replace('L', local).replace('Z', zoned);
        answers(&[(&source, "true")]);
    }

    let source = format!("[{local}..{zoned}]");
    let result = run_with(&source, &Context::new([]));
    assert_eq!(result.value, Value::Null);
    assert_eq!(
        result.warnings[0].message,
        "the bounds of a range cannot be compared: add an offset or zone"
    );
}

/// Plan test 30 (ADR-0042).
#[test]
fn adding_durations_to_dates_and_times() {
    gives::<DateTime>(
        r#"@"2021-01-01T23:59:00Z" + @"PT2M""#,
        "2021-01-02T00:01:00Z",
    );
    gives::<DateTime>(
        r#"@"PT1.5S" + @"2021-01-01T10:00:00+01:00""#,
        "2021-01-01T10:00:01.5+01:00",
    );
    gives::<DateTime>(
        r#"@"2021-01-01T10:00:00" - @"P1DT1H""#,
        "2020-12-31T09:00:00",
    );
    gives::<DateTime>(
        r#"@"-2021-01-01T00:00:00@Etc/UTC" + @"P1D""#,
        "-2021-01-02T00:00:00@Etc/UTC",
    );
    gives::<Date>(r#"@"2021-01-01" + @"PT36H""#, "2021-01-02");
    gives::<Date>(r#"@"2021-01-02" - @"PT1S""#, "2021-01-01");
    gives::<Date>(r#"@"P1D" + @"-0001-12-31""#, "0000-01-01");
    gives::<Time>(r#"@"23:00:00+01:00" + @"P1DT2H""#, "01:00:00+01:00");
    gives::<Time>(
        r#"@"PT1H1S" + @"23:00:00@Europe/Berlin""#,
        "00:00:01@Europe/Berlin",
    );
    gives::<Time>(r#"@"00:00:00" - @"PT0.5S""#, "23:59:59.5");
    gives::<Time>(r#"@"00:00:00" - @"-P2DT1S""#, "00:00:01");
}

/// Plan test 31: a days and time duration is elapsed time (ADR-0042 point 5).
#[test]
fn adding_a_day_across_dst_is_24_hours() {
    gives::<DateTime>(
        r#"@"2026-03-28T12:00:00@Europe/Berlin" + @"P1D""#,
        "2026-03-29T13:00:00@Europe/Berlin",
    );
    gives::<DateTime>(
        r#"@"2026-03-29T13:00:00@Europe/Berlin" - @"P1D""#,
        "2026-03-28T12:00:00@Europe/Berlin",
    );
    gives::<DateTime>(
        r#"@"9999-12-31T00:00:00@Europe/Berlin" + @"PT1H""#,
        "9999-12-31T01:00:00@Europe/Berlin",
    );
    gives::<DateTime>(
        r#"@"-9999-01-01T00:00:00@Europe/Berlin" + @"PT1H""#,
        "-9999-01-01T01:00:00@Europe/Berlin",
    );
}

/// Plan test 32 (ADR-0042 point 6).
#[test]
fn adding_months_limits_the_day() {
    gives::<Date>(r#"@"2023-01-31" + @"P1M""#, "2023-02-28");
    gives::<Date>(r#"@"P1M" + @"2024-01-31""#, "2024-02-29");
    gives::<Date>(r#"@"2024-03-31" - @"P1M""#, "2024-02-29");
    gives::<Date>(r#"@"2024-02-29" + @"P1Y""#, "2025-02-28");
    gives::<Date>(r#"@"0000-01-15" - @"P1M""#, "-0001-12-15");
    gives::<DateTime>(r#"@"2024-01-31T10:00:00" + @"P1M""#, "2024-02-29T10:00:00");
    gives::<DateTime>(
        r#"@"2024-01-31T10:00:00Z" - @"P2M""#,
        "2023-11-30T10:00:00Z",
    );
    gives::<DateTime>(
        r#"@"2026-02-28T02:30:00@Europe/Berlin" + @"P1M""#,
        "2026-03-28T02:30:00@Europe/Berlin",
    );
    // 02:30 is skipped on March 29.
    gives::<DateTime>(
        r#"@"2026-02-28T02:30:00@Europe/Berlin" + @"P1M" + @"P1D""#,
        "2026-03-29T03:30:00@Europe/Berlin",
    );
    gives::<DateTime>(
        r#"@"2026-01-29T02:30:00@Europe/Berlin" + @"P2M""#,
        "2026-03-29T03:30:00@Europe/Berlin",
    );
}

/// Plan test 34 (ADR-0042 points 3 and 4).
#[test]
fn subtracting_temporal_values() {
    for (source, expected) in [
        (r#"@"2024-03-01" - @"2024-02-01""#, "P29D"),
        (r#"@"-0001-12-31" - @"0000-01-01""#, "-P1D"),
        (
            r#"@"2024-01-02T00:00:00" - @"2024-01-01T12:00:00""#,
            "PT12H",
        ),
        // Elapsed time across a DST change.
        (
            r#"@"2026-03-29T12:00:00@Europe/Berlin" - @"2026-03-28T12:00:00@Europe/Berlin""#,
            "PT23H",
        ),
        (
            r#"@"2024-01-01T10:00:00.5+01:00" - @"2024-01-01T10:00:00Z""#,
            "-PT59M59.5S",
        ),
        // A date counts as midnight UTC.
        (r#"@"2024-01-02" - @"2024-01-01T12:00:00+02:00""#, "PT14H"),
        (
            r#"@"2024-01-01T01:00:00@Europe/Berlin" - @"2024-01-01""#,
            "PT0S",
        ),
        (r#"@"10:10:10+11:00" - @"11:10:10+11:00""#, "-PT1H"),
        (r#"@"23:30:00-01:00" - @"00:15:00Z""#, "P1DT15M"),
        (r#"@"10:00:00" - @"11:30:00""#, "-PT1H30M"),
        (
            r#"@"11:00:00@Europe/Berlin" - @"10:00:00@Europe/Berlin""#,
            "PT1H",
        ),
        (r#"@"P1D" - @"PT36H""#, "-PT12H"),
    ] {
        gives::<DaysTimeDuration>(source, expected);
    }
    gives::<YearsMonthsDuration>(r#"@"P1Y" - @"P15M""#, "-P3M");

    for source in [
        r#"@"10:00:00" - @"10:00:00Z""#,
        r#"@"2024-01-01T10:00:00" - @"2024-01-01T10:00:00Z""#,
        r#"@"2024-01-01T10:00:00Z" - @"2024-01-01T10:00:00""#,
        r#"@"2024-01-01" - @"2024-01-01T10:00:00""#,
        r#"@"2024-01-01T10:00:00" - @"2024-01-01""#,
    ] {
        undecided(ADD_ZONE, &[source]);
    }
    undecided(SAME_ZONE, &[r#"@"10:00:00@Europe/Berlin" - @"09:00:00Z""#]);
}

/// `a < b` exactly if `a - b` is negative, and both are undecided together.
#[test]
fn difference_agrees_with_order() {
    let groups = [
        &[
            "00:00:00",
            "23:30:00",
            "23:30:00-01:00",
            "00:15:00Z",
            "01:15:00+01:00",
            "00:15:00@Etc/UTC",
            "10:00:00@Europe/Berlin",
            "09:00:00@Europe/Berlin",
            "10:00:00@Asia/Kolkata",
            "11:00:00@Asia/Calcutta",
        ][..],
        &[
            "2024-01-01T10:00:00",
            "2024-01-02T10:00:00",
            "2024-01-01T10:00:00Z",
            "2024-01-01T11:00:00@Europe/Paris",
            "2024-01-01T12:00:00+01:00",
        ][..],
    ];
    for values in groups {
        for a in values {
            for b in values {
                let pair = format!(r#"@"{a}", @"{b}""#);
                let (a, b) = (format!("@\"{a}\""), format!("@\"{b}\""));
                let less = run_with(&format!("{a} < {b}"), &Context::new([]));
                let difference = format!(r#"{a} - {b} < @"PT0S""#);
                let negative = run_with(&difference, &Context::new([]));
                assert_eq!(less.value, negative.value, "{pair}");
                let advice = |result: &Evaluated| {
                    let message = &result.warnings.first()?.message;
                    message.rsplit(": ").next().map(str::to_owned)
                };
                assert_eq!(
                    advice(&less),
                    advice(&run_with(&format!("{a} - {b}"), &Context::new([]))),
                    "{pair}"
                );
            }
        }
    }
}

/// Plan test 33: the offset is kept where it still fits (ADR-0042 point 6).
#[test]
fn adding_months_keeps_the_offset_in_an_overlap() {
    // 02:30 occurs twice on 2026-10-25, at 00:30Z and at 01:30Z.
    let second = r#"(@"2026-10-25T02:30:00@Europe/Berlin" + @"PT1H")"#;
    for (value, instant) in [
        (second.to_owned(), "2026-10-25T01:30:00Z"),
        (format!(r#"{second} + @"P0M""#), "2026-10-25T01:30:00Z"),
        (
            r#"@"2026-11-25T02:30:00@Europe/Berlin" - @"P1M""#.to_owned(),
            "2026-10-25T01:30:00Z",
        ),
        (
            r#"@"2026-09-25T02:30:00@Europe/Berlin" + @"P1M""#.to_owned(),
            "2026-10-25T00:30:00Z",
        ),
    ] {
        let source = format!(r#"{value} - @"{instant}""#);
        gives::<DaysTimeDuration>(&source, "PT0S");
    }
}

/// Plan test 35.
#[test]
fn scaling_durations() {
    for (source, expected) in [
        (r#"@"P1D" + @"PT12H""#, "P1DT12H"),
        (r#"@"P1D" * 2.5"#, "P2DT12H"),
        (r#"-2 * @"PT1.5S""#, "-PT3S"),
        (r#"@"PT1S" / 3"#, "PT0.333333333S"),
        (r#"@"PT1S" / -3"#, "-PT0.333333333S"),
        (r#"@"PT1S" * -0.6666666666"#, "-PT0.666666666S"),
        // Truncated, although rounding to 34 digits would give 1 ns.
        (
            r#"@"PT0.000000001S" * 0.9999999999999999999999999999999999"#,
            "PT0S",
        ),
        (r#"@"PT0.000000001S" * 1e-6000"#, "PT0S"),
        (r#"@"PT1S" / 1e6000"#, "PT0S"),
        // Zero stays zero, however large the factor.
        (r#"@"PT0S" * 1e39"#, "PT0S"),
        (r#"1e6000 * @"PT0S""#, "PT0S"),
        (r#"-@"P1DT1S""#, "-P1DT1S"),
        // The longest duration stays exact.
        (
            r#"@"PT9223372036854775807.999999999S" * 1"#,
            "PT9223372036854775807.999999999S",
        ),
        (
            r#"@"PT9223372036854775807.999999999S" / 1"#,
            "PT9223372036854775807.999999999S",
        ),
    ] {
        gives::<DaysTimeDuration>(source, expected);
    }
    for (source, expected) in [
        (r#"@"P1Y" + @"P1M""#, "P1Y1M"),
        (r#"@"P1Y" * 1.3"#, "P1Y3M"),
        (r#"-1.3 * @"P1Y""#, "-P1Y3M"),
        (r#"@"P1Y1M" / 2"#, "P6M"),
        (r#"-@"P14M""#, "-P1Y2M"),
        (r#"@"P0M" * 1e40"#, "P0M"),
        (r#"@"P9223372036854775807M" / 1"#, "P9223372036854775807M"),
    ] {
        gives::<YearsMonthsDuration>(source, expected);
    }
    same(r#"@"P1D" / @"PT5H""#, "4.8");
    same(r#"@"-P1Y" / @"P8M""#, "-1.5");
    same(
        r#"@"PT9223372036854775807.999999999S" / @"PT0.000000001S""#,
        "9223372036854775807999999999",
    );
    for (source, kind) in [
        (r#"@"P1D" / 0"#, WarningKind::NoResult),
        (r#"@"P1M" / 0"#, WarningKind::NoResult),
        (r#"@"P1D" / @"PT0S""#, WarningKind::NoResult),
        (r#"@"P1M" / @"P0M""#, WarningKind::NoResult),
        (r#"@"P1D" / 1e-6000"#, WarningKind::NoResult),
        (r#"@"P1D" / @"P1M""#, WarningKind::TypeMismatch),
        (r#"@"P1D" + @"P1M""#, WarningKind::TypeMismatch),
        (r#"@"P1D" * @"P1D""#, WarningKind::TypeMismatch),
        (r#"2 / @"P1D""#, WarningKind::TypeMismatch),
        (r#"@"P1D" ** 2"#, WarningKind::TypeMismatch),
        (r#"@"P1D" + 1"#, WarningKind::TypeMismatch),
        (r#"-@"2024-01-01""#, WarningKind::TypeMismatch),
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        assert_eq!(result.warnings[0].kind, kind, "{source}");
    }
}

/// Plan test 36.
#[test]
fn arithmetic_out_of_range_is_null() {
    let longest = "PT9223372036854775807.999999999S";
    let shortest = "-PT9223372036854775808.999999999S";
    let most_months = "P9223372036854775807M";
    let fewest_months = "-P9223372036854775808M";
    let mut sources = vec![
        r#"@"9999-12-31" + @"P1D""#.to_owned(),
        r#"@"-9999-01-01" - @"PT1S""#.to_owned(),
        r#"@"9999-12-31T23:59:59" + @"PT1S""#.to_owned(),
        r#"@"9999-12-31T23:59:59Z" + @"PT1S""#.to_owned(),
        r#"@"-9999-01-01T00:00:00@Europe/Berlin" - @"PT1S""#.to_owned(),
        r#"@"9999-12-01" + @"P1M""#.to_owned(),
        format!(r#"@"{longest}" + @"{longest}""#),
        format!(r#"@"{shortest}" - @"PT1S""#),
        format!(r#"-@"{shortest}""#),
        format!(r#"-@"{fewest_months}""#),
        format!(r#"@"{most_months}" + @"P1M""#),
        r#"@"P1D" * 1e6000"#.to_owned(),
        r#"@"P1M" * 1e6000"#.to_owned(),
        r#"@"P1D" / 1e-6000"#.to_owned(),
        r#"@"P1M" / 1e-6000"#.to_owned(),
    ];
    for value in [
        "2024-01-01",
        "2024-01-01T10:00:00",
        "2024-01-01T10:00:00Z",
        "2024-01-01T10:00:00@Europe/Berlin",
    ] {
        for months in ["P999999999M", most_months, fewest_months] {
            sources.push(format!(r#"@"{value}" + @"{months}""#));
            sources.push(format!(r#"@"{value}" - @"{months}""#));
        }
        for duration in [longest, shortest] {
            sources.push(format!(r#"@"{value}" + @"{duration}""#));
            sources.push(format!(r#"@"{value}" - @"{duration}""#));
        }
    }
    for source in sources {
        let result = run_with(&source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        assert_eq!(result.warnings[0].kind, WarningKind::NoResult, "{source}");
    }
    // A time wraps, however long the duration is.
    gives::<Time>(
        &format!(r#"@"00:00:00" - @"{shortest}""#),
        "15:30:08.999999999",
    );
}

/// Plan test 38.
#[test]
fn properties() {
    for (source, expected) in [
        (r#"@"2018-12-10".year"#, "2018"),
        (r#"@"-0001-12-10".year"#, "-1"),
        (r#"@"2018-12-10".month"#, "12"),
        (r#"@"2018-12-10".day"#, "10"),
        // 2018-12-10 is a Monday.
        (r#"@"2018-12-10".weekday"#, "1"),
        (r#"@"2018-12-16".weekday"#, "7"),
        (r#"@"10:30:01.9".hour"#, "10"),
        (r#"@"10:30:01.9".minute"#, "30"),
        (r#"@"10:30:01.9".second"#, "1"),
        (r#"@"2018-12-11T10:30:01.9".year"#, "2018"),
        (r#"@"2018-12-11T10:30:01.9".month"#, "12"),
        (r#"@"2018-12-11T10:30:01.9".day"#, "11"),
        (r#"@"2018-12-11T10:30:01.9".weekday"#, "2"),
        (r#"@"2018-12-11T10:30:01.9".hour"#, "10"),
        (r#"@"2018-12-11T10:30:01.9".minute"#, "30"),
        (r#"@"2018-12-11T10:30:01.9".second"#, "1"),
        (r#"@"P2DT3H4M5.9S".days"#, "2"),
        (r#"@"P2DT3H4M5.9S".hours"#, "3"),
        (r#"@"P2DT3H4M5.9S".minutes"#, "4"),
        (r#"@"P2DT3H4M5.9S".seconds"#, "5"),
        (r#"@"-P2DT3H4M5.9S".days"#, "-2"),
        (r#"@"-P2DT3H4M5.9S".hours"#, "-3"),
        (r#"@"-P2DT3H4M5.9S".minutes"#, "-4"),
        (r#"@"-P2DT3H4M5.9S".seconds"#, "-5"),
        (
            r#"@"-PT9223372036854775808.999999999S".days"#,
            "-106751991167300",
        ),
        (r#"@"-PT9223372036854775808.999999999S".hours"#, "-15"),
        (r#"@"-PT9223372036854775808.999999999S".minutes"#, "-30"),
        (r#"@"-PT9223372036854775808.999999999S".seconds"#, "-8"),
        (r#"@"P1Y14M".years"#, "2"),
        (r#"@"P1Y14M".months"#, "2"),
        (r#"@"-P26M".years"#, "-2"),
        (r#"@"-P26M".months"#, "-2"),
        (r#"@"-P9223372036854775808M".years"#, "-768614336404564650"),
        (r#"@"-P9223372036854775808M".months"#, "-8"),
        (r#"@"10:30:00+05:00".time offset"#, r#"@"PT5H""#),
        (r#"@"10:30:00-01:30".time offset"#, r#"@"-PT1H30M""#),
        (r#"@"10:30:00Z".time offset"#, r#"@"PT0S""#),
        (r#"@"10:30:00@Etc/UTC".time offset"#, r#"@"PT0S""#),
        (r#"@"10:30:00@Etc/UTC".timezone"#, r#""Etc/UTC""#),
        (
            r#"@"10:30:00@Europe/Berlin".timezone"#,
            r#""Europe/Berlin""#,
        ),
        (r#"@"2024-01-01T10:00:00+05:00".time offset"#, r#"@"PT5H""#),
        (
            r#"@"2024-01-01T10:00:00@Etc/UTC".time offset"#,
            r#"@"PT0S""#,
        ),
        (
            r#"@"2024-01-01T10:00:00@Europe/Berlin".time offset"#,
            r#"@"PT1H""#,
        ),
        (
            r#"@"2024-07-01T10:00:00@Europe/Berlin".time offset"#,
            r#"@"PT2H""#,
        ),
        (
            r#"@"2024-01-01T10:00:00@Europe/Berlin".timezone"#,
            r#""Europe/Berlin""#,
        ),
        // Without the value: no offset, or no zone name.
        (r#"@"10:30:00".time offset"#, "null"),
        (r#"@"10:30:00".timezone"#, "null"),
        (r#"@"10:30:00+05:00".timezone"#, "null"),
        (r#"@"2024-01-01T10:00:00".time offset"#, "null"),
        (r#"@"2024-01-01T10:00:00".timezone"#, "null"),
        (r#"@"2024-01-01T10:00:00Z".timezone"#, "null"),
        // `list.key`.
        (r#"[@"2024-01-01", @"2025-02-03"].year"#, "[2024, 2025]"),
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, run(expected), "{source}");
        assert!(
            result.warnings.is_empty(),
            "{source}: {:?}",
            result.warnings
        );
    }
    for (source, kind) in [
        // The offset of this zone depends on the date.
        (
            r#"@"10:30:00@Europe/Berlin".time offset"#,
            WarningKind::NoResult,
        ),
        (r#"@"2024-01-01".hour"#, WarningKind::UnknownKey),
        (r#"@"2024-01-01".timezone"#, WarningKind::UnknownKey),
        (r#"@"10:30:00".day"#, WarningKind::UnknownKey),
        (r#"@"10:30:00".weekday"#, WarningKind::UnknownKey),
        (r#"@"2024-01-01T10:00:00".days"#, WarningKind::UnknownKey),
        (r#"@"P1D".years"#, WarningKind::UnknownKey),
        (r#"@"P1Y".seconds"#, WarningKind::UnknownKey),
        (r#"@"P1Y".foo"#, WarningKind::UnknownKey),
    ] {
        let result = run_with(source, &Context::new([]));
        assert_eq!(result.value, Value::Null, "{source}");
        assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
        assert_eq!(result.warnings[0].kind, kind, "{source}");
    }
}

fn now_in(seconds: i64, zone: &str) -> Now {
    Now::new(seconds, 0, &zone.parse::<DefaultZone>().unwrap()).unwrap()
}

/// Plan test 39.
#[test]
fn now_and_today() {
    // 2024-01-01T23:30:00Z, so it is already January 2 east of +00:30.
    let around_midnight = 1_704_151_800;
    for (zone, now, today) in [
        ("Z", "2024-01-01T23:30:00Z", "2024-01-01"),
        ("+02:00", "2024-01-02T01:30:00+02:00", "2024-01-02"),
        (
            "Europe/Berlin",
            "2024-01-02T00:30:00@Europe/Berlin",
            "2024-01-02",
        ),
    ] {
        let at = now_in(around_midnight, zone);
        let value = |source: &str| evaluate_at(source, &Context::new([]), &at).value;
        assert_eq!(value("now()"), run(&format!(r#"@"{now}""#)), "{zone}");
        assert_eq!(value("today()"), run(&format!(r#"@"{today}""#)), "{zone}");
        assert_eq!(value("now() = now()"), Value::from(true), "{zone}");
    }
    // 10:00 in Berlin; the date of the subtraction is midnight UTC.
    let at = now_in(1_705_309_200, "Europe/Berlin");
    let result = evaluate_at("now() - today()", &Context::new([]), &at);
    assert_eq!(result.value, run(r#"@"PT9H""#));
    assert!(result.warnings.is_empty());

    // Without brackets these are variables.
    let variables = Context::new([("now".into(), 1.into()), ("today".into(), 2.into())]);
    assert_eq!(run_with("now + today", &variables).value, Value::from(3));
    for source in ["now(123)", "today(123)"] {
        assert_eq!(fail(source).0, CompileErrorKind::WrongArguments, "{source}");
    }
}

/// Plan test 40.
#[test]
fn time_of_now_against_a_literal() {
    let morning = 1_705_312_800; // 2024-01-15T10:00:00Z
    let night = 1_705_359_600; // 2024-01-15T23:00:00Z
    let after = r#"time(now()) >= @"08:00:00Z""#;
    for (seconds, zone, expected) in [
        (morning, "Z", Value::from(true)),
        (morning, "UTC", Value::from(true)),
        (morning, "+01:00", Value::from(true)),
        (morning, "Europe/Berlin", Value::Null),
        (night, "Z", Value::from(true)),
        // 01:00+02:00, not wrapped.
        (night, "+02:00", Value::from(false)),
    ] {
        let result = evaluate_at(after, &Context::new([]), &now_in(seconds, zone));
        assert_eq!(result.value, expected, "{seconds} {zone}");
        let warnings = usize::from(expected == Value::Null);
        assert_eq!(result.warnings.len(), warnings, "{zone}");
    }
    let result = evaluate_at(
        r#"time(now()) >= @"08:00:00@Europe/Berlin""#,
        &Context::new([]),
        &now_in(morning, "Europe/Berlin"),
    );
    assert_eq!(result.value, Value::from(true));
}

/// Temporal values as instants, for typed targets (ADR-0036 point 5).
#[test]
fn a_date_and_time_has_an_instant_in_a_zone() {
    let berlin: DefaultZone = "Europe/Berlin".parse().unwrap();
    let instant = |text: &str| {
        text.parse::<DateTime>()
            .unwrap()
            .unix_time(&berlin)
            .unwrap()
    };
    assert_eq!(instant("1970-01-01T00:00:00Z"), (0, 0));
    assert_eq!(instant("1970-01-01T01:00:00+01:00"), (0, 0));
    // Local: the given zone.
    assert_eq!(instant("1970-01-01T01:00:00"), (0, 0));
    assert_eq!(instant("1969-12-31T23:59:59.5Z"), (0, -500_000_000));
    // A local time that the zone skips moves forward (ADR-0035).
    assert_eq!(
        instant("2026-03-29T02:30:00"),
        instant("2026-03-29T03:30:00+02:00")
    );
}

#[test]
fn a_date_starts_at_a_local_midnight() {
    let date: Date = "2026-01-02".parse().unwrap();
    assert_eq!(date.midnight().to_string(), "2026-01-02T00:00:00");
}
