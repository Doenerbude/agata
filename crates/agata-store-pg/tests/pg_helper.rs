//! The helper that gives each test a schema of its own.

mod common;

use std::panic::AssertUnwindSafe;

use common::{
    is_test_database, is_test_schema, plain_connection, register, remove, schema_exists,
    with_schema,
};
use sqlx::{AssertSqlSafe, Connection, Executor};

#[test]
fn only_names_of_tests_are_accepted() {
    for name in ["agata_test", "agata_test_107", "test", "my-test"] {
        assert!(is_test_database(name), "{name}");
    }
    for name in ["agata", "contest", "latest", "agata_testing", ""] {
        assert!(!is_test_database(name), "{name}");
    }
    assert!(is_test_schema("test_01a2"));
    for name in [
        "agata",
        "public",
        "test_",
        "test",
        "test_a\"; DROP",
        "test_A",
    ] {
        assert!(!is_test_schema(name), "{name}");
    }
}

async fn create(schema: &str) {
    let mut connection = plain_connection().await;
    connection
        .execute(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .await
        .expect("a schema");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_schema_is_dropped_at_the_end() {
    let schema = with_schema(async |config| {
        create(&config.schema).await;
        config.schema
    })
    .await;
    assert!(!schema_exists(&mut plain_connection().await, &schema).await);
}

#[test]
#[ignore = "needs PostgreSQL"]
fn the_schema_is_dropped_after_a_panic() {
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let mut name = String::new();
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        runtime.block_on(with_schema(async |config| {
            create(&config.schema).await;
            name = config.schema;
            panic!("on purpose");
        }))
    }));
    let panic = result.expect_err("the panic of the test");
    assert_eq!(panic.downcast_ref(), Some(&"on purpose"));
    assert!(name.starts_with("test_"));
    runtime.block_on(async {
        assert!(!schema_exists(&mut plain_connection().await, &name).await);
    });
}

/// A killed run has registered its schema, and its connection is gone.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_next_run_drops_only_what_a_killed_one_left() {
    with_schema(async |config| {
        // Names of this test, and one that looks alike but is not in the list.
        let killed = format!("{}_killed", config.schema);
        let running = format!("{}_running", config.schema);
        let foreign = format!("{}_foreign", config.schema);
        let mut killed_run = plain_connection().await;
        register(&mut killed_run, &killed).await;
        let mut other_run = plain_connection().await;
        register(&mut other_run, &running).await;
        for schema in [&killed, &running, &foreign] {
            create(schema).await;
        }
        killed_run.close().await.expect("closed");

        let mut connection = plain_connection().await;
        // The lock of the killed run goes when the server notices its end.
        for _ in 0..50 {
            with_schema(async |_| ()).await;
            if !schema_exists(&mut connection, &killed).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let killed_exists = schema_exists(&mut connection, &killed).await;
        let running_exists = schema_exists(&mut connection, &running).await;
        let foreign_exists = schema_exists(&mut connection, &foreign).await;

        connection
            .execute(AssertSqlSafe(format!("DROP SCHEMA {foreign}")))
            .await
            .expect("dropped");
        remove(&mut other_run, &running).await.expect("dropped");
        assert!(!killed_exists);
        assert!(running_exists);
        assert!(foreign_exists);
    })
    .await;
}
