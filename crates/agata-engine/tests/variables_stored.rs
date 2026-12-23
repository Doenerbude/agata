//! The stored form of variables (ADR-0065 points 1 and 2, VAR-1, NFR-15).

#[path = "common/stored_samples.rs"]
mod stored_samples;

use agata_engine::feel::{LimitExceeded, Limits};
use agata_engine::variable::{JsonError, Variable, VariableError, VariableValue as V};
use proptest::prelude::*;
use stored_samples::samples;

fn variable(value: V) -> Variable {
    Variable::new(value, &Limits::default()).expect("a valid value")
}

fn load(kind: &str, value: &str) -> Result<Variable, JsonError> {
    Variable::from_stored(kind, value, &Limits::default())
}

/// `==` does not see the sign of a zero.
fn same_bits(one: &V, other: &V) -> bool {
    match (one, other) {
        (V::Double(one), V::Double(other)) => one.to_bits() == other.to_bits(),
        (V::List(one), V::List(other)) => {
            one.len() == other.len() && one.iter().zip(other).all(|(a, b)| same_bits(a, b))
        }
        (V::Object(one), V::Object(other)) => {
            let same = |((a, one), (b, other)): (&(String, V), &(String, V))| {
                a == b && same_bits(one, other)
            };
            one.len() == other.len() && one.iter().zip(other).all(same)
        }
        _ => one == other,
    }
}

fn returns(value: V) {
    let variable = variable(value);
    let (kind, json) = (variable.stored().type_tag(), variable.to_stored());
    let loaded = load(kind, &json).unwrap_or_else(|error| panic!("{kind} {json}: {error}"));
    assert!(same_bits(loaded.stored(), variable.stored()), "{json}");
    assert!(loaded == variable, "{json}");
}

/// Databases have these rows: the bytes must never change.
#[test]
fn the_samples_do_not_change() {
    for (value, kind, json) in samples() {
        let variable = variable(value.clone());
        assert_eq!(variable.stored().type_tag(), kind);
        assert_eq!(variable.to_stored(), json);
        let loaded = load(kind, json).expect(json);
        assert!(same_bits(loaded.stored(), &value), "{json}");
        assert_eq!(loaded.written(""), variable.written(""), "{json}");
    }
}

#[test]
fn every_type_returns_alone_and_nested() {
    for (value, ..) in samples() {
        returns(V::List(vec![value.clone(), value.clone()]));
        returns(V::Object(vec![("k".into(), value.clone())]));
        returns(V::Object(vec![("k".into(), V::List(vec![value]))]));
    }
}

/// `jsonb` has no negative zero.
#[test]
fn a_negative_zero_becomes_zero() {
    assert_eq!(variable(V::Double(-0.0)).to_stored(), "0.0");
    for json in ["-0.0", "-0e0"] {
        let loaded = load("number", json).expect("a number");
        assert!(same_bits(loaded.stored(), &V::Double(0.0)), "{json}");
    }
}

/// What `jsonb` makes of numbers.
#[test]
fn numbers_can_be_written_out() {
    let large = format!("1{}", "0".repeat(300));
    let small = format!("0.{}5", "0".repeat(323));
    for (json, value) in [
        (large.as_str(), V::Double(1e300)),
        (&small, V::Double(5e-324)),
        ("10000000000000000000", V::Double(1e19)),
        ("1.50", V::Double(1.5)),
        ("5.000", V::Double(5.0)),
    ] {
        let loaded = load("number", json).expect(json);
        assert!(same_bits(loaded.stored(), &value), "{json}");
    }
}

fn nested(depth: u32, wrap: impl Fn(V) -> V) -> V {
    (1..depth).fold(wrap(V::Null), |inner, _| wrap(inner))
}

/// An object takes three levels of JSON for each of its own.
#[test]
fn the_depth_follows_the_option() {
    let list = |inner| V::List(vec![inner]);
    let object = |inner| V::Object(vec![("k".into(), inner)]);
    let default = Limits::default().max_value_depth;
    for max_value_depth in [1, 5, default, 300] {
        let limits = Limits {
            max_value_depth,
            ..Limits::default()
        };
        for value in [
            nested(max_value_depth, list),
            nested(max_value_depth, object),
        ] {
            let variable = Variable::new(value, &limits).expect("not too deep");
            let json = variable.to_stored();
            let loaded = Variable::from_stored("json", &json, &limits).expect("not too deep");
            assert!(loaded == variable);
            let less = Limits {
                max_value_depth: max_value_depth - 1,
                ..Limits::default()
            };
            let error = Variable::from_stored("json", &json, &less).expect_err("too deep");
            assert!(matches!(
                error,
                JsonError::Variable(VariableError::Limit(LimitExceeded::ValueDepth))
            ));
        }
    }
}

/// Deep JSON must not use up the stack, whatever it is.
#[test]
fn deep_json_is_an_error() {
    for (open, close) in [
        ("[", "]"),
        ("{\"object\":[[\"k\",", "]]}"),
        ("{\"x\":", "}"),
    ] {
        let json = format!("{}1{}", open.repeat(100_000), close.repeat(100_000));
        load("json", &json).expect_err("too deep");
    }
}

#[test]
fn damaged_rows_are_errors() {
    for (kind, json) in [
        ("", "null"),
        ("bytes-ref", "\"x\""),
        ("String", "\"x\""),
        ("null", "0"),
        ("bool", "null"),
        ("bool", "\"true\""),
        ("string", "1"),
        ("string", "[]"),
        ("number", "\"1\""),
        ("number", "12345678901234567890.5"),
        ("number", "1e400"),
        ("number", "{\"decimal\":\"1\"}"),
        ("decimal", "1.5"),
        ("decimal", "\"x\""),
        ("decimal", "{\"decimal\":\"1\"}"),
        ("date", "\"2026-02-30\""),
        ("date", "\"2026-01-01T00:00:00\""),
        ("datetime", "\"2026-01-01\""),
        ("datetime", "\"2026-01-01T00:00:00@Europe/Berlin\""),
        ("datetime", "null"),
        ("json", "null"),
        ("json", "\"x\""),
        ("json", "{\"date\":\"2026-01-01\"}"),
        ("json", "{}"),
        ("json", "{\"a\":1}"),
        ("json", "{\"object\":{}}"),
        ("json", "{\"object\":null}"),
        ("json", "{\"object\":[],\"date\":\"2026-01-01\"}"),
        ("json", "{\"object\":[],\"object\":[]}"),
        ("json", "{\"object\":[1]}"),
        ("json", "{\"object\":[[]]}"),
        ("json", "{\"object\":[[\"k\"]]}"),
        ("json", "{\"object\":[[1,2]]}"),
        ("json", "{\"object\":[[\"k\",1,2]]}"),
        ("json", "{\"object\":[{\"k\":1}]}"),
        ("json", "[{\"decimal\":1}]"),
        ("json", "[{\"decimal\":\"x\"}]"),
        ("json", "[{\"number\":\"1\"}]"),
        ("json", "[1"),
        ("json", ""),
        ("json", "[] []"),
        ("string", "\"\\ud800\""),
    ] {
        let error = load(kind, json).expect_err(json).to_string();
        assert!(!error.contains("2026"), "{error}");
    }
}

#[test]
fn nul_and_repeated_keys_are_errors() {
    let nul = |json| {
        let error = load("json", json).expect_err(json);
        assert!(
            matches!(error, JsonError::Variable(VariableError::NulCharacter)),
            "{error}"
        );
    };
    nul(r#"["a\u0000"]"#);
    nul(r#"{"object":[["\u0000",1]]}"#);
    let error = load("json", r#"{"object":[["a",1],["b",1],["\u0061",2]]}"#).expect_err("twice");
    assert!(matches!(
        error,
        JsonError::Variable(VariableError::DuplicateKey)
    ));
}

fn any_value() -> impl Strategy<Value = V> {
    let text = || {
        prop_oneof![
            "[^\\x00]{0,8}",
            prop::sample::select(vec!["object", "decimal", "date", "datetime", "\"", "\\"])
                .prop_map(String::from),
        ]
    };
    let leaf = prop_oneof![
        Just(V::Null),
        any::<bool>().prop_map(V::Bool),
        text().prop_map(|text| V::String(text.into())),
        any::<i64>().prop_map(V::Integer),
        any::<u64>()
            .prop_map(f64::from_bits)
            .prop_filter("a finite number", |double| double.is_finite())
            // A zero has only one sign.
            .prop_map(|double| V::Double(double + 0.0)),
        any::<i32>().prop_map(|whole| V::Double(whole.into())),
        (any::<i128>(), 0..40_u32).prop_map(|(digits, scale)| {
            let digits = digits % 10_i128.pow(34);
            V::Decimal(format!("{digits}e-{scale}"))
        }),
        (1..=9999, 1..=12, 1..=28).prop_map(|(y, m, d)| V::Date(format!("{y:04}-{m:02}-{d:02}"))),
    ];
    leaf.prop_recursive(5, 40, 5, move |inner| {
        let key = text();
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(V::List),
            prop::collection::vec((key, inner), 0..5).prop_map(|mut entries| {
                let mut keys = std::collections::HashSet::new();
                entries.retain(|(key, _)| keys.insert(key.clone()));
                V::Object(entries)
            }),
        ]
    })
}

proptest! {
    #[test]
    fn random_values_return(value in any_value()) {
        returns(value);
    }

    /// Whatever is in the columns: an error, but no panic.
    #[test]
    fn random_json_does_not_panic(
        kind in prop::sample::select(vec!["null", "number", "decimal", "date", "datetime", "json"]),
        json in r#"([\[\]{},:]|"object"|"date"|"k"|"\\u[0-9a-f]{4}"|[0-9.e-]{1,5}|null| ){0,12}"#,
    ) {
        let _ = load(kind, &json);
    }
}
