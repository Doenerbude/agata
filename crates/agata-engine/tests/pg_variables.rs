//! Variables through `jsonb` (ADR-0065).

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/stored_samples.rs"]
mod stored_samples;

use agata_engine::feel::Limits;
use agata_engine::variable::{MAX_STORED_DEPTH, Variable, VariableValue as V};
use database::plain_connection;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use stored_samples::samples;

/// `jsonb` writes numbers out, sorts keys and adds blanks. The variable must be
/// the same, and so must its size, which has a column of its own.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn jsonb_returns_every_sample() {
    let limits = Limits {
        max_value_depth: MAX_STORED_DEPTH,
        ..Limits::default()
    };
    let mut values: Vec<V> = samples().into_iter().map(|(value, ..)| value).collect();
    values.push(V::List(values.clone()));
    let deepest =
        (0..MAX_STORED_DEPTH).fold(V::Null, |inner, _| V::Object(vec![("k".into(), inner)]));
    values.push(deepest);
    let control = (0x01..0x20).filter_map(char::from_u32);
    values.push(V::String(control.collect::<String>().into()));
    values.push(V::Double(-0.0));
    values.push(V::List(vec![V::Double(1e300); 10_000]));
    let mut connection = plain_connection().await;
    for value in values {
        let variable = Variable::new(value, &limits).expect("a valid value");
        let (kind, sent) = (variable.stored().type_tag(), variable.to_stored());
        let back: String = sqlx::query_scalar("SELECT $1::text::jsonb::text")
            .bind(&sent)
            .fetch_one(&mut connection)
            .await
            .expect("jsonb takes it");
        let loaded = Variable::from_stored(kind, &back).expect("it can be read");
        assert!(loaded == variable, "{kind}");
        assert_eq!(loaded.written("x"), variable.written("x"), "{kind}");
        assert_eq!(loaded.to_stored(), sent, "{kind}");
        assert_eq!(
            variable.json_len(),
            back.len(),
            "{kind}: {}",
            &back[..back.len().min(80)]
        );
    }
}

/// Any value that a variable can have, with every kind of character.
fn any_value() -> impl Strategy<Value = V> {
    let text = || {
        let c = prop_oneof![
            1 => prop::char::range('\u{1}', '\u{1f}'),
            1 => prop::sample::select(vec!['"', '\\', '/', '\u{7f}', '\u{2028}']),
            3 => any::<char>().prop_filter("not U+0000", |c| *c != '\0'),
        ];
        prop::collection::vec(c, 0..8).prop_map(String::from_iter)
    };
    let double = prop_oneof![
        any::<u64>().prop_map(f64::from_bits),
        // Whole numbers, also around the limits of `i64`, and short fractions.
        (any::<i64>(), 0..4).prop_map(|(i, power)| i as f64 * 10_f64.powi(power)),
        (-100_000..100_000_i32, 0..8).prop_map(|(i, power)| f64::from(i) / 10_f64.powi(power)),
    ];
    let leaf = prop_oneof![
        Just(V::Null),
        any::<bool>().prop_map(V::Bool),
        any::<i64>().prop_map(V::Integer),
        double
            .prop_filter("finite", |double| double.is_finite())
            .prop_map(V::Double),
        (any::<i64>(), 1..1_000_000_000_u32)
            .prop_map(|(whole, part)| V::Decimal(format!("{whole}.{part:09}"))),
        text().prop_map(|text| V::String(text.into())),
        Just(V::Date("2026-12-23".into())),
    ];
    let nested = leaf.clone().prop_recursive(3, 12, 4, move |inner| {
        let entries = prop::collection::btree_map(text(), inner.clone(), 0..4);
        prop_oneof![
            prop::collection::vec(inner, 0..4).prop_map(V::List),
            entries.prop_map(|entries| V::Object(entries.into_iter().collect())),
        ]
    });
    prop_oneof![leaf, nested]
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_length_of_random_values_is_known() {
    let mut runner = TestRunner::deterministic();
    let strategy = any_value();
    let variables: Vec<Variable> = (0..20_000)
        .map(|_| {
            let value = strategy.new_tree(&mut runner).expect("a value").current();
            Variable::new(value, &Limits::default()).expect("a valid value")
        })
        .collect();
    let of_kind = |kind| {
        let kinds = variables.iter().map(|v| v.stored().type_tag());
        kinds.filter(|k| *k == kind).count()
    };
    for kind in ["number", "decimal", "string", "json"] {
        assert!(of_kind(kind) > 1_000, "{kind}: {}", of_kind(kind));
    }
    let sent: Vec<String> = variables.iter().map(Variable::to_stored).collect();
    let lengths: Vec<i32> = sqlx::query_scalar(
        "SELECT octet_length(json::jsonb::text) FROM unnest($1::text[])
         WITH ORDINALITY AS v (json, place) ORDER BY place",
    )
    .bind(&sent)
    .fetch_all(&mut plain_connection().await)
    .await
    .expect("the lengths");
    assert_eq!(lengths.len(), variables.len());
    for ((variable, json), length) in variables.iter().zip(&sent).zip(lengths) {
        assert_eq!(usize::try_from(length), Ok(variable.json_len()), "{json}");
    }
}
