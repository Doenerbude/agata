//! Migrations at the start of a node (ADO-9, ADR-0017).

mod common;

use std::borrow::Cow;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agata_store_pg::{
    Pool, StoreConfig, StoreError, connect, migrate, migration_connection, migrations,
};
use common::{forward, plain_connection, schema_exists, with_options, with_schema};
use sqlx::migrate::{Migrate, MigrateError, Migration, MigrationType, Migrator};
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

/// The tables as the last version without lists has left them.
async fn old_tables(config: &StoreConfig) {
    tables_of(config, 20261225000001).await;
}

/// The tables with the migrations up to this one.
async fn tables_of(config: &StoreConfig, last: i64) {
    let all = migrations();
    let old = all.iter().filter(|m| m.version <= last);
    let mut old = sqlx::migrate::Migrator::with_migrations(old.cloned().collect());
    old.set_locking(false);
    old.create_schema(config.schema.clone());
    let mut connection = migration_connection(config, Duration::from_secs(30))
        .await
        .expect("a connection");
    old.run(&mut connection).await.expect("the old tables");
    connection.close().await.expect("closed");
}

/// How long the migration has been waiting for the table, in seconds, if it is.
async fn migration_waits(pool: &Pool, table: &str) -> Option<f64> {
    sqlx::query_scalar(
        "SELECT extract(epoch FROM clock_timestamp() - l.waitstart)::float8
         FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
         WHERE NOT l.granted AND l.relation = to_regclass($1) AND l.waitstart IS NOT NULL
             AND l.mode IN ('ShareLock', 'AccessExclusiveLock')",
    )
    .bind(table)
    .fetch_optional(pool)
    .await
    .expect("an answer")
}

async fn until_migration_waits(pool: &Pool, table: &str, seconds: f64) {
    let start = std::time::Instant::now();
    while migration_waits(pool, table)
        .await
        .is_none_or(|waited| waited < seconds)
    {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "it never waits {seconds} s for {table}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn has_index(pool: &Pool, name: &str) -> bool {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("an answer")
}

/// While somebody uses a table for long, a migration waits for it, but not at its door:
/// others can still use the table.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_migration_that_waits_for_a_table_does_not_block_others() {
    with_schema(async |config| {
        old_tables(&config).await;
        let pool = connect(&config).await.expect("a pool");
        let mut long = pool.begin().await.expect("a transaction");
        let uses = "LOCK TABLE user_task IN ROW EXCLUSIVE MODE";
        sqlx::raw_sql(uses).execute(&mut *long).await.expect("used");
        let observe = async {
            until_migration_waits(&pool, "user_task", 0.0).await;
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
        assert!(has_index(&pool, "user_task_unassigned").await);
        pool.close().await;
    })
    .await;
}

/// PostgreSQL stops an automatic VACUUM only for somebody who has waited for longer than
/// `deadlock_timeout`. So a migration has to wait a little longer than that.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_migration_waits_long_enough_to_stop_a_vacuum() {
    with_schema(async |config| {
        old_tables(&config).await;
        let pool = connect(&config).await.expect("a pool");
        let limit: f64 = sqlx::query_scalar(
            "SELECT setting::float8 / 1000 FROM pg_settings WHERE name = 'deadlock_timeout'",
        )
        .fetch_one(&pool)
        .await
        .expect("a setting");
        let mut long = pool.begin().await.expect("a transaction");
        // As a VACUUM does.
        sqlx::raw_sql("LOCK TABLE user_task IN SHARE UPDATE EXCLUSIVE MODE")
            .execute(&mut *long)
            .await
            .expect("used");
        let observe = async {
            until_migration_waits(&pool, "user_task", limit + 0.3).await;
            long.rollback().await.expect("free");
        };
        let (migrated, ()) = tokio::join!(migrate(&config), observe);
        migrated.expect("migrated");
        pool.close().await;
    })
    .await;
}

/// A command locks the row of its instance, computes, and writes. A migration that comes in
/// between and waits for the table must not hold anything that the command needs then.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_command_can_write_while_a_migration_waits_for_it() {
    with_schema(async |config| {
        old_tables(&config).await;
        // Each command has a connection and looks at the migration with another one.
        let more = StoreConfig {
            max_connections: 10,
            ..config.clone()
        };
        let pool = connect(&more).await.expect("a pool");
        let id = "00000000-0000-0000-0000-000000000001";
        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO deployment (id, name) VALUES ('{id}', 'd');
             INSERT INTO resource (id, deployment_id, name, content, sha256)
             VALUES ('{id}', '{id}', 'r', '', '');
             INSERT INTO process_definition
                 (id, key, version, deployment_id, resource_id, compiled, compiled_format)
             VALUES ('{id}', 'P', 1, '{id}', '{id}', '', 1);
             INSERT INTO process_instance (id, definition_id, root_instance_id, state, stuck,
                 variables_size, variables_json_size)
             VALUES ('{id}', '{id}', '{id}', 'active', false, 0, 0);
             INSERT INTO hist_process_instance (id, definition_id, definition_key,
                 definition_version, root_instance_id, state, started_at)
             VALUES ('{id}', '{id}', 'P', 1, '{id}', 'active', now());
             INSERT INTO user_task (id, process_instance_id, element_id, definition_id, not_set)
             VALUES ('{id}', '{id}', 'e', '{id}', '{{}}');
             INSERT INTO external_task (id, topic, process_instance_id, element_id,
                 definition_id, definition_key, not_set)
             VALUES ('{id}', 't', '{id}', 'e', '{id}', 'P', '{{}}');
             INSERT INTO job (id, kind, process_instance_id, retries)
             VALUES ('{id}', 'async', '{id}', 3)"
        )))
        .execute(&pool)
        .await
        .expect("an instance");
        let is_done = std::sync::atomic::AtomicBool::new(false);
        // Each table has a command that has locked its row until the migration waits for it,
        // or has gone on.
        let command = async |table: &'static str, set: &'static str| {
            while !is_done.load(std::sync::atomic::Ordering::Relaxed) {
                let mut command = pool.begin().await.expect("a transaction");
                let lock = format!("SELECT FROM {table} WHERE id = '{id}' FOR UPDATE");
                sqlx::raw_sql(AssertSqlSafe(lock))
                    .execute(&mut *command)
                    .await
                    .expect("locked");
                while migration_waits(&pool, table).await.is_none()
                    && !is_done.load(std::sync::atomic::Ordering::Relaxed)
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let write = format!("UPDATE {table} SET {set} WHERE id = '{id}'");
                sqlx::raw_sql(AssertSqlSafe(write))
                    .execute(&mut *command)
                    .await
                    .unwrap_or_else(|error| panic!("{table}: {error}"));
                command.commit().await.expect("stored");
                // Now the migration gets the table.
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let migrated = async {
            let migrated = migrate(&config).await;
            is_done.store(true, std::sync::atomic::Ordering::Relaxed);
            migrated
        };
        let (migrated, (), (), (), (), ()) = tokio::join!(
            migrated,
            command("process_instance", "revision = revision + 1"),
            command("hist_process_instance", "state = 'active'"),
            command("user_task", "priority = 1"),
            command("external_task", "priority = 1"),
            command("job", "priority = 1"),
        );
        migrated.expect("migrated at the first try of each migration");
        assert!(!has_index(&pool, "process_instance_definition").await);
        pool.close().await;
    })
    .await;
}

/// Nodes of the last version write after the migration as before, and what they had written
/// is there (ADR-0084 point 6).
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_version_without_timers_goes_on_with_the_new_tables() {
    with_schema(async |config| {
        tables_of(&config, 20261230000001).await;
        let pool = connect(&config).await.expect("a pool");
        // Prepared before the migration, on a connection that stays.
        let mut node = pool.acquire().await.expect("a connection");
        let id = |n: u128| uuid::Uuid::from_u128(n);
        let statements = [
            "INSERT INTO process_definition (id, key, version, deployment_id, resource_id, compiled,
                 compiled_format)
             SELECT $1, 'P' || $1::text, 1, d.id, r.id, '', 4 FROM deployment d, resource r",
            "INSERT INTO process_instance (id, definition_id, root_instance_id, state, stuck,
                 variables_size, variables_json_size)
             VALUES ($1, $1, $1, 'active', false, 0, 0)",
            "INSERT INTO external_task (id, topic, process_instance_id, element_id, definition_id,
                 definition_key, not_set) VALUES ($1, 't', $1, 'e', $1, 'P', '{}')",
            "INSERT INTO job (id, kind, process_instance_id, retries, compiled_format)
             VALUES ($1, 'async', $1, 3, 4)",
        ];
        let first = id(1);
        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO deployment (id, name) VALUES ('{first}', 'd');
             INSERT INTO resource (id, deployment_id, name, content, sha256)
             VALUES ('{first}', '{first}', 'r', '', '')"
        )))
        .execute(&pool)
        .await
        .expect("a deployment");
        for (n, is_new) in [(1, false), (2, true)] {
            if is_new {
                migrate(&config).await.expect("migrated");
            }
            for statement in statements {
                let done = sqlx::query(statement).bind(id(n)).execute(&mut *node).await;
                assert_eq!(done.expect(statement).rows_affected(), 1);
            }
        }
        let new: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM process_instance WHERE required_format IS NULL),
                    (SELECT count(*) FROM external_task WHERE compiled_format IS NULL),
                    (SELECT count(*) FROM job WHERE planned_at IS NULL AND due_at <= now())",
        )
        .fetch_one(&pool)
        .await
        .expect("counted");
        assert_eq!(new, (2, 2, 2));
        drop(node);
        pool.close().await;
    })
    .await;
}

/// The same for the version before timers could start processes. Its statements deploy, and
/// write and list jobs.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_version_without_start_timers_goes_on_with_the_new_tables() {
    with_schema(async |config| {
        tables_of(&config, 20261230000004).await;
        let pool = connect(&config).await.expect("a pool");
        let mut node = pool.acquire().await.expect("a connection");
        sqlx::raw_sql(
            "INSERT INTO deployment (id, name) VALUES (gen_random_uuid(), 'd');
             INSERT INTO resource (id, deployment_id, name, content, sha256)
             SELECT gen_random_uuid(), id, 'r', '', '' FROM deployment",
        )
        .execute(&pool)
        .await
        .expect("a deployment");
        let statements = [
            "INSERT INTO process_definition (id, key, version, deployment_id, resource_id, compiled,
                 compiled_format)
             SELECT gen_random_uuid(), 'P' || $1, 1, d.id, r.id, '', 5 FROM deployment d, resource r",
            "INSERT INTO job (id, kind, process_instance_id, retries, compiled_format, planned_at)
             SELECT gen_random_uuid(), 'timer', gen_random_uuid(), 0, 5, now()
             FROM generate_series(1, $1)",
            "UPDATE job SET retries = 0 WHERE retries <= 0 AND process_instance_id IN (
                 SELECT process_instance_id FROM job WHERE retries <= 0 LIMIT $1)",
        ];
        for (n, is_new) in [(1_i32, false), (1, true)] {
            if is_new {
                migrate(&config).await.expect("migrated");
            }
            for statement in statements {
                let n = n + i32::from(is_new && statement.contains("'P'"));
                let done = sqlx::query(statement).bind(n).execute(&mut *node).await;
                assert_eq!(done.expect(statement).rows_affected(), 1);
            }
        }
        let new: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM process_definition WHERE removed_starts = 0),
                    (SELECT count(*) FROM job WHERE repeat_from IS NULL)",
        )
        .fetch_one(&pool)
        .await
        .expect("counted");
        assert_eq!(new, (2, 2));
        for index in ["job_schedule", "job_failed_instance"] {
            assert!(has_index(&pool, index).await, "{index}");
        }
        drop(node);
        pool.close().await;
    })
    .await;
}

/// Statements of the last version before an element could be attached to another one: how it
/// writes a command that adds an element and deletes one, and how it ends an instance.
const BEFORE_ATTACHED: [&str; 3] = [
    "WITH instance AS (
         INSERT INTO process_instance (id, definition_id, root_instance_id, state, stuck,
             variables_size, variables_json_size)
         SELECT $1, id, $1, 'active', false, 0, 0 FROM process_definition RETURNING 1)
     INSERT INTO element_instance (id, process_instance_id, parent_id, element_id, element_type,
         kind, flow_id, join_arrivals, started_at)
     SELECT gen_random_uuid(), $1, NULL, 'A', 'userTask', 'user_task', NULL, NULL, now()
     FROM generate_series(1, 3)",
    "WITH deleted AS (
         DELETE FROM element_instance WHERE id = (
             SELECT id FROM element_instance WHERE process_instance_id = $1 LIMIT 1)
         RETURNING 1)
     INSERT INTO element_instance (id, process_instance_id, parent_id, element_id, element_type,
         kind, flow_id, join_arrivals, started_at)
     SELECT gen_random_uuid(), $1, NULL, 'B', 'userTask', 'user_task', NULL, NULL, now()
     FROM deleted",
    "WITH jobs AS (DELETE FROM job WHERE process_instance_id = $1)
     DELETE FROM process_instance WHERE id = $1",
];

/// Nodes of the last version start instances, go on and end them, on connections that keep
/// their plans: before, while and after the tables change (#198). No statement fails.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_version_without_attached_elements_works_during_the_migration() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    with_schema(async |config| {
        tables_of(&config, 20261231000004).await;
        let pool = connect(&config).await.expect("a pool");
        sqlx::raw_sql(
            "INSERT INTO deployment (id, name) VALUES (gen_random_uuid(), 'd');
             INSERT INTO resource (id, deployment_id, name, content, sha256)
             SELECT gen_random_uuid(), id, 'r', '', '' FROM deployment;
             INSERT INTO process_definition (id, key, version, deployment_id, resource_id,
                 compiled, compiled_format)
             SELECT gen_random_uuid(), 'P', 1, d.id, r.id, '', 6 FROM deployment d, resource r",
        )
        .execute(&pool)
        .await
        .expect("a deployment");
        let left = uuid::Uuid::from_u128(1);
        sqlx::query(BEFORE_ATTACHED[0])
            .bind(left)
            .execute(&pool)
            .await
            .expect("an instance");
        let is_migrated = AtomicBool::new(false);
        let rounds = [AtomicUsize::new(0), AtomicUsize::new(0)];
        // Each instance has all its statements in transactions of their own, as commands do.
        let node = async |number: u128| {
            let mut connection = pool.acquire().await.expect("a connection");
            let mut after = 0;
            let mut round = 0;
            while after < 20 {
                round += 1;
                let id = uuid::Uuid::from_u128((number << 64) + round);
                let is_after = is_migrated.load(Ordering::Relaxed);
                for (statement, rows) in BEFORE_ATTACHED.into_iter().zip([3, 1, 1]) {
                    let mut command = connection.begin().await.expect("a transaction");
                    sqlx::query("SELECT FROM process_instance WHERE id = $1 FOR UPDATE")
                        .bind(id)
                        .execute(&mut *command)
                        .await
                        .expect("locked");
                    let done = sqlx::query(statement).bind(id).execute(&mut *command).await;
                    assert_eq!(done.expect(statement).rows_affected(), rows);
                    command.commit().await.expect("stored");
                }
                after += usize::from(is_after);
                rounds[usize::from(is_after)].fetch_add(1, Ordering::Relaxed);
            }
        };
        let migrated = async {
            // Until both nodes have plans of the old tables.
            while rounds[0].load(Ordering::Relaxed) < 20 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            migrate(&config).await.expect("migrated");
            is_migrated.store(true, Ordering::Relaxed);
        };
        tokio::join!(migrated, node(2), node(3));
        // What was there before can be changed and ended, too.
        for (statement, rows) in BEFORE_ATTACHED[1..].iter().zip([1, 1]) {
            let done = sqlx::query(*statement).bind(left).execute(&pool).await;
            assert_eq!(done.expect("done").rows_affected(), rows);
        }
        let elements: i64 = sqlx::query_scalar("SELECT count(*) FROM element_instance")
            .fetch_one(&pool)
            .await
            .expect("counted");
        assert_eq!(elements, 0);
        pool.close().await;
    })
    .await;
}

/// The keys between elements have no action, so a forgotten child is an error (ADR-0081
/// point 6; `pg_instances.rs` of the engine tries it), and no row was left unchecked.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_keys_between_elements_do_not_cascade() {
    with_schema(async |config| {
        migrate(&config).await.expect("the tables");
        let mut connection = plain_connection().await;
        let keys: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT conname::text, confdeltype::text, convalidated FROM pg_constraint
             WHERE contype = 'f' AND connamespace = $1::regnamespace
                 AND confrelid = conrelid AND conrelid = ($1 || '.element_instance')::regclass
             ORDER BY 1",
        )
        .bind(&config.schema)
        .fetch_all(&mut connection)
        .await
        .expect("the foreign keys");
        let key = |column| {
            (
                format!("element_instance_{column}_fkey"),
                "a".to_owned(),
                true,
            )
        };
        assert_eq!(keys, [key("attached_to"), key("parent_id")]);
    })
    .await;
}

/// If a migration and somebody else wait for each other, PostgreSQL ends one of them. That
/// is no reason for a node not to start.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_migration_that_is_ended_by_a_deadlock_tries_again() {
    with_schema(async |config| {
        old_tables(&config).await;
        let pool = connect(&config).await.expect("a pool");
        let mut other = pool.begin().await.expect("a transaction");
        let lock = |table| format!("LOCK TABLE ONLY {table} IN ROW EXCLUSIVE MODE");
        sqlx::raw_sql(AssertSqlSafe(lock("hist_process_instance_open")))
            .execute(&mut *other)
            .await
            .expect("used");
        let observe = async {
            // It has the table of all partitions already. It has waited for longer, so it
            // is the first to look for a deadlock, and ends.
            until_migration_waits(&pool, "hist_process_instance_open", 0.5).await;
            sqlx::raw_sql(AssertSqlSafe(lock("hist_process_instance")))
                .execute(&mut *other)
                .await
                .expect("the migration has given up");
            other.rollback().await.expect("free");
        };
        let (migrated, ()) = tokio::join!(migrate(&config), observe);
        migrated.expect("migrated");
        assert!(has_index(&pool, "hist_process_instance_state").await);
        pool.close().await;
    })
    .await;
}

/// Nodes of the version before never touch the table, so they can go on while a new one
/// changes it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_version_without_idempotency_keys_gets_their_columns() {
    with_schema(async |config| {
        tables_of(&config, 20261225000011).await;
        let columns = async |pool: &Pool| -> Vec<String> {
            sqlx::query_scalar(
                "SELECT attname::text FROM pg_attribute
                 WHERE attrelid = 'idempotency_key'::regclass AND attnum > 0 AND NOT attisdropped
                 ORDER BY attname",
            )
            .fetch_all(pool)
            .await
            .expect("the columns")
        };
        let pool = connect(&config).await.expect("a pool");
        let before = ["expires_at", "key", "principal", "request_hash", "response"];
        assert_eq!(columns(&pool).await, before);
        migrate(&config).await.expect("migrated");
        let after = [
            "answer",
            "expires_at",
            "key",
            "principal",
            "request_hash",
            "status",
        ];
        assert_eq!(columns(&pool).await, after);
        assert!(has_index(&pool, "idempotency_key_expires").await);
        // Expired keys go in batches, so the table is cleaned up early.
        let options: Option<Vec<String>> = sqlx::query_scalar(
            "SELECT reloptions FROM pg_class WHERE oid = 'idempotency_key'::regclass",
        )
        .fetch_one(&pool)
        .await
        .expect("the options");
        let expected = [
            "autovacuum_vacuum_scale_factor=0.02",
            "autovacuum_vacuum_threshold=500",
        ];
        assert_eq!(options.unwrap_or_default(), expected);
        pool.close().await;
    })
    .await;
}

/// Applied by a later version of Agata than this one.
const NEWER: [i64; 2] = [99990101000001, 99990101000002];

/// The migrations of a later version: all of this one, and two more.
fn migrations_of_the_next_version() -> Migrator {
    let newer = [
        // Slow, so that the others can look at what is there in between.
        "ALTER TABLE node ADD COLUMN later text; SELECT pg_sleep(0.5)",
        "ALTER TABLE job ADD COLUMN later text; SELECT pg_sleep(0.5)",
    ];
    let newer = NEWER.into_iter().zip(newer).map(|(version, sql)| {
        Migration::new(
            version,
            Cow::Borrowed("later"),
            MigrationType::Simple,
            sqlx::SqlStr::from_static(sql),
            false,
        )
    });
    Migrator::with_migrations(migrations().iter().cloned().chain(newer).collect())
}

/// What the next version does when it starts, with the same lock.
async fn migrate_as_the_next_version(config: &StoreConfig) {
    let mut connection = migration_connection(config, Duration::from_secs(30))
        .await
        .expect("a connection");
    connection.lock().await.expect("the lock for migrations");
    let mut next = migrations_of_the_next_version();
    next.set_locking(false);
    next.create_schema(config.schema.clone());
    next.run(&mut connection).await.expect("the next version");
    connection.close().await.expect("closed");
}

/// Adds a row to the list of applied migrations, without changing any table.
async fn pretend(connection: &mut PgConnection, schema: &str, version: i64, success: bool) {
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO {schema}._sqlx_migrations
             (version, description, success, checksum, execution_time)
         VALUES ($1, 'pretended', $2, '', 1)"
    )))
    .bind(version)
    .bind(success)
    .execute(connection)
    .await
    .expect("a row");
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the log").extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// During a rolling upgrade, a node of the version before can start again, for example on
/// another machine. It changes nothing and says once that the database is newer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_older_node_starts_after_a_newer_one_has_migrated() {
    with_schema(async |config| {
        migrate_as_the_next_version(&config).await;
        let mut connection = plain_connection().await;
        let before = applied(&mut connection, &config.schema).await;
        assert_eq!(before.len(), migrations().iter().count() + NEWER.len());

        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        migrate(&config).await.expect("the older node");
        drop(guard);

        assert_eq!(applied(&mut connection, &config.schema).await, before);
        let text = String::from_utf8(log.0.lock().expect("the log").clone()).expect("text");
        assert_eq!(text.matches("WARN").count(), 1, "{text}");
        assert!(text.contains("newer version of Agata"), "{text}");
        assert!(text.contains(&NEWER[1].to_string()), "{text}");
        assert!(!text.contains("database migrations applied"), "{text}");
        connect(&config).await.expect("a pool").close().await;
    })
    .await;
}

/// The older node waits for the lock, so it never sees a part of the migrations.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_older_node_can_start_while_a_newer_one_migrates() {
    with_schema(async |config| {
        let older = async {
            let mut connection = plain_connection().await;
            let start = std::time::Instant::now();
            let list = format!("{}._sqlx_migrations", config.schema);
            // Until the newer node is between its two own migrations.
            loop {
                let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                    .bind(&list)
                    .fetch_one(&mut connection)
                    .await
                    .expect("an answer");
                if exists {
                    let done = applied(&mut connection, &config.schema).await;
                    if done.last().is_some_and(|(version, _)| *version == NEWER[0]) {
                        break;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(60), "it never comes");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            migrate(&config).await.expect("the older node");
            applied(&mut connection, &config.schema).await
        };
        let ((), seen) = tokio::join!(migrate_as_the_next_version(&config), older);
        assert_eq!(seen.last().map(|(version, _)| *version), Some(NEWER[1]));
    })
    .await;
}

/// Newer migrations hide nothing that is wrong with those that this node knows.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_older_node_still_refuses_what_does_not_fit() {
    with_schema(async |config| {
        let schema = &config.schema;
        migrate(&config).await.expect("the tables");
        let mut connection = plain_connection().await;
        let change = async |connection: &mut PgConnection, sql: &str| {
            let sql = sql.replace("LIST", &format!("{schema}._sqlx_migrations"));
            connection.execute(AssertSqlSafe(sql)).await.expect("done");
        };
        let refused = async || match migrate(&config).await {
            Err(StoreError::Migrate(error)) => error,
            other => panic!("{other:?}"),
        };
        let newest = migrations().iter().map(|m| m.version).max().expect("one");

        // One in between that this node does not know, without and with a newer one.
        let between = 20261221000002;
        pretend(&mut connection, schema, between, true).await;
        let error = refused().await;
        assert!(matches!(error, MigrateError::VersionMissing(v) if v == between));
        pretend(&mut connection, schema, NEWER[0], true).await;
        let error = refused().await;
        assert!(matches!(error, MigrateError::VersionMissing(v) if v == between));
        change(
            &mut connection,
            &format!("DELETE FROM LIST WHERE version = {between}"),
        )
        .await;
        migrate(&config).await.expect("only a newer one is left");

        // A changed one.
        change(
            &mut connection,
            "UPDATE LIST SET checksum = '' WHERE version = 20261221000001",
        )
        .await;
        let error = refused().await;
        assert!(matches!(
            error,
            MigrateError::VersionMismatch(20261221000001)
        ));
        change(
            &mut connection,
            &format!(
                "UPDATE LIST SET checksum = decode('{INIT_CHECKSUM}', 'hex')
                 WHERE version = 20261221000001"
            ),
        )
        .await;

        // One that has failed, also if it is newer.
        pretend(&mut connection, schema, NEWER[1], false).await;
        let error = refused().await;
        assert!(matches!(error, MigrateError::Dirty(v) if v == NEWER[1]));
        change(&mut connection, "DELETE FROM LIST WHERE NOT success").await;

        // One of this node that the newer version has never applied. It is not applied now.
        change(
            &mut connection,
            &format!("DELETE FROM LIST WHERE version = {newest}"),
        )
        .await;
        let before = applied(&mut connection, schema).await;
        let error = refused().await;
        assert!(
            matches!(error, MigrateError::VersionTooOld(a, b) if (a, b) == (newest, NEWER[0])),
            "{error:?}"
        );
        assert_eq!(applied(&mut connection, schema).await, before);
    })
    .await;
}
