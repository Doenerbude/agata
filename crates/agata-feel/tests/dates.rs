//! The functions for parts of a date (DMN-2, ADR-0042).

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
fn parts_of_a_date() {
    gives(&[
        (r#"day of year(@"2026-01-01")"#, "1"),
        (r#"day of year(@"2026-12-31")"#, "365"),
        (r#"day of year(@"2024-12-31")"#, "366"),
        (r#"day of year(date: @"2024-03-01")"#, "61"),
        (r#"day of week(@"2026-12-21")"#, r#""Monday""#),
        (r#"day of week(@"2026-12-22")"#, r#""Tuesday""#),
        (r#"day of week(@"2026-12-23")"#, r#""Wednesday""#),
        (r#"day of week(@"2026-12-24")"#, r#""Thursday""#),
        (r#"day of week(@"2026-12-25")"#, r#""Friday""#),
        (r#"day of week(@"2026-12-26")"#, r#""Saturday""#),
        (r#"day of week(date: @"2026-12-27")"#, r#""Sunday""#),
        (r#"month of year(date: @"2026-12-22")"#, r#""December""#),
        (
            r#"for m in 1..12 return substring(month of year(date(2026, m, 1)), 1, 3)"#,
            r#"["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]"#,
        ),
    ]);
}

/// The first days of January can belong to the last week of the old year, and
/// the last ones of December to the first week of the new one.
#[test]
fn week_of_year_is_the_iso_week() {
    gives(&[
        (r#"week of year(@"2026-01-01")"#, "1"),
        (r#"week of year(@"2025-12-29")"#, "1"),
        (r#"week of year(@"2025-12-28")"#, "52"),
        (r#"week of year(@"2027-01-01")"#, "53"),
        (r#"week of year(date: @"2005-01-01")"#, "53"),
    ]);
}

/// The local date counts, not the one in UTC.
#[test]
fn a_date_and_time_has_its_local_date() {
    for zone in ["", "Z", "+14:00", "-11:00", "@Europe/Berlin"] {
        for clock in ["00:00:00", "23:59:59"] {
            let value = format!(r#"@"2027-01-01T{clock}{zone}""#);
            gives(&[
                (&format!("day of year({value})"), "1"),
                (&format!("day of week({value})"), r#""Friday""#),
                (&format!("month of year({value})"), r#""January""#),
                (&format!("week of year({value})"), "53"),
            ]);
        }
    }
}

#[test]
fn the_first_and_last_dates_have_parts() {
    gives(&[
        (r#"day of year(@"9999-12-31")"#, "365"),
        (r#"day of week(@"9999-12-31")"#, r#""Friday""#),
        (r#"week of year(@"9999-12-31")"#, "52"),
        (r#"day of year(@"-9999-01-01")"#, "1"),
        (r#"week of year(@"-9999-01-01")"#, "1"),
    ]);
}

#[test]
fn only_dates_have_parts() {
    for name in [
        "day of year",
        "day of week",
        "month of year",
        "week of year",
    ] {
        for value in ["null", r#""2026-12-22""#, r#"@"10:00:00""#, "2026", "[]"] {
            warns(WarningKind::TypeMismatch, &[&format!("{name}({value})")]);
        }
    }
}
