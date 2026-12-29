//! Conversion between FEEL values and process variables (ENG-13, VAR-1;
//! ADR-0034 points 5 to 7, ADR-0048).

use std::sync::Arc;

use agata_engine::expr::ExprOptions;
use agata_engine::variable::{Variable, VariableError, VariableValue};
use agata_feel::{
    Bound, Context, Date, DateTime, DaysTimeDuration, LimitExceeded, Limits, List, Number, Range,
    Time, Value, YearsMonthsDuration,
};

use VariableValue as V;

fn number(text: &str) -> Value {
    Value::Number(text.parse().expect("a number"))
}

fn stored(value: &Value) -> Result<VariableValue, VariableError> {
    V::from_value(value, &ExprOptions::default())
}

/// The default options with room for `size` in a stored value.
fn max_size(size: usize) -> ExprOptions {
    ExprOptions {
        max_variable_size: size,
        ..ExprOptions::default()
    }
}

fn read(variable: &VariableValue) -> Result<Value, VariableError> {
    variable.to_value(&Limits::default())
}

fn context<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Context::new(entries.map(|(key, value)| (key.into(), value))).into()
}

#[track_caller]
fn round_trip(value: Value, variable: VariableValue) {
    assert_eq!(stored(&value).unwrap(), variable);
    assert_eq!(read(&variable).unwrap(), value);
}

#[test]
fn numbers_survive_the_round_trip() {
    for n in [0, -1, i64::MAX, i64::MIN] {
        round_trip(n.into(), V::Integer(n));
    }
    for (text, double) in [("0.1", 0.1), ("-2.5", -2.5), ("1e300", 1e300)] {
        round_trip(number(text), V::Double(double));
    }
}

#[test]
fn numbers_that_neither_fit_i64_nor_f64_are_decimals() {
    for text in [
        "9223372036854775809",
        "0.1000000000000000000000000000000001",
        "1234567890123456789012345678901234",
    ] {
        round_trip(number(text), V::Decimal(text.to_owned()));
    }
    // Beyond the range of `f64` in both directions.
    for text in ["1e400", "1e-400"] {
        let variable = stored(&number(text)).unwrap();
        assert_eq!(variable.type_tag(), "decimal", "{text}");
        assert_eq!(read(&variable).unwrap(), number(text), "{text}");
    }
}

#[test]
fn the_extreme_numbers_of_feel_survive() {
    for text in [
        "-9.999999999999999999999999999999999e6144",
        "-1.234567890123456789012345678901234e-6143",
    ] {
        let variable = stored(&number(text)).unwrap();
        assert_eq!(read(&variable).unwrap(), number(text));
    }
}

#[test]
fn stored_numbers_are_never_changed_silently() {
    for double in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(read(&V::Double(double)), Err(VariableError::NotFinite));
    }
    let long = "1".repeat(35);
    let huge = format!("0.{}1", "0".repeat(100_000));
    for text in [long.as_str(), "1e-7000", "1e7000", "abc", "", &huge] {
        assert_eq!(
            read(&V::Decimal(text.to_owned())),
            Err(VariableError::InvalidDecimal)
        );
    }
}

#[test]
fn null_booleans_and_strings_survive() {
    round_trip(Value::Null, V::Null);
    round_trip(true.into(), V::Bool(true));
    round_trip("Grüße".into(), V::String("Grüße".into()));
}

#[test]
fn dates_and_date_times_survive() {
    let date: Date = "2026-12-22".parse().unwrap();
    round_trip(date.into(), V::Date("2026-12-22".to_owned()));
    for text in [
        "2026-12-22T10:00:00",
        "2026-12-22T10:00:00.123456789Z",
        "-0044-03-15T12:00:00+01:00",
    ] {
        let date_time: DateTime = text.parse().unwrap();
        round_trip(date_time.into(), V::DateTime(text.to_owned()));
    }
}

/// ADR-0048: the instant is kept, the zone name is not.
#[test]
fn a_date_time_with_a_zone_name_is_stored_with_its_offset() {
    // The second 02:30 of this night exists only with its offset.
    for (input, expected) in [
        (
            "2026-07-01T10:00:00@Europe/Berlin",
            "2026-07-01T10:00:00+02:00",
        ),
        (
            "2026-10-25T02:30:00@Europe/Berlin",
            "2026-10-25T02:30:00+02:00",
        ),
        // Local mean time has an offset with seconds.
        (
            "1800-01-01T00:00:00@Europe/Berlin",
            "1800-01-01T00:00:00+00:53:28",
        ),
    ] {
        let original: DateTime = input.parse().unwrap();
        let variable = stored(&original.clone().into()).unwrap();
        assert_eq!(variable, V::DateTime(expected.to_owned()), "{input}");
        let Value::DateTime(back) = read(&variable).unwrap() else {
            panic!("not a date and time");
        };
        let zone = "Z".parse().unwrap();
        assert_eq!(back.unix_time(&zone), original.unix_time(&zone));
    }
}

#[test]
fn times_and_durations_are_stored_as_iso_8601_text() {
    let time: Time = "10:30:00+02:00".parse().unwrap();
    let days: DaysTimeDuration = "PT36H".parse().unwrap();
    let months: YearsMonthsDuration = "-P14M".parse().unwrap();
    for (value, text) in [
        (Value::from(time), "10:30:00+02:00"),
        (days.into(), "P1DT12H"),
        (months.into(), "-P1Y2M"),
    ] {
        assert_eq!(stored(&value).unwrap(), V::String(text.into()));
    }
    let zoned: Time = "10:00:00@Europe/Berlin".parse().unwrap();
    assert_eq!(stored(&zoned.into()), Err(VariableError::TimeWithZone));
}

#[test]
fn lists_and_nested_contexts_keep_the_type_of_every_entry() {
    let date: Date = "2026-12-22".parse().unwrap();
    let decimal = "0.1000000000000000000000000000000001";
    let value = context([
        ("b", List::new([1.into(), Value::Null]).into()),
        ("a", context([("day", date.into()), ("x", number(decimal))])),
        ("empty", List::new([]).into()),
    ]);
    let variable = V::Object(vec![
        ("b".to_owned(), V::List(vec![V::Integer(1), V::Null])),
        (
            "a".to_owned(),
            V::Object(vec![
                ("day".to_owned(), V::Date("2026-12-22".to_owned())),
                ("x".to_owned(), V::Decimal(decimal.to_owned())),
            ]),
        ),
        ("empty".to_owned(), V::List(Vec::new())),
    ]);
    assert_eq!(variable.type_tag(), "json");
    round_trip(value, variable);
}

#[test]
fn each_variable_has_the_tag_of_the_architecture() {
    for (variable, tag) in [
        (V::Null, "null"),
        (V::Bool(true), "bool"),
        (V::String("".into()), "string"),
        (V::Integer(1), "number"),
        (V::Double(1.5), "number"),
        (V::Decimal("1".to_owned()), "decimal"),
        (V::Date("2026-01-01".to_owned()), "date"),
        (V::DateTime("2026-01-01T00:00:00".to_owned()), "datetime"),
        (V::List(Vec::new()), "json"),
        (V::Object(Vec::new()), "json"),
    ] {
        assert_eq!(variable.type_tag(), tag);
    }
}

#[test]
fn a_range_cannot_be_stored_at_any_depth() {
    let range: Value = Value::Range(Range::new(Bound::Unbounded, Bound::Included(1.into())).into());
    let nested = context([("a", List::new([range.clone()]).into())]);
    for value in [range, nested] {
        assert_eq!(stored(&value), Err(VariableError::UnsupportedType("range")));
    }
}

/// PostgreSQL stores no U+0000 in `jsonb`.
#[test]
fn a_nul_character_cannot_be_stored() {
    for value in [
        Value::from("a\0"),
        List::new(["\0".into()]).into(),
        context([("\0", 1.into())]),
    ] {
        assert_eq!(stored(&value), Err(VariableError::NulCharacter));
    }
}

#[test]
fn text_that_is_no_date_is_an_error() {
    for variable in [
        V::Date("2026-02-30".to_owned()),
        V::Date("2026-01-01T00:00:00".to_owned()),
        V::DateTime("secret".to_owned()),
        // Only the text of a due date can be in these forms (ADR-0047).
        V::DateTime("2026-01-01T00:00".to_owned()),
        V::DateTime("2026-01-01T00:00:00+0100".to_owned()),
        V::DateTime("P1D".to_owned()),
        V::List(vec![V::DateTime("secret".to_owned())]),
    ] {
        let error = read(&variable).unwrap_err();
        assert!(matches!(error, VariableError::InvalidDate(_)), "{error}");
        assert!(!error.to_string().contains("secret"), "{error}");
    }
}

#[test]
fn a_key_that_appears_twice_is_an_error() {
    let object = V::Object(vec![
        ("a".to_owned(), V::Integer(1)),
        ("a".to_owned(), V::Integer(2)),
    ]);
    assert_eq!(read(&object), Err(VariableError::DuplicateKey));
}

/// ADR-0037, in both directions. `depth` lists around a number.
#[test]
fn the_depth_is_limited() {
    let limits = Limits {
        max_value_depth: 3,
        ..Limits::default()
    };
    let options = ExprOptions {
        limits: limits.clone(),
        ..ExprOptions::default()
    };
    let too_deep = Err(VariableError::Limit(LimitExceeded::ValueDepth));
    let mut value = Value::from(1);
    let mut variable = V::Integer(1);
    for depth in 1..=4 {
        value = List::new([value]).into();
        variable = V::List(vec![variable]);
        let stored = V::from_value(&value, &options);
        let read = variable.to_value(&limits).map(|_| ());
        if depth <= 3 {
            assert_eq!(stored, Ok(variable.clone()));
            assert_eq!(read, Ok(()));
        } else {
            assert_eq!(stored, too_deep);
            assert_eq!(read, too_deep.clone().map(|_| ()));
        }
    }
}

#[test]
fn a_very_deep_value_does_not_overflow_the_stack() {
    let mut value = Value::from(1);
    let mut variable = V::Integer(1);
    for _ in 0..2_000 {
        value = List::new([value]).into();
        variable = V::Object(vec![("a".to_owned(), variable)]);
    }
    let too_deep = VariableError::Limit(LimitExceeded::ValueDepth);
    assert_eq!(stored(&value), Err(too_deep.clone()));
    assert_eq!(read(&variable), Err(too_deep));
}

/// ADR-0048: storing has a size limit of its own.
#[test]
fn the_size_of_a_stored_value_is_limited() {
    let options = max_size(1000);
    let too_large = Err(VariableError::TooLarge { max: 1000 });
    // A value counts 16 and the length of its text.
    let fits = "x".repeat(984);
    assert_eq!(
        V::from_value(&fits.as_str().into(), &options),
        Ok(V::String(fits.into()))
    );
    let text = "x".repeat(985);
    // 2^40 entries, though parts are shared.
    let mut shared = Value::from(1);
    for _ in 0..40 {
        shared = List::new([shared.clone(), shared]).into();
    }
    for value in [
        Value::from(text.as_str()),
        context([(text.as_str(), 1.into())]),
        List::new((0..100).map(Value::from)).into(),
        // Short in FEEL, but long when written out.
        number("1e6000"),
        shared,
    ] {
        assert_eq!(V::from_value(&value, &options), too_large);
    }
}

#[test]
fn the_default_size_limit_is_16_mib() {
    assert_eq!(ExprOptions::default().max_variable_size, 16 * 1024 * 1024);
    let message = VariableError::TooLarge { max: 1000 }.to_string();
    assert_eq!(message, "the value is larger than 1000 bytes");
}

/// ADR-0059: neither reading a variable nor storing a text again copies it.
#[test]
fn a_variable_is_shared_and_not_copied() {
    let limits = Limits::default();
    let text = V::String("x".repeat(1024).into());
    let variable = Variable::new(text, &limits).unwrap();
    let (V::String(kept), Value::String(first)) = (&**variable.stored(), variable.value()) else {
        panic!("{variable:?}");
    };
    assert!(Arc::ptr_eq(kept, first));
    let Ok(V::String(again)) = stored(variable.value()) else {
        panic!("{variable:?}");
    };
    assert!(Arc::ptr_eq(kept, &again));

    let object = V::Object(vec![("a".to_owned(), V::List(vec![V::Integer(1)]))]);
    let variable = Variable::new(Arc::new(object), &limits).unwrap();
    let copy = variable.clone();
    assert!(Arc::ptr_eq(variable.stored(), copy.stored()));
    let (Value::Context(a), Value::Context(b)) = (variable.value(), copy.value()) else {
        panic!("{variable:?}");
    };
    assert!(std::ptr::eq(a.entries(), b.entries()));

    let invalid = Variable::new(V::Date("no date".to_owned()), &limits);
    assert!(matches!(invalid, Err(VariableError::InvalidDate(_))));
}

/// VAR-5: a value cannot reach a log this way.
#[test]
fn debug_shows_the_type_and_not_the_value() {
    let text = V::String("secret".into());
    let object = V::Object(vec![("secret".to_owned(), text.clone())]);
    for (value, tag) in [(text, "string"), (object, "json")] {
        assert_eq!(format!("{value:?}"), format!("VariableValue({tag})"));
        let variable = Variable::new(value, &Limits::default()).unwrap();
        assert_eq!(format!("{variable:?}"), format!("Variable({tag})"));
    }
}

/// ADR-0037: input variables do not count towards `max_value_weight`.
#[test]
fn reading_has_no_size_limit() {
    let text = "x".repeat(5 * 1024 * 1024);
    let variable = V::Object(vec![("a".to_owned(), V::String(text.as_str().into()))]);
    let limits = Limits {
        max_value_weight: 1,
        ..Limits::default()
    };
    assert_eq!(
        variable.to_value(&limits),
        Ok(context([("a", text.as_str().into())]))
    );
}

#[test]
fn an_offset_that_cannot_be_read_back_is_not_stored() {
    for input in [
        "1800-01-01T00:00:00@Asia/Manila",
        "1850-01-01T00:00:00@America/Juneau",
    ] {
        let date_time: DateTime = input.parse().unwrap();
        let value = List::new([date_time.into()]).into();
        assert_eq!(stored(&value), Err(VariableError::OffsetOutOfRange));
    }
}

/// A stored date and time is local or has an offset, and has a time.
#[test]
fn a_date_time_with_a_zone_name_or_without_a_time_is_not_read() {
    for text in ["2026-01-01T10:00:00@Europe/Berlin", "2026-01-01"] {
        let error = read(&V::DateTime(text.to_owned())).unwrap_err();
        assert!(matches!(error, VariableError::InvalidDate(_)), "{text}");
    }
}

#[test]
fn a_nul_character_is_not_read() {
    for variable in [
        V::String("a\0".into()),
        V::List(vec![V::String("\0".into())]),
        V::Object(vec![("\0".to_owned(), V::Null)]),
    ] {
        assert_eq!(read(&variable), Err(VariableError::NulCharacter));
    }
}

#[test]
fn integers_beyond_i64_are_decimals() {
    for text in ["9223372036854775808", "-9223372036854775809"] {
        round_trip(number(text), V::Decimal(text.to_owned()));
    }
}

#[test]
fn the_largest_and_smallest_doubles_survive() {
    for double in [f64::MAX, f64::MIN, f64::MIN_POSITIVE, 5e-324, -5e-324] {
        round_trip(number(&format!("{double:e}")), V::Double(double));
    }
}

#[test]
fn a_negative_zero_is_zero() {
    assert_eq!(read(&V::Double(-0.0)), Ok(Value::from(0)));
}

#[test]
fn dates_in_year_zero_and_before_survive() {
    for text in ["0000-02-29", "-0001-12-31", "-9999-01-01"] {
        let date: Date = text.parse().unwrap();
        round_trip(date.into(), V::Date(text.to_owned()));
    }
}

#[test]
fn a_number_is_decided_by_its_value() {
    let tiny: Number = "1.50".parse().unwrap();
    assert_eq!(stored(&tiny.into()), Ok(V::Double(1.5)));
}

/// The size of a value is what storing it counts (ADR-0048).
#[test]
fn the_size_is_the_smallest_limit_that_a_value_fits() {
    let entry = |key: &str, value| (key.to_owned(), value);
    let value = VariableValue::Object(vec![
        entry("null", VariableValue::Null),
        entry("text", VariableValue::String("four".into())),
        entry("date", VariableValue::Date("2026-01-15".into())),
        entry(
            "list",
            VariableValue::List(vec![VariableValue::Bool(true), VariableValue::Integer(12)]),
        ),
    ]);
    assert_eq!(value.size(), 11 * 16 + 4 * 4 + 4 + 10);
    let feel = value
        .to_value(&ExprOptions::default().limits)
        .expect("valid");
    let store = |max_variable_size| {
        let options = ExprOptions {
            max_variable_size,
            ..ExprOptions::default()
        };
        VariableValue::from_value(&feel, &options)
    };
    assert_eq!(store(value.size()), Ok(value.clone()));
    assert!(store(value.size() - 1).is_err());
}

/// Numbers count written out: `1e300` has 301 digits.
#[test]
fn the_size_of_a_number_is_that_of_its_plain_text() {
    for (double, plain) in [
        (1e300, 301),
        (-1e300, 302),
        (1.5e-10, "0.00000000015".len()),
        (-0.25, "-0.25".len()),
        (1234.5, "1234.5".len()),
        (1e19, 20),
        (12e18, 20),
        (f64::MAX, 309),
        // 0.000…5: 323 zeros after the point.
        (5e-324, 2 + 324),
    ] {
        assert_eq!(
            VariableValue::Double(double).size(),
            16 + plain,
            "{double:e}"
        );
    }
    let decimal = "0.1234567890123456789012345678901234";
    assert_eq!(
        VariableValue::Decimal(decimal.into()).size(),
        16 + decimal.len()
    );
}

/// `size` and `from_value` count the same, for all lengths of digits and
/// exponents.
#[test]
fn the_size_of_a_number_is_what_storing_it_counts() {
    let digits = "9182736455463728190123456789012345";
    for length in [1, 2, 3, 15, 16, 17, 18, 19, 20, 33, 34] {
        for exponent in (-340..=330).step_by(7).chain(-20..=20) {
            for sign in ["", "-"] {
                let text = format!("{sign}{}e{exponent}", &digits[..length]);
                let number: agata_feel::Number = text.parse().expect("a number");
                let value = Value::from(number);
                let store = |max_variable_size| {
                    let options = ExprOptions {
                        max_variable_size,
                        ..ExprOptions::default()
                    };
                    VariableValue::from_value(&value, &options)
                };
                let size = store(usize::MAX).expect("a variable").size();
                assert!(store(size).is_ok(), "{text}");
                assert!(store(size - 1).is_err(), "{text}");
            }
        }
    }
}
