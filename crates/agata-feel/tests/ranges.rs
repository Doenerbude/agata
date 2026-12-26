//! The range functions (DMN-2, DMN 1.3 table 78).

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

/// Each call is `true` or `false`, without warnings.
#[track_caller]
fn decides(expected: bool, sources: &[&str]) {
    let expected = expected.to_string();
    for source in sources {
        gives(&[(source, &expected)]);
    }
}

/// Every pair of the ranges with ends from 1 to 4, open and closed, against
/// the formulas of the standard written out for one range at a time.
#[test]
fn relations_of_two_ranges_follow_the_formulas() {
    #[derive(Clone, Copy)]
    struct R {
        s: i64,
        si: bool,
        e: i64,
        ei: bool,
    }
    let mut ranges = Vec::new();
    for s in 1..4 {
        for e in s + 1..5 {
            for (si, ei) in [(true, true), (true, false), (false, true), (false, false)] {
                ranges.push(R { s, si, e, ei });
            }
        }
    }
    let text = |r: R| {
        let open = if r.si { '[' } else { '(' };
        let close = if r.ei { ']' } else { ')' };
        format!("{open}{}..{}{close}", r.s, r.e)
    };
    type Formula = fn(R, R) -> bool;
    let before: Formula = |a, b| a.e < b.s || (!(a.ei && b.si) && a.e == b.s);
    let meets: Formula = |a, b| a.ei && b.si && a.e == b.s;
    let overlaps: Formula = |a, b| {
        (a.e > b.s || (a.e == b.s && a.ei && b.si)) && (a.s < b.e || (a.s == b.e && a.si && b.ei))
    };
    let overlaps_before: Formula = |a, b| {
        (a.s < b.s || (a.s == b.s && a.si && !b.si))
            && (a.e > b.s || (a.e == b.s && a.ei && b.si))
            && (a.e < b.e || (a.e == b.e && (!a.ei || b.ei)))
    };
    let finishes: Formula =
        |a, b| a.ei == b.ei && a.e == b.e && (a.s > b.s || (a.s == b.s && (!a.si || b.si)));
    let includes: Formula = |a, b| {
        (a.s < b.s || (a.s == b.s && (a.si || !b.si)))
            && (a.e > b.e || (a.e == b.e && (a.ei || !b.ei)))
    };
    let starts: Formula =
        |a, b| a.s == b.s && a.si == b.si && (a.e < b.e || (a.e == b.e && (!a.ei || b.ei)));
    let coincides: Formula = |a, b| a.s == b.s && a.si == b.si && a.e == b.e && a.ei == b.ei;
    for &a in &ranges {
        for &b in &ranges {
            for (name, inverse, formula) in [
                ("before", "after", before),
                ("meets", "met by", meets),
                ("overlaps", "overlaps", overlaps),
                ("overlaps before", "overlaps after", overlaps_before),
                ("finishes", "finished by", finishes),
                ("includes", "during", includes),
                ("starts", "started by", starts),
                ("coincides", "coincides", coincides),
            ] {
                let expected = formula(a, b);
                let (a, b) = (text(a), text(b));
                decides(
                    expected,
                    &[
                        &format!("{name}({a}, {b})"),
                        &format!("{inverse}({b}, {a})"),
                        &format!("{name}(range1: {a}, range2: {b})"),
                        &format!("{name}(range2: {b}, range1: {a})"),
                    ],
                );
            }
        }
    }
}

#[test]
fn before_and_after_with_points() {
    decides(
        true,
        &[
            "before(1, 2)",
            "before(point1: 1, point2: 2)",
            "before(point2: 2, point1: 1)",
            "before(1, [2..3])",
            "before(1, (1..3])",
            "before([1..2], 3)",
            "before([1..2), 2)",
            "after(2, 1)",
            "after(3, [1..2])",
            "after(2, [1..2))",
            "after([2..3], 1)",
            "after((1..3], 1)",
        ],
    );
    decides(
        false,
        &[
            "before(1, 1)",
            "before(1, [1..3])",
            "before([1..2], 2)",
            "after(1, 1)",
            "after(2, [1..2])",
            "after([1..3], 1)",
        ],
    );
}

/// `point` and `range` name both forms, so the written order counts.
#[test]
fn point_and_range_by_name_keep_the_written_order() {
    decides(
        true,
        &[
            "before(point: 1, range: [2..3])",
            "before(range: [1..2], point: 3)",
            "after(point: 3, range: [1..2])",
            "after(range: [2..3], point: 1)",
        ],
    );
    decides(
        false,
        &[
            "before(range: [2..3], point: 1)",
            "after(range: [1..2], point: 3)",
        ],
    );
    // Only one form has these, in any order.
    decides(
        true,
        &[
            "during(range: [1..3], point: 2)",
            "includes(point: 2, range: [1..3])",
            "starts(range: [1..3], point: 1)",
            "started by(point: 1, range: [1..3])",
            "finishes(range: [1..3], point: 3)",
            "finished by(point: 3, range: [1..3])",
        ],
    );
}

#[test]
fn points_in_and_at_the_ends_of_a_range() {
    decides(
        true,
        &[
            "includes([1..3], 1)",
            "includes([1..3], 3)",
            "includes((1..3), 2)",
            "during(1, [1..3])",
            "starts(1, [1..3])",
            "started by([1..3], 1)",
            "finishes(3, [1..3])",
            "finished by([1..3], 3)",
            "coincides(1, 1.0)",
            "coincides(point1: 1, point2: 1)",
        ],
    );
    decides(
        false,
        &[
            "includes((1..3], 1)",
            "includes([1..3), 3)",
            "includes([1..3], 4)",
            "during(3, [1..3))",
            "starts(1, (1..3])",
            "starts(2, [1..3])",
            "started by((1..3], 1)",
            "finishes(3, [1..3))",
            "finished by([1..3), 3)",
            "coincides(1, 2)",
        ],
    );
}

#[test]
fn every_ordered_type_has_ranges() {
    decides(
        true,
        &[
            r#"before("a", ["b".."c"])"#,
            r#"during(@"2026-12-22", [@"2026-01-01"..@"2026-12-31"])"#,
            r#"meets([@"PT1H"..@"PT2H"], [@"PT2H"..@"PT3H"])"#,
            r#"coincides(@"10:00:00Z", @"11:00:00+01:00")"#,
            r#"after(@"P2Y", @"P1Y")"#,
        ],
    );
}

/// `(< 5)` starts before every value and `(> 5)` ends after every value, as
/// for `in`.
#[test]
fn ranges_with_one_end() {
    decides(
        true,
        &[
            "includes((< 5), 1) = (1 in (< 5))",
            "includes((< 5), 1)",
            "during(9, (> 5))",
            "includes((< 5), (< 4))",
            "includes((<= 5), (< 5))",
            "includes((< 5), [1..5))",
            "before(1, (> 5))",
            "after(9, (< 5))",
            "before((< 5), (>= 5))",
            "coincides((< 5), (< 5))",
            "coincides((>= 5), (>= 5))",
            "overlaps([1..2], (> 1))",
            "overlaps((> 1), (< 5))",
            "overlaps((< 1), (< 5))",
            "overlaps before((< 5), (> 1))",
            "overlaps after((> 1), (< 5))",
            "meets((<= 5), (>= 5))",
            "met by((>= 5), (<= 5))",
            "starts(1, (>= 1))",
            "starts((< 4), (< 5))",
            "finishes(5, (<= 5))",
            "finishes((> 6), (> 5))",
        ],
    );
    decides(
        false,
        &[
            "includes((< 5), 9)",
            "includes((< 5), (> 1))",
            "includes([1..5], (< 5))",
            "before(1, (< 5))",
            "after(9, (> 5))",
            "before((> 5), (< 5))",
            "coincides((< 5), (<= 5))",
            "coincides((< 5), (> 5))",
            "coincides((< 5), [1..5])",
            "overlaps([1..2], (> 3))",
            "overlaps((< 1), (> 5))",
            // The far ends lie on opposite sides.
            "meets((> 5), (< 5))",
            "met by((< 5), (> 5))",
            "starts(1, (< 5))",
            "finishes(9, (> 5))",
        ],
    );
}

/// An end that cannot be compared leaves the result open, unless the rest
/// already makes it `false`.
#[test]
fn undecided_ends() {
    warns(
        WarningKind::TypeMismatch,
        &[
            "before(1, [null..5])",
            "includes((< null), 1)",
            "starts(1, (< null))",
            // A missing end does not hide that the types differ.
            r#"before("a", (< 5))"#,
            r#"starts("a", (< 5))"#,
            r#"coincides((< 5), (< "a"))"#,
            r#"before(@"10:00:00", (< @"11:00:00Z"))"#,
            r#"before(@"10:00:00", @"11:00:00Z")"#,
            r#"during(@"10:00:00", [@"09:00:00Z"..@"11:00:00Z"])"#,
        ],
    );
    decides(false, &["includes([null..5], 9)"]);
}

/// The names only choose the order. The form follows from the types.
#[test]
fn names_do_not_fix_the_types() {
    decides(
        true,
        &[
            "before(point: [1..2], range: 5)",
            "after(range1: 5, range2: [1..2])",
        ],
    );
}

#[test]
fn other_arguments_are_null() {
    warns(
        WarningKind::TypeMismatch,
        &[
            "before(null, 1)",
            "before(1, null)",
            "before([1..2], null)",
            r#"before(1, "a")"#,
            r#"before(1, ["a".."b"])"#,
            r#"overlaps([1..2], ["a".."b"])"#,
            "coincides(true, true)",
            "before([1], 2)",
            // Forms that the standard does not have.
            "meets(1, [1..2])",
            "overlaps(1, [1..2])",
            "overlaps before([1..2], 1)",
            "during([1..2], 1)",
            "includes(1, [1..2])",
            "starts([1..2], 1)",
            "started by(1, [1..2])",
            "finishes([1..2], 2)",
            "finished by(2, [1..2])",
            "includes(1, 1)",
            "starts(1, 1)",
            "coincides(1, [1..1])",
        ],
    );
}
