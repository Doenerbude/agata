//! `for`, `some` and `every` (DMN-2; ADR-0036, ADR-0037).

use agata_feel::{
    CompileErrorKind, Context, DefaultZone, EvalContext, Evaluated, Limits, Names, Now, Value,
    WarningKind, compile,
};

fn run_with(source: &str, variables: &Context) -> Evaluated {
    let limits = Limits::default();
    let expr = compile(source, &Names::default(), &limits)
        .unwrap_or_else(|e| panic!("{source}: {e} at {:?}", e.span));
    let now = Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap();
    expr.evaluate(&EvalContext {
        variables,
        limits: &limits,
        now: &now,
    })
    .unwrap_or_else(|e| panic!("{source}: {e}"))
}

fn run(source: &str) -> Value {
    run_with(source, &Context::new([])).value
}

/// Both expressions have the same value, without warnings.
#[track_caller]
fn same(source: &str, expected: &str) {
    let result = run_with(source, &Context::new([]));
    assert_eq!(result.warnings, [], "{source}");
    assert_eq!(result.value, run(expected), "{source} should be {expected}");
}

#[track_caller]
fn null_with_warning(source: &str) {
    let result = run_with(source, &Context::new([]));
    assert_eq!(result.value, Value::Null, "{source}");
    assert_eq!(result.warnings.len(), 1, "{source}: {:?}", result.warnings);
    assert_eq!(
        result.warnings[0].kind,
        WarningKind::TypeMismatch,
        "{source}"
    );
}

#[test]
fn for_over_lists() {
    same("for x in [1, 2, 3] return x * 2", "[2, 4, 6]");
    same("for x in [] return x", "[]");
    same("for x in [null, \"a\"] return x", "[null, \"a\"]");
    same("for x in [[1], [2, 3]] return x", "[[1], [2, 3]]");
    same("(for x in [1] return x)", "[1]");
    same("{a: for x in [1] return x + 1}.a", "[2]");
    same(
        "for x in [1, 2] return if x = 1 then \"one\" else \"more\"",
        "[\"one\", \"more\"]",
    );
}

#[test]
fn for_over_ranges_of_whole_numbers() {
    same("for i in 1..3 return i", "[1, 2, 3]");
    same("for i in 3..1 return i", "[3, 2, 1]");
    same("for i in -1..1 return i", "[-1, 0, 1]");
    same("for i in 2..2 return i", "[2]");
    same("for i in 1 + 1..2 * 2 return i", "[2, 3, 4]");
    same("for i in [1..3] return i", "[1, 2, 3]");
    same("for i in (1..3) return i", "[2]");
    same("for i in [1..3) return i", "[1, 2]");
    same("for i in (1..1) return i", "[]");
    same("for i in [1..1) return i", "[]");
    same("for i in (1..2) return i", "[]");
    same("{r: [1..2], x: for i in r return i}.x", "[1, 2]");
    same(
        "for i in 9223372036854775806..9223372036854775807 return i",
        "[9223372036854775806, 9223372036854775807]",
    );
    same(
        "for i in -9223372036854775807..-9223372036854775808 return i",
        "[-9223372036854775807, -9223372036854775808]",
    );
    same(
        "for i in 9223372036854775807..9223372036854775807 return i",
        "[9223372036854775807]",
    );
    same(
        "for i in -9223372036854775808..-9223372036854775808 return i",
        "[-9223372036854775808]",
    );
}

/// Only `a..b` counts down: a range value that runs downwards is invalid.
#[test]
fn a_range_value_that_runs_downwards_cannot_be_iterated() {
    for domain in [
        "[2..1]",
        "(3..1]",
        "[@\"2021-01-02\"..@\"2021-01-01\"]",
        "(@\"2021-01-03\"..@\"2021-01-01\")",
    ] {
        null_with_warning(&format!("for x in {domain} return x"));
        null_with_warning(&format!("some x in {domain} satisfies true"));
    }
}

#[test]
fn for_over_ranges_of_dates() {
    same(
        "for d in @\"2024-02-28\"..@\"2024-03-01\" return d",
        "[@\"2024-02-28\", @\"2024-02-29\", @\"2024-03-01\"]",
    );
    same(
        "for d in @\"2021-01-02\"..@\"2021-01-01\" return d",
        "[@\"2021-01-02\", @\"2021-01-01\"]",
    );
    same(
        "for d in (@\"2021-01-01\"..@\"2021-01-03\") return d",
        "[@\"2021-01-02\"]",
    );
    same(
        "for d in @\"9999-12-30\"..@\"9999-12-31\" return d",
        "[@\"9999-12-30\", @\"9999-12-31\"]",
    );
    same(
        "for d in @\"-9999-01-02\"..@\"-9999-01-01\" return d",
        "[@\"-9999-01-02\", @\"-9999-01-01\"]",
    );
}

#[test]
fn loop_variables_may_have_several_words() {
    same("for first item in [1] return first item", "[1]");
    same(
        "for first  item in [1, 2], next one in [first item] return next one",
        "[1, 2]",
    );
    same("some first item in [1] satisfies first item = 1", "true");
}

#[test]
fn several_variables_form_every_combination() {
    same(
        "for x in [1, 2], y in [10, 20] return x + y",
        "[11, 21, 12, 22]",
    );
    same("for x in [[1, 2], [3]], y in x return y", "[1, 2, 3]");
    same(
        "for x in 1..2, y in x..2 return [x, y]",
        "[[1, 1], [1, 2], [2, 2]]",
    );
    same("for x in [], y in 1..3 return 1", "[]");
    same("for x in 1..3, y in [] return 1", "[]");
}

#[test]
fn loop_variables_hide_outer_names_only_inside() {
    same("{x: 7, l: for x in [1] return x, y: x}.y", "7");
    same("{y: 5, l: for x in [y], y in [1] return x + y}.l", "[6]");
    // The domain of `y` sees the outer `y` in every round.
    same("{y: 5, l: for x in [1, 2], y in [y] return y}.l", "[5, 5]");
    same("for x in [1] return {x: 2, y: x}.y", "[2]");
    same("for x in [1] return for x in [x + 1] return x", "[[2]]");
    same("for `a b` in [1] return `a b`", "[1]");
}

#[test]
fn partial_holds_the_results_so_far() {
    same("for i in 1..3 return partial", "[[], [[]], [[], [[]]]]");
    same(
        "for i in 1..3 return string length(string(partial))",
        "[2, 3, 6]",
    );
    same("for i in 1..3 return {p: partial, n: i}.n", "[1, 2, 3]");
    same("for i in 1..3 return partial = []", "[true, false, false]");
    // Each variable combination sees all results before it.
    same(
        "for i in 1..2, j in 1..2 return for p in partial return 0",
        "[[], [0], [0, 0], [0, 0, 0]]",
    );
    same("for partial in [1, 2] return partial", "[1, 2]");
}

#[test]
fn partial_is_a_plain_name_elsewhere() {
    same("{partial: 1, a: partial + 1}.a", "2");
    same("{partial: 1, a: for x in [partial] return x}.a", "[1]");
    same("some partial in [true] satisfies partial", "true");
}

#[test]
fn some_and_every_use_ternary_logic() {
    for (list, some, every) in [
        ("[]", "false", "true"),
        ("[true]", "true", "true"),
        ("[false]", "false", "false"),
        ("[null]", "null", "null"),
        ("[true, false]", "true", "false"),
        ("[true, null]", "true", "null"),
        ("[false, null]", "null", "false"),
        ("[null, false, true]", "true", "false"),
    ] {
        same(&format!("some x in {list} satisfies x"), some);
        same(&format!("every x in {list} satisfies x"), every);
    }
}

#[test]
fn some_and_every_over_several_variables_and_ranges() {
    same("some x in [1, 2], y in [2, 3] satisfies x = y", "true");
    same("every x in [1, 2], y in [3, 4] satisfies x < y", "true");
    same("every x in [[1], [2]], y in x satisfies y > 1", "false");
    same("some i in 1..1000000000 satisfies i > 2", "true");
    same("every i in 1..1000000000 satisfies i < 2", "false");
}

#[test]
fn a_condition_that_is_no_boolean_counts_as_null() {
    let result = run_with("some x in [1, true] satisfies x", &Context::new([]));
    assert_eq!(result.value, Value::from(true));
    assert_eq!(result.warnings[0].kind, WarningKind::TypeMismatch);
    null_with_warning("every x in [\"a\", true] satisfies x");
}

#[test]
fn a_domain_that_cannot_be_iterated_gives_null() {
    for domain in [
        "null",
        "1",
        "\"abc\"",
        "{a: 1}",
        "1.5..3",
        "1..2.5",
        "null..1",
        "1..null",
        "\"a\"..\"c\"",
        "1..@\"2021-01-01\"",
        "1e30..1e31",
        "@\"2021-01-01T00:00:00\"..@\"2021-01-02T00:00:00\"",
        "@\"P1D\"..@\"P2D\"",
        "(< 3)",
        "(> 3)",
    ] {
        null_with_warning(&format!("for x in {domain} return x"));
        null_with_warning(&format!("some x in {domain} satisfies true"));
        null_with_warning(&format!("for x in [1], y in {domain} return 1"));
    }
}

#[test]
fn syntax_errors() {
    for source in [
        "for",
        "for x",
        "for x in",
        "for x in [1]",
        "for x in [1] return",
        "for x in [1], return 1",
        "for in [1] return 1",
        "for if in [1] return 1",
        "for true in [1] return 1",
        "for x in 1.. return 1",
        "for x in [1], x in [2] return 1",
        "for a b in [1], a  b in [2] return 1",
        "for a if in [1] return 1",
        "for a `b` in [1] return 1",
        "some x in [1]",
        "some x in [1] return x",
        "every x satisfies true",
        "1 + for x in [1] return x",
        "a.return",
    ] {
        let result = compile(source, &Names::default(), &Limits::default());
        if source == "a.return" {
            assert!(result.is_ok(), "keys may be reserved words");
        } else {
            assert_eq!(
                result.expect_err(source).kind,
                CompileErrorKind::Syntax,
                "{source}"
            );
        }
    }
}
