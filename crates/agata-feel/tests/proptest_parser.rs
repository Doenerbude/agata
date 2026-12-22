//! Random input never panics, and errors point into the source (NFR-15).

use agata_feel::{
    Context, Date, DateTime, DaysTimeDuration, DefaultZone, EvalContext, Limits, Names, Now, Time,
    Value, YearsMonthsDuration, compile,
};
use proptest::prelude::*;

/// A fixed time: the start of 1970 UTC.
fn epoch() -> Now {
    Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap()
}

fn check(source: &str) {
    let limits = Limits::default();
    let names = Names::new(["first name", "a-b"]);
    match compile(source, &names, &limits) {
        Ok(expr) => {
            let variables = Context::new([("a".into(), 1.into())]);
            let cx = EvalContext {
                variables: &variables,
                limits: &limits,
                now: &epoch(),
            };
            if let Ok(result) = expr.evaluate(&cx) {
                for w in result.warnings {
                    assert!(source.get(w.span.clone()).is_some(), "{source:?} {w:?}");
                }
            }
        }
        Err(e) => assert!(source.get(e.span.clone()).is_some(), "{source:?} {e:?}"),
    }
}

/// Values at the ends of every range, and random ones in between.
fn values() -> impl Strategy<Value = Value> {
    fn parsed<T>(text: &str) -> Value
    where
        T: std::str::FromStr<Err: std::fmt::Debug> + Into<Value>,
    {
        text.parse::<T>().unwrap().into()
    }
    let extreme = prop::sample::select(vec![
        Value::Null,
        true.into(),
        "s".into(),
        0.into(),
        (-1).into(),
        i64::MAX.into(),
        parsed::<agata_feel::Number>("1e6144"),
        parsed::<agata_feel::Number>("-1e-6143"),
        parsed::<agata_feel::Number>("0.9999999999999999999999999999999999"),
        parsed::<Date>("-9999-01-01"),
        parsed::<Date>("9999-12-31"),
        parsed::<Time>("00:00:00"),
        parsed::<Time>("23:59:59.999999999-14:00"),
        parsed::<Time>("00:00:00@Europe/Berlin"),
        parsed::<DateTime>("-9999-01-01T00:00:00"),
        parsed::<DateTime>("-9999-01-01T00:00:00+14:00"),
        parsed::<DateTime>("9999-12-31T23:59:59-14:00"),
        parsed::<DateTime>("9999-12-31T23:59:59@Europe/Berlin"),
        parsed::<DateTime>("-9999-01-01T00:00:00@Pacific/Kiritimati"),
        parsed::<DaysTimeDuration>("PT0S"),
        parsed::<DaysTimeDuration>("PT9223372036854775807.999999999S"),
        parsed::<DaysTimeDuration>("-PT9223372036854775808.999999999S"),
        parsed::<YearsMonthsDuration>("P0M"),
        parsed::<YearsMonthsDuration>("P9223372036854775807M"),
        parsed::<YearsMonthsDuration>("-P9223372036854775808M"),
    ]);
    let zone = prop::sample::select(vec!["", "Z", "-14:00", "+05:45", "@Europe/Berlin"]);
    let date = (-9999..=9999_i32, 1..=12_u8, 1..=28_u8).prop_map(|(year, month, day)| {
        let sign = if year < 0 { "-" } else { "" };
        let year = year.unsigned_abs();
        parsed::<Date>(&format!("{sign}{year:04}-{month:02}-{day:02}"))
    });
    let time = (
        0..24_u8,
        0..60_u8,
        0..60_u8,
        0..1_000_000_000_u32,
        zone.clone(),
    )
        .prop_map(|(hour, minute, second, nanos, zone)| {
            parsed::<Time>(&format!(
                "{hour:02}:{minute:02}:{second:02}.{nanos:09}{zone}"
            ))
        });
    let date_time = (-9999..=9999_i32, 1..=12_u8, 1..=28_u8, 0..24_u8, zone).prop_map(
        |(year, month, day, hour, zone)| {
            let sign = if year < 0 { "-" } else { "" };
            let year = year.unsigned_abs();
            parsed::<DateTime>(&format!(
                "{sign}{year:04}-{month:02}-{day:02}T{hour:02}:30:00{zone}"
            ))
        },
    );
    prop_oneof![
        extreme,
        date,
        time,
        date_time,
        any::<i64>().prop_map(Value::from),
        any::<i64>().prop_map(|n| parsed::<DaysTimeDuration>(&format!(
            "{}PT{}S",
            if n < 0 { "-" } else { "" },
            n.unsigned_abs()
        ))),
        any::<i32>().prop_map(|n| parsed::<YearsMonthsDuration>(&format!(
            "{}P{}M",
            if n < 0 { "-" } else { "" },
            n.unsigned_abs()
        ))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn arbitrary_text(source in any::<String>()) {
        check(&source);
    }

    #[test]
    fn token_soup(tokens in prop::collection::vec(prop::sample::select(vec![
        "1", "2.5", "1e6144", "1e-6143", "0", "\"s\"", "\"é\"", "a", "x", "`q r`", "first name",
        "a-b", "+", "-", "*", "/", "**", "=", "!=", "<", ">=", "(", ")", "[", "]", "{", "}", ",",
        ":", ".", "..", "in", "between", "and", "or", "not(", "if", "then", "else", "null",
        "true", "k:", "//", "/*", "*/", "\n", "@", "é", "\\",
        "for", "some", "every", "return", "satisfies", "partial", "3", "9223372036854775807",
        "item", "instance", "of", "instance of", "list<", "context<a:", "range", "function<", "->",
        "date and time", "Any",
    ]), 0..40)) {
        check(&tokens.join(" "));
        check(&tokens.concat());
    }

    #[test]
    fn temporal_arithmetic_never_panics(a in values(), b in values()) {
        let limits = Limits::default();
        let variables = Context::new([("a".into(), a), ("b".into(), b)]);
        let cx = EvalContext {
            variables: &variables,
            limits: &limits,
            now: &epoch(),
        };
        for source in [
            "a + b", "b + a", "a - b", "b - a", "a * b", "b * a", "a / b", "b / a", "a ** b",
            "-a", "-b", "a + b - a", "a = b", "a < b",
            "some x in a..b satisfies true", "some x in (a..b) satisfies x = b and false or true",
            "is(a, b)", "is(a, a)", "before(a, b)", "after(a, [b..a])", "overlaps([a..b], (b..a))",
            "includes([a..b], a)", "coincides(a, b)", "day of year(a)", "day of week(a)",
            "month of year(a)", "week of year(a)",
        ] {
            let expr = compile(source, &Names::default(), &limits).unwrap();
            let result = expr.evaluate(&cx).unwrap();
            // A result prints, whatever it is.
            let _ = format!("{:?}", result.value);
        }
    }
}
