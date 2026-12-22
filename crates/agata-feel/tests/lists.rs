//! The list functions (DMN-2, ADR-0034).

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
fn list_contains() {
    gives(&[
        ("list contains([1, 2, 3], 2)", "true"),
        ("list contains([1, 2, 3], 4)", "false"),
        ("list contains([1, null], null)", "true"),
        ("list contains([], null)", "false"),
        ("list contains([1, \"a\"], \"a\")", "true"),
        ("list contains([[1], [2]], [2])", "true"),
        ("list contains(list: [1], element: 1)", "true"),
        ("list contains(1, 1)", "true"),
        // A match decides, whatever cannot be compared.
        (
            r#"list contains([@"10:00:00", @"10:00:00Z"], @"10:00:00Z")"#,
            "true",
        ),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            "list contains(null, 1)",
            r#"list contains([@"10:00:00"], @"10:00:00Z")"#,
        ],
    );
}

#[test]
fn count() {
    gives(&[
        ("count([1, 2, null])", "3"),
        ("count([])", "0"),
        ("count(\"a\")", "1"),
        ("count(list: [1])", "1"),
    ]);
    warns(WarningKind::TypeMismatch, &["count(null)"]);
}

#[test]
fn min_and_max() {
    gives(&[
        ("min([3, 1, 2])", "1"),
        ("min(3, 1, 2)", "1"),
        ("max([3, 1, 2])", "3"),
        ("max(1, 3, 2)", "3"),
        ("max(7)", "7"),
        ("min(list: [2, 1])", "1"),
        (r#"min(["b", "a"])"#, r#""a""#),
        (r#"max(@"2026-01-01", @"2027-01-01")"#, r#"@"2027-01-01""#),
        (r#"max([@"PT1H", @"PT2H"])"#, r#"@"PT2H""#),
    ]);
    warns(WarningKind::NoResult, &["min([])", "max([])"]);
    warns(
        WarningKind::TypeMismatch,
        &[
            "min(null)",
            "max([1, null])",
            "max([1, \"a\"])",
            "min([true])",
            "min([[1]])",
            "min([1], [2])",
            r#"min(@"10:00:00", @"10:00:00Z")"#,
        ],
    );
}

#[test]
fn sum_is_rounded_once() {
    gives(&[
        ("sum([1, 2, 3])", "6"),
        ("sum(1, 2.5)", "3.5"),
        ("sum(4)", "4"),
        ("sum(0.1, 0.2)", "0.3"),
        ("sum([1, -1])", "0"),
        // Added one after the other, the ones would be lost.
        ("sum([10 ** 40, 1, 1, -(10 ** 40)])", "2"),
        (
            "sum([10 ** 6000, 10 ** -6000, -(10 ** 6000)])",
            "10 ** -6000",
        ),
        // 34 digits, a tie, and what decides it.
        (
            "sum([1000000000000000000000000000000000, 0.5])",
            "1000000000000000000000000000000000",
        ),
        (
            "sum([1000000000000000000000000000000000, 0.5, 10 ** -100])",
            "1000000000000000000000000000000001",
        ),
    ]);
    warns(
        WarningKind::NoResult,
        &["sum([])", "sum(9 * 10 ** 6144, 9 * 10 ** 6144)"],
    );
    warns(
        WarningKind::TypeMismatch,
        &["sum(null)", "sum([1, null])", "sum([1, \"a\"])"],
    );
}

#[test]
fn product() {
    gives(&[
        ("product([2, 3, 4])", "24"),
        ("product(2, 3, 4)", "24"),
        ("product([2, 0, 3])", "0"),
        ("product([-0.5, 3])", "-1.5"),
        // Only the result must be in range.
        (
            "product([10 ** 6000, 10 ** 6000, 10 ** -6000])",
            "10 ** 6000",
        ),
        ("product([1/3, 3])", "0.9999999999999999999999999999999999"),
    ]);
    warns(
        WarningKind::NoResult,
        &["product([])", "product(10 ** 6000, 10 ** 6000)"],
    );
    warns(
        WarningKind::TypeMismatch,
        &["product(null)", "product([0, null])"],
    );
}

#[test]
fn mean_and_median() {
    gives(&[
        ("mean([1, 2, 3])", "2"),
        ("mean(1, 2)", "1.5"),
        ("mean(1, 0, 0)", "1/3"),
        ("mean(-2, 0, 0)", "-2/3"),
        ("mean(9 * 10 ** 6144, 9 * 10 ** 6144)", "9 * 10 ** 6144"),
        ("mean([10 ** 6000, -(10 ** 6000), 3])", "1"),
        ("median([8, 2, 5, 3, 4])", "4"),
        ("median(6, 1, 2, 3)", "2.5"),
        ("median(9 * 10 ** 6144, 9 * 10 ** 6144)", "9 * 10 ** 6144"),
    ]);
    warns(WarningKind::NoResult, &["mean([])", "median([])"]);
    warns(
        WarningKind::TypeMismatch,
        &["mean([1, null])", "median([1, \"a\"])", "median(null)"],
    );
}

#[test]
fn stddev_of_a_sample() {
    gives(&[
        (
            "stddev([2, 4, 7, 5])",
            "2.081665999466132735282297706979931",
        ),
        ("stddev(1, 3)", "2 ** 0.5"),
        ("stddev(4, 4, 4)", "0"),
        ("stddev(1, 2, 3)", "1"),
        (
            "stddev(0, 3 * 10 ** 6000, 6 * 10 ** 6000)",
            "3 * 10 ** 6000",
        ),
        (
            "stddev(0, 3 * 10 ** -6000, 6 * 10 ** -6000)",
            "3 * 10 ** -6000",
        ),
        // The mean has more digits than a number.
        ("stddev([10 ** 50, 10 ** 50])", "0"),
        ("stddev([10 ** 33 + 1, 10 ** 33 + 2, 10 ** 33 + 3])", "1"),
    ]);
    warns(WarningKind::NoResult, &["stddev([])", "stddev(47)"]);
    warns(WarningKind::TypeMismatch, &["stddev([1, null])"]);
}

#[test]
fn mode() {
    gives(&[
        ("mode([6, 3, 9, 6, 6])", "[6]"),
        ("mode(6, 1, 9, 6, 1)", "[1, 6]"),
        ("mode([1.0, 2, 1, 2.0])", "[1, 2]"),
        ("mode([])", "[]"),
        ("mode(3)", "[3]"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &["mode(null)", "mode([1, null])", "mode([\"a\"])"],
    );
}

#[test]
fn all_and_any() {
    gives(&[
        ("all([true, true])", "true"),
        ("all(true, false)", "false"),
        ("all([false, null, true])", "false"),
        ("all([true, null])", "null"),
        ("all([])", "true"),
        ("all(true)", "true"),
        // `null` is an unknown condition here, as in a list.
        ("all(null)", "null"),
        ("any(null)", "null"),
        ("any([false, true])", "true"),
        ("any(false, false)", "false"),
        ("any([null, true])", "true"),
        ("any([false, null])", "null"),
        ("any([])", "false"),
    ]);
    warns(WarningKind::TypeMismatch, &["all([true, 1])", "any(\"a\")"]);
}

#[test]
fn sublist() {
    gives(&[
        ("sublist([4, 5, 6], 1, 2)", "[4, 5]"),
        ("sublist([4, 5, 6], 2)", "[5, 6]"),
        ("sublist([4, 5, 6], -2)", "[5, 6]"),
        ("sublist([4, 5, 6], -2, 1)", "[5]"),
        ("sublist([4, 5, 6], 2, 9)", "[5, 6]"),
        ("sublist([4, 5, 6], 2, 0)", "[]"),
        ("sublist([4, 5, 6], 9)", "[]"),
        ("sublist([4, 5, 6], -9)", "[4, 5, 6]"),
        ("sublist(list: [4, 5], start position: 2, length: 1)", "[5]"),
    ]);
    warns(
        WarningKind::NoResult,
        &["sublist([1], 0)", "sublist([1], 1, -1)"],
    );
    warns(
        WarningKind::TypeMismatch,
        &["sublist(null, 1)", "sublist([1], \"a\")"],
    );
}

#[test]
fn append_concatenate_and_reverse() {
    gives(&[
        ("append([1], 2, 3)", "[1, 2, 3]"),
        ("append([], null)", "[null]"),
        ("append([1], [2])", "[1, [2]]"),
        ("append(1, 2)", "[1, 2]"),
        ("append(list: [1], item: 2)", "[1, 2]"),
        ("concatenate([1, 2], [3], [])", "[1, 2, 3]"),
        ("concatenate([1], 2)", "[1, 2]"),
        ("concatenate([[1]], [null])", "[[1], null]"),
        ("reverse([1, 2, null])", "[null, 2, 1]"),
        ("reverse(list: [])", "[]"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &["append(null, 1)", "concatenate([1], null)", "reverse(null)"],
    );
}

#[test]
fn changes_at_a_position() {
    gives(&[
        ("insert before([1, 3], 1, 2)", "[2, 1, 3]"),
        ("insert before([1, 3], -1, 2)", "[1, 2, 3]"),
        (
            "insert before(list: [1], position: 1, newItem: null)",
            "[null, 1]",
        ),
        ("remove([1, 2, 3], 2)", "[1, 3]"),
        ("remove([1, 2, 3], -3)", "[2, 3]"),
        ("remove(list: [1], position: 1)", "[]"),
        ("list replace([1, 2, 3], 2, 9)", "[1, 9, 3]"),
        ("list replace([1, 2, 3], -1, null)", "[1, 2, null]"),
        (
            "list replace(list: [1], position: 1, newItem: [2])",
            "[[2]]",
        ),
    ]);
    for position in ["0", "4", "-4", "10 ** 6000"] {
        warns(
            WarningKind::NoResult,
            &[
                &format!("insert before([1, 2, 3], {position}, 9)"),
                &format!("remove([1, 2, 3], {position})"),
                &format!("list replace([1, 2, 3], {position}, 9)"),
            ],
        );
    }
    warns(
        WarningKind::TypeMismatch,
        &["remove([1], null)", "list replace(null, 1, 2)"],
    );
}

#[test]
fn index_of() {
    gives(&[
        ("index of([1, 2, 3, 2], 2)", "[2, 4]"),
        ("index of([1, null, \"a\"], null)", "[2]"),
        ("index of([1], 5)", "[]"),
        ("index of(list: [1], match: 1)", "[1]"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            "index of(null, 1)",
            r#"index of([@"10:00:00Z", @"10:00:00"], @"10:00:00Z")"#,
        ],
    );
}

#[test]
fn union_and_distinct_values_keep_the_first() {
    gives(&[
        ("union([1, 2], [2, 3], [1])", "[1, 2, 3]"),
        ("union([1, 1.0, null], [null])", "[1, null]"),
        ("distinct values([1, 2, 3, 2, 1])", "[1, 2, 3]"),
        (
            r#"distinct values([1, "1", [1], {a: 1}, {a: 1.0}, [1], null])"#,
            r#"[1, "1", [1], {a: 1}, null]"#,
        ),
        ("distinct values(list: [])", "[]"),
    ]);
    warns(
        WarningKind::TypeMismatch,
        &[
            "distinct values(null)",
            "union([1], null)",
            r#"distinct values([@"10:00:00", @"10:00:00Z"])"#,
        ],
    );
}

#[test]
fn flatten() {
    gives(&[
        ("flatten([[1, 2], [[3]], 4])", "[1, 2, 3, 4]"),
        ("flatten([[], [null, []], {a: [1]}])", "[null, {a: [1]}]"),
        ("flatten(1)", "[1]"),
    ]);
    warns(WarningKind::TypeMismatch, &["flatten(null)"]);
}
