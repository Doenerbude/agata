//! Settings of every connection (ADR-0064).

mod common;

use agata_store_pg::StoreConfig;
use common::{plain_connection, with_schema};
use sqlx::{Executor, PgConnection};

const SETTINGS: [&str; 3] = [
    "transaction_isolation",
    "statement_timeout",
    "idle_in_transaction_session_timeout",
];

async fn settings(connection: &mut PgConnection) -> Vec<String> {
    let mut values = Vec::new();
    for name in SETTINGS {
        let value = sqlx::query_scalar("SELECT current_setting($1)")
            .bind(name)
            .fetch_one(&mut *connection)
            .await
            .expect("a setting");
        values.push(value);
    }
    values
}

/// The settings of several connections that are open at the same time.
async fn settings_of_pool(config: &StoreConfig) -> Vec<Vec<String>> {
    let pool = agata_store_pg::connect(config).await.expect("a pool");
    let mut open = Vec::new();
    for _ in 0..3 {
        open.push(pool.acquire().await.expect("a connection"));
    }
    let mut values = Vec::new();
    for connection in &mut open {
        values.push(settings(connection).await);
    }
    drop(open);
    pool.close().await;
    values
}

/// One test, because it changes the defaults of the whole test database.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_connection_has_the_settings_of_agata() {
    with_schema(async |config| {
        let expected = vec![vec!["read committed", "30s", "1min"]; 3];
        assert_eq!(settings_of_pool(&config).await, expected);

        // Harmless for the other tests, even if this one is killed.
        let mut owner = plain_connection().await;
        owner
            .execute(
                "DO $$ BEGIN
                    EXECUTE format('ALTER DATABASE %I SET default_transaction_isolation = ''repeatable read''', current_database());
                    EXECUTE format('ALTER DATABASE %I SET statement_timeout = ''7min''', current_database());
                    EXECUTE format('ALTER DATABASE %I SET idle_in_transaction_session_timeout = ''8min''', current_database());
                END $$",
            )
            .await
            .expect("other defaults");
        // No assertion before the defaults are back.
        let plain = settings(&mut plain_connection().await).await;
        let ours = settings_of_pool(&config).await;
        owner
            .execute(
                "DO $$ BEGIN
                    EXECUTE format('ALTER DATABASE %I RESET default_transaction_isolation', current_database());
                    EXECUTE format('ALTER DATABASE %I RESET statement_timeout', current_database());
                    EXECUTE format('ALTER DATABASE %I RESET idle_in_transaction_session_timeout', current_database());
                END $$",
            )
            .await
            .expect("the old defaults");
        assert_eq!(plain, ["repeatable read", "7min", "8min"]);
        assert_eq!(ours, expected);
    })
    .await;
}
