//! Settings of every connection (ADR-0064).

mod common;

use std::time::Duration;

use agata_store_pg::{StoreConfig, StoreError, begin, migration_connection, tested};
use common::{lock_database_defaults, plain_connection, with_schema};
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};

const SETTINGS: [&str; 5] = [
    "transaction_isolation",
    "statement_timeout",
    "idle_in_transaction_session_timeout",
    "search_path",
    "application_name",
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

/// Changes a default of the database, or resets it if there is no value.
async fn set_default(owner: &mut PgConnection, name: &str, value: Option<&str>) {
    let statement = match value {
        Some(value) => sqlx::query_scalar(
            "SELECT format('ALTER DATABASE %I SET %I = %L', current_database(), $1, $2)",
        )
        .bind(name)
        .bind(value),
        None => sqlx::query_scalar(
            "SELECT format('ALTER DATABASE %I RESET %I', current_database(), $1)",
        )
        .bind(name),
    };
    let sql: String = statement.fetch_one(&mut *owner).await.expect("a statement");
    owner.execute(AssertSqlSafe(sql)).await.expect("a default");
}

/// What every connection of the pool has.
fn expected(schema: &str) -> Vec<String> {
    ["read committed", "30s", "1min", schema, "agata"]
        .map(String::from)
        .to_vec()
}

/// This changes defaults of the whole test database, which does no harm to the
/// other tests. At the end they are reset, not restored: defaults that somebody
/// has set for this database are gone.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_connection_has_the_settings_of_agata() {
    with_schema(async |config| {
        let expected = vec![expected(&config.schema); 3];
        assert_eq!(settings_of_pool(&config).await, expected);

        let mut owner = plain_connection().await;
        lock_database_defaults(&mut owner).await;
        let others = [
            ("default_transaction_isolation", "repeatable read"),
            ("statement_timeout", "7min"),
            ("idle_in_transaction_session_timeout", "8min"),
            ("search_path", "elsewhere"),
            ("application_name", "other"),
        ];
        for (name, value) in others {
            set_default(&mut owner, name, Some(value)).await;
        }
        // No assertion before the defaults are back.
        let plain = settings(&mut plain_connection().await).await;
        let ours = settings_of_pool(&config).await;
        for (name, _) in others {
            set_default(&mut owner, name, None).await;
        }
        owner.close().await.expect("closed");
        assert_eq!(plain, others.map(|(_, value)| value));
        assert_eq!(ours, expected);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_new_connection_after_a_lost_one_has_the_settings() {
    with_schema(async |config| {
        let config = StoreConfig {
            max_connections: 1,
            ..config
        };
        let pool = agata_store_pg::connect(&config).await.expect("a pool");
        let process = "SELECT pg_backend_pid()";
        // Nobody tests a connection that was just in use, so `begin` tells that it
        // is lost, and `tested` finds another one.
        let mut lost = 0;
        let mut other = plain_connection().await;
        for begins in [true, false] {
            let mut connection = tested(&pool).await.expect("a connection");
            lost = sqlx::query_scalar(process)
                .fetch_one(&mut *connection)
                .await
                .expect("a process");
            drop(connection);
            // The pool tests it once more in the background, and would notice.
            while pool.num_idle() == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            sqlx::query("SELECT pg_terminate_backend($1, 10000)")
                .bind(lost)
                .execute(&mut other)
                .await
                .expect("the end of the connection");
            if begins {
                let mut connection = pool.acquire().await.expect("the lost connection");
                let begun = begin(&mut connection).await.map(|_| ());
                assert!(matches!(begun, Err(StoreError::Begin(_))), "{begun:?}");
                drop(connection.detach());
            }
        }

        let mut connection = tested(&pool).await.expect("another connection");
        let new: i32 = sqlx::query_scalar(process)
            .fetch_one(&mut *connection)
            .await
            .expect("a process");
        assert_ne!(new, lost);
        assert_eq!(settings(&mut connection).await, expected(&config.schema));
        drop(connection);
        pool.close().await;
    })
    .await;
}

/// Migrations may take long, but a node that has stopped must not keep the lock.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_connection_for_migrations_is_limited_only_while_idle() {
    with_schema(async |config| {
        let mut connection = migration_connection(&config, Duration::from_secs(30))
            .await
            .expect("a connection");
        let limits: (String, String, String, String) = sqlx::query_as(
            "SELECT current_setting('statement_timeout'), current_setting('lock_timeout'),
                    current_setting('idle_session_timeout'),
                    current_setting('idle_in_transaction_session_timeout')",
        )
        .fetch_one(&mut connection)
        .await
        .expect("the limits");
        connection.close().await.expect("closed");
        let expected = ["0", "0", "1min", "1min"].map(String::from);
        assert_eq!(<[String; 4]>::from(limits), expected);
    })
    .await;
}
