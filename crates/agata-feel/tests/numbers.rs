//! The number functions and fractional exponents (DMN-2, ADR-0034).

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
fn decimal_rounds_half_even_to_the_scale() {
    gives(&[
        ("decimal(1 / 3, 2)", "0.33"),
        ("decimal(1.5, 0)", "2"),
        ("decimal(2.5, 0)", "2"),
        ("decimal(-2.5, 0)", "-2"),
        ("decimal(1.035, 2)", "1.04"),
        ("decimal(1250, -2)", "1200"),
        ("decimal(1.25, 6176)", "1.25"),
        ("decimal(1.25, -6111)", "0"),
        // A fraction of the scale is cut off.
        ("decimal(1.25, 1.9)", "1.2"),
        ("decimal(n: 1.25, scale: 1)", "1.2"),
    ]);
    warns(
        WarningKind::NoResult,
        &["decimal(1, 6177)", "decimal(1, -6112)"],
    );
    warns(
        WarningKind::TypeMismatch,
        &["decimal(null, 1)", "decimal(1, null)", r#"decimal("1", 1)"#],
    );
}

#[test]
fn floor_and_ceiling_take_an_optional_scale() {
    gives(&[
        ("floor(1.5)", "1"),
        ("floor(-1.5)", "-2"),
        ("ceiling(1.5)", "2"),
        ("ceiling(-1.5)", "-1"),
        ("floor(-1.56, 1)", "-1.6"),
        ("ceiling(-1.56, 1)", "-1.5"),
        ("floor(n: 1.56, scale: 1)", "1.5"),
        ("ceiling(n: 1.5)", "2"),
    ]);
}

#[test]
fn round_functions_round_to_the_scale() {
    gives(&[
        ("round up(5.5, 0)", "6"),
        ("round up(-5.5, 0)", "-6"),
        ("round up(1.121, 2)", "1.13"),
        ("round down(5.5, 0)", "5"),
        ("round down(-5.5, 0)", "-5"),
        ("round half up(5.5, 0)", "6"),
        ("round half up(-5.5, 0)", "-6"),
        ("round half down(5.5, 0)", "5"),
        ("round half down(-5.5, 0)", "-5"),
        ("round half down(5.51, 0)", "6"),
        ("round up(n: 1.1, scale: 0)", "2"),
    ]);
}

/// A value far below the last kept digit still counts for the direction.
#[test]
fn rounding_tiny_values() {
    gives(&[
        ("floor(10 ** -6000)", "0"),
        ("floor(-(10 ** -6000))", "-1"),
        ("ceiling(10 ** -6000)", "1"),
        ("round up(-(10 ** -6000), 2)", "-0.01"),
        ("round half up(10 ** -6000, 2)", "0"),
        ("decimal(0.004, 2)", "0"),
        ("ceiling(0.004, 2)", "0.01"),
    ]);
}

#[test]
fn abs_of_numbers_and_durations() {
    gives(&[
        ("abs(-1.5)", "1.5"),
        ("abs(n: 1.5)", "1.5"),
        (r#"abs(duration("-P1D"))"#, r#"duration("P1D")"#),
        (r#"abs(duration("-P1Y"))"#, r#"duration("P1Y")"#),
        (r#"abs(duration("PT1H"))"#, r#"duration("PT1H")"#),
    ]);
    warns(WarningKind::TypeMismatch, &[r#"abs("1")"#, "abs(null)"]);
}

#[test]
fn modulo_has_the_sign_of_the_divisor() {
    gives(&[
        ("modulo(12, 5)", "2"),
        ("modulo(-12, 5)", "3"),
        ("modulo(12, -5)", "-3"),
        ("modulo(-12, -5)", "-2"),
        ("modulo(10.1, 4.5)", "1.1"),
        ("modulo(-10.1, 4.5)", "3.4"),
        ("modulo(10.1, -4.5)", "-3.4"),
        ("modulo(10, 2)", "0"),
        ("modulo(3, 10)", "3"),
        ("modulo(dividend: -3, divisor: 10)", "7"),
        // Exact, also with a quotient of thousands of digits.
        ("modulo(10 ** 6000, 7)", "1"),
        ("modulo(10 ** 6000, 0.7)", "0.3"),
    ]);
    warns(WarningKind::NoResult, &["modulo(1, 0)"]);
}

#[test]
fn square_roots() {
    gives(&[
        ("sqrt(16)", "4"),
        ("sqrt(0)", "0"),
        ("sqrt(0.25)", "0.5"),
        ("sqrt(2)", "1.414213562373095048801688724209698"),
        ("sqrt(number: 10 ** 6000)", "10 ** 3000"),
        ("sqrt(10 ** -6001)", "sqrt(10) * 10 ** -3001"),
    ]);
    warns(WarningKind::NoResult, &["sqrt(-1)"]);
}

#[test]
fn natural_logarithm_and_exponential() {
    gives(&[
        ("exp(0)", "1"),
        ("exp(1)", "2.718281828459045235360287471352662"),
        ("exp(-1)", "0.3678794411714423215955237701614609"),
        ("exp(number: 10 ** -100)", "1"),
        ("log(1)", "0"),
        ("log(10)", "2.302585092994045684017991454684364"),
        ("log(number: 0.5)", "-0.6931471805599453094172321214581766"),
        (
            "log(1 + 10 ** -33)",
            "9.999999999999999999999999999999995 * 10 ** -34",
        ),
        ("exp(-100000)", "0"),
    ]);
    warns(WarningKind::NoResult, &["log(0)", "log(-1)", "exp(100000)"]);
}

#[test]
fn fractional_exponents() {
    gives(&[
        ("4 ** 0.5", "2"),
        ("2 ** 0.5", "sqrt(2)"),
        ("100 ** -0.5", "0.1"),
        ("1 ** 0.5", "1"),
        ("0 ** 0.5", "0"),
        ("8 ** (1 / 3)", "2"),
        ("6.25 ** 1.5", "15.625"),
        // An exact result with a tie in the 35th digit goes to the even one.
        ("(300000000005 * 300000000005) ** 1.5", "300000000005 ** 3"),
        ("2 ** (10 ** -6000)", "1"),
        ("0.5 ** (10 ** 30)", "0"),
    ]);
    warns(
        WarningKind::NoResult,
        &["(-8) ** 0.5", "0 ** -0.5", "2 ** (10 ** 30)"],
    );
}

#[test]
fn odd_and_even() {
    gives(&[
        ("odd(3)", "true"),
        ("odd(-3)", "true"),
        ("odd(2)", "false"),
        ("odd(1.5)", "false"),
        ("even(2)", "true"),
        ("even(number: -4)", "true"),
        ("even(1.5)", "false"),
        ("even(10 ** 6000)", "true"),
        ("odd(10 ** 6000)", "false"),
    ]);
}

#[test]
fn number_reads_text_with_separators() {
    gives(&[
        (r#"number("1 000,5", " ", ",")"#, "1000.5"),
        (r#"number("1.000.000,5", ".", ",")"#, "1000000.5"),
        (r#"number("1,000.5", ",", ".")"#, "1000.5"),
        (r#"number("-12.5", null, ".")"#, "-12.5"),
        (r#"number("12.5", null, null)"#, "12.5"),
        (r#"number("1,000", ",", null)"#, "1000"),
        (
            r#"number(from: "1,5", grouping separator: null, decimal separator: ",")"#,
            "1.5",
        ),
    ]);
    warns(
        WarningKind::NoResult,
        &[
            r#"number("abc", null, ".")"#,
            r#"number("1.5", null, ",")"#,
            r#"number("1,5", ",", ",")"#,
            r#"number("1", ";", ".")"#,
            r#"number("1", null, ";")"#,
            r#"number("1e99999", null, ".")"#,
        ],
    );
    warns(
        WarningKind::TypeMismatch,
        &[r#"number(1, null, ".")"#, r#"number("1", 1, ".")"#],
    );
}

#[test]
fn zero_stays_zero_at_every_scale() {
    let functions = [
        "decimal",
        "floor",
        "ceiling",
        "round up",
        "round down",
        "round half up",
        "round half down",
    ];
    for function in functions {
        for scale in [-1, -2, -6111] {
            for zero in ["0", "1 - 1"] {
                gives(&[(&format!("{function}({zero}, {scale})"), "0")]);
            }
        }
    }
}

#[test]
fn negative_scales_round_before_the_point() {
    gives(&[
        ("floor(1234.5, -2)", "1200"),
        ("floor(-1234.5, -2)", "-1300"),
        ("ceiling(1234.5, -2)", "1300"),
        ("ceiling(-1234.5, -2)", "-1200"),
        ("round up(1201, -2)", "1300"),
        ("round up(-1201, -2)", "-1300"),
        ("round down(1299, -2)", "1200"),
        ("round down(-1299, -2)", "-1200"),
        ("round half up(1250, -2)", "1300"),
        ("round half up(-1250, -2)", "-1300"),
        ("round half down(1250, -2)", "1200"),
        ("round half down(-1250, -2)", "-1200"),
        ("ceiling(1, -2)", "100"),
        ("floor(-1, -2)", "-100"),
    ]);
}

/// Results that lie next to the middle between two numbers of 34 digits.
#[test]
fn series_and_powers_next_to_a_tie() {
    gives(&[
        ("exp(5 * 10 ** -34)", "1.000000000000000000000000000000001"),
        (
            "exp(-1.5 * 10 ** -34)",
            "0.9999999999999999999999999999999999",
        ),
        (
            "(1 + 3 * 10 ** -33) ** 0.5",
            "1.000000000000000000000000000000001",
        ),
        (
            "log(1 - 10 ** -33)",
            "-1.000000000000000000000000000000001 * 10 ** -33",
        ),
        ("4 ** 0.5", "2"),
        // 1 / 3 has 34 digits, so the root is a little below 10.
        ("1000 ** (1 / 3)", "9.999999999999999999999999999999998"),
    ]);
}

#[test]
fn a_number_with_a_fraction_is_neither_odd_nor_even() {
    gives(&[
        ("odd(-0.9999999999999999999999999999999999)", "false"),
        ("even(-0.9999999999999999999999999999999999)", "false"),
        ("even(-1.999999999999999999999999999999999)", "false"),
        ("odd(-1.5)", "false"),
        ("even(-2.5)", "false"),
    ]);
}
