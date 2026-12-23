//! Variables through `jsonb` (ADR-0065).

#[path = "../../agata-store-pg/tests/common/mod.rs"]
mod database;
#[path = "common/stored_samples.rs"]
mod stored_samples;

use agata_engine::feel::Limits;
use agata_engine::variable::{MAX_STORED_DEPTH, Variable, VariableValue as V};
use database::plain_connection;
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
