//! Migrations at the start of a node (ADO-9, ADR-0017).

mod common;

use std::time::Duration;

use agata_store_pg::{StoreConfig, migrate, migrations};
use common::{plain_connection, schema_exists, with_schema};
use sqlx::migrate::Migrate;
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};

/// The checksum that `sqlx` 0.8 has stored for `20261221000001_init.sql`. If
/// it changes, no existing database starts any more (ADR-0017).
const INIT_CHECKSUM: &str = "d0504710b31e5f0e2b357f8e5130faf6645e15e98091e8b5e3679544be7d2c17dba6ec45218fbc56f1a636df1108db56";

/// Version and checksum of the applied migrations.
async fn applied(connection: &mut PgConnection, schema: &str) -> Vec<(i64, String)> {
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT version, encode(checksum, 'hex') FROM {schema}._sqlx_migrations
         WHERE success ORDER BY version"
    )))
    .fetch_all(connection)
    .await
    .expect("the applied migrations")
}

async fn table_exists(connection: &mut PgConnection, schema: &str, table: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_tables WHERE schemaname = $1 AND tablename = $2)",
    )
    .bind(schema)
    .bind(table)
    .fetch_one(connection)
    .await
    .expect("a look at the tables")
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_empty_database_gets_all_migrations_once() {
    with_schema(async |config| {
        let mut connection = plain_connection().await;
        assert!(!schema_exists(&mut connection, &config.schema).await);
        migrate(&config).await.expect("the first time");
        let first = applied(&mut connection, &config.schema).await;
        assert_eq!(first.len(), migrations().iter().count());
        assert_eq!(first[0], (20261221000001, INIT_CHECKSUM.to_owned()));
        assert!(table_exists(&mut connection, &config.schema, "process_instance").await);

        migrate(&config).await.expect("the second time");
        assert_eq!(applied(&mut connection, &config.schema).await, first);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn nodes_can_start_at_once() {
    with_schema(async |config| {
        let (a, b, c, d) = tokio::join!(
            migrate(&config),
            migrate(&config),
            migrate(&config),
            migrate(&config)
        );
        for result in [a, b, c, d] {
            result.expect("every node");
        }
        let mut connection = plain_connection().await;
        assert_eq!(
            applied(&mut connection, &config.schema).await.len(),
            migrations().iter().count()
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_schemas_in_one_database_are_separate() {
    with_schema(async |one| {
        with_schema(async |two| {
            migrate(&one).await.expect("the first schema");
            migrate(&two).await.expect("the second schema");
            let pool = agata_store_pg::connect(&one).await.expect("a pool");
            sqlx::query("INSERT INTO node (id, version) VALUES ('a', '1')")
                .execute(&pool)
                .await
                .expect("a node");
            pool.close().await;
            let pool = agata_store_pg::connect(&two).await.expect("a pool");
            let nodes: i64 = sqlx::query_scalar("SELECT count(*) FROM node")
                .fetch_one(&pool)
                .await
                .expect("a number");
            pool.close().await;
            assert_eq!(nodes, 0);
        })
        .await;
    })
    .await;
}

/// Another node holds the lock for longer than the time limits.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_migration_may_take_longer_than_the_time_limits() {
    with_schema(async |config| {
        let limited = StoreConfig {
            database_url: with_options(
                &config.database_url,
                "options[statement_timeout]=100&options[lock_timeout]=100",
            ),
            ..config
        };
        let mut other = plain_connection().await;
        other.lock().await.expect("the lock for migrations");
        let observe = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let early = schema_exists(&mut other, &limited.schema).await;
            other.unlock().await.expect("the lock is free");
            early
        };
        let (result, early) = tokio::join!(migrate(&limited), observe);
        result.expect("a migration that waited");
        assert!(!early, "the schema is created only under the lock");
        assert!(table_exists(&mut other, &limited.schema, "job").await);
    })
    .await;
}

/// The table and the row are those that `sqlx` 0.8.6 has written.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_database_of_sqlx_0_8_still_starts() {
    with_schema(async |config| {
        let schema = &config.schema;
        let mut connection = plain_connection().await;
        connection
            .execute(AssertSqlSafe(format!(
                "CREATE SCHEMA {schema};
                 CREATE TABLE {schema}._sqlx_migrations (
                     version BIGINT PRIMARY KEY,
                     description TEXT NOT NULL,
                     installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
                     success BOOLEAN NOT NULL,
                     checksum BYTEA NOT NULL,
                     execution_time BIGINT NOT NULL
                 );
                 INSERT INTO {schema}._sqlx_migrations
                     (version, description, success, checksum, execution_time)
                 VALUES (20261221000001, 'init', true, decode('{INIT_CHECKSUM}', 'hex'), 1);
                 SET search_path = {schema};"
            )))
            .await
            .expect("the list of migrations");
        connection
            .execute(include_str!("../../../migrations/20261221000001_init.sql"))
            .await
            .expect("the tables");

        migrate(&config).await.expect("a start with sqlx 0.9");
        assert_eq!(
            applied(&mut connection, schema).await.len(),
            migrations().iter().count()
        );
        connection.close().await.expect("closed");
    })
    .await;
}

/// Adds parameters to a database URL.
fn with_options(url: &str, options: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{options}")
}
