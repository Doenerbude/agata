//! Behavior of the FEEL core (ENG-12, DMN-2; ADR-0036, ADR-0038).

use agata_feel::{
    CompileErrorKind, Context, Date, DateTime, DaysTimeDuration, EvalContext, Evaluated, Limits,
    Names, Time, Value, WarningKind, YearsMonthsDuration, compile,
};

fn run_with(source: &str, variables: &Context) -> Evaluated {
    let limits = Limits::default();
    let expr = compile(source, &Names::default(), &limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span));
    expr.evaluate(&EvalContext {
        variables,
        limits: &limits,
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
        ("for x in y return x", Unsupported, 0..3),
        ("x[1]", Unsupported, 1..2),
        ("@\"99999-01-01\"", Unsupported, 0..14),
    ] {
        assert_eq!(fail(source), (kind, span), "{source}");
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
