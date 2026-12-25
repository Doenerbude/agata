//! Migrations at the start of a node (ADO-9, ADR-0017).

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use agata_store_pg::{StoreConfig, StoreError, connect, migrate, migration_connection, migrations};
use common::{forward, plain_connection, schema_exists, with_options, with_schema};
use sqlx::migrate::{Migrate, MigrateError};
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};
use tokio::net::TcpListener;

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

/// Deleting an instance looks for rows by every foreign key, once for each deleted
/// row. Without an index, that reads the whole table each time.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_foreign_key_to_an_instance_has_an_index() {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let mut connection = plain_connection().await;
        let keys: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT t.relname::text, a.attname::text,
                    EXISTS (SELECT FROM pg_index i WHERE i.indrelid = t.oid AND i.indisvalid
                            AND i.indkey[0] = c.conkey[1])
             FROM pg_constraint c
             JOIN pg_class t ON t.oid = c.conrelid
             JOIN pg_class target ON target.oid = c.confrelid
             JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = c.conkey[1]
             WHERE c.contype = 'f' AND c.connamespace = $1::regnamespace
                   AND target.relname IN ('process_instance', 'element_instance')
             ORDER BY 1, 2",
        )
        .bind(&config.schema)
        .fetch_all(&mut connection)
        .await
        .expect("the foreign keys");
        assert!(keys.len() >= 7, "{keys:?}");
        for (table, column, has_index) in keys {
            assert!(has_index, "{table}.{column}");
        }
    })
    .await;
}

/// Open rows of the new history tables go to partitions of their own.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_history_table_has_a_partition_for_open_rows() {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let mut connection = plain_connection().await;
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT relname::text FROM pg_class
             WHERE relkind = 'p' AND relnamespace = $1::regnamespace ORDER BY 1",
        )
        .bind(&config.schema)
        .fetch_all(&mut connection)
        .await
        .expect("the partitioned tables");
        assert!(tables.contains(&"hist_variable".to_owned()));
        assert!(tables.contains(&"hist_warning".to_owned()));
        for table in tables {
            let check: Option<String> = sqlx::query_scalar(
                "SELECT pg_get_constraintdef(oid) FROM pg_constraint
                 WHERE connamespace = $1::regnamespace AND conname = $2 || '_open_null_removal'",
            )
            .bind(&config.schema)
            .bind(&table)
            .fetch_optional(&mut connection)
            .await
            .expect("the constraints");
            assert_eq!(
                check.as_deref(),
                Some("CHECK ((removal_time IS NULL))"),
                "{table}"
            );
        }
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

/// A stored checksum that does not fit is an error, and frees the lock.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_next_start_works_after_a_failed_one() {
    with_schema(async |config| {
        let schema = &config.schema;
        migrate(&config).await.expect("the first time");
        let mut connection = plain_connection().await;
        let set_checksum = |value: &str| {
            AssertSqlSafe(format!(
                "UPDATE {schema}._sqlx_migrations SET checksum = decode('{value}', 'hex')
                 WHERE version = 20261221000001"
            ))
        };
        connection.execute(set_checksum("00")).await.expect("wrong");
        let error = migrate(&config).await.expect_err("a wrong checksum");
        assert!(matches!(
            error,
            StoreError::Migrate(MigrateError::VersionMismatch(20261221000001))
        ));

        connection
            .execute(set_checksum(INIT_CHECKSUM))
            .await
            .expect("repaired");
        tokio::time::timeout(Duration::from_secs(5), migrate(&config))
            .await
            .expect("no lock is left")
            .expect("the next start");
    })
    .await;
}

/// The first `docker compose up`: the server is not there yet.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_node_waits_for_a_server_that_is_starting() {
    with_schema(async |config| {
        let address = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
            listener.local_addr().expect("an address")
        };
        let config = through(config, address);
        let server = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let listener = TcpListener::bind(address).await.expect("the same port");
            forward(listener, "", "").await;
        };
        tokio::select! {
            result = migrate(&config) => result.expect("a start that waited"),
            () = server => panic!("the server has ended"),
        }
    })
    .await;
}

/// Something in between, such as a pooler, does not pass the settings on.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn lost_settings_are_an_error_before_anything_is_created() {
    with_schema(async |config| {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let config = through(config, listener.local_addr().expect("an address"));
        let (migrated, connected) = tokio::select! {
            results = async { (migrate(&config).await, connect(&config).await) } => results,
            () = forward(listener, "-c search_path", "-c other.value") => panic!("the server has ended"),
        };
        assert!(
            matches!(migrated, Err(StoreError::SettingsLost(_))),
            "{migrated:?}"
        );
        assert!(
            matches!(connected, Err(StoreError::SettingsLost(_))),
            "{connected:?}"
        );
        assert!(!schema_exists(&mut plain_connection().await, &config.schema).await);
    })
    .await;
}

/// The same database, reached through another address.
fn through(config: StoreConfig, address: SocketAddr) -> StoreConfig {
    StoreConfig {
        database_url: with_options(
            &config.database_url,
            &format!("host={}&port={}", address.ip(), address.port()),
        ),
        ..config
    }
}

/// While somebody uses a table for long, a migration waits for it, but not at its door:
/// others can still use the table.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_migration_that_waits_for_a_table_does_not_block_others() {
    with_schema(async |config| {
        // As an earlier version has left it.
        let mut first = migrations();
        let old = first.iter().filter(|m| m.version <= 20261225000001);
        first = sqlx::migrate::Migrator::with_migrations(old.cloned().collect());
        first.set_locking(false);
        first.create_schema(config.schema.clone());
        let mut connection = migration_connection(&config, Duration::from_secs(30))
            .await
            .expect("a connection");
        first.run(&mut connection).await.expect("the old tables");

        let pool = connect(&config).await.expect("a pool");
        let mut long = pool.begin().await.expect("a transaction");
        let uses = "LOCK TABLE user_task IN ROW EXCLUSIVE MODE";
        sqlx::raw_sql(uses).execute(&mut *long).await.expect("used");
        let waits = "SELECT EXISTS (SELECT FROM pg_locks l WHERE NOT l.granted
                         AND l.relation = 'user_task'::regclass)";
        let observe = async {
            let start = std::time::Instant::now();
            while !sqlx::query_scalar::<_, bool>(waits)
                .fetch_one(&pool)
                .await
                .expect("an answer")
            {
                assert!(start.elapsed() < Duration::from_secs(60), "it never waits");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let mut other = pool.begin().await.expect("a transaction");
            let used = sqlx::raw_sql(uses).execute(&mut *other);
            tokio::time::timeout(Duration::from_secs(20), used)
                .await
                .expect("it does not wait for the long transaction")
                .expect("used");
            other.rollback().await.expect("free");
            long.rollback().await.expect("free");
        };
        let (migrated, ()) = tokio::join!(migrate(&config), observe);
        migrated.expect("migrated");
        let index = "SELECT to_regclass('user_task_unassigned') IS NOT NULL";
        let is_there: bool = sqlx::query_scalar(index)
            .fetch_one(&pool)
            .await
            .expect("an answer");
        assert!(is_there);
        pool.close().await;
    })
    .await;
}
