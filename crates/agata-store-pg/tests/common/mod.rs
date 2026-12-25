//! A schema of its own for each test with PostgreSQL. Tests of other crates
//! include this file with `#[path]`.
//!
//! The schemas of all tests are listed in the table `public.agata_test_schema`.
//! A test holds an advisory lock while it uses its schema, so the next run can
//! tell what a killed one has left behind. Nothing else is ever dropped.
#![allow(dead_code)] // Not every test file uses everything.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::pin;
use std::str::FromStr;
use std::task::Poll;
use std::time::Duration;

use agata_store_pg::external_task::limit_statements;
use agata_store_pg::{Pool, StoreConfig, begin};
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection, Row};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const VARIABLE: &str = "AGATA_TEST_DATABASE_URL";

/// First key of the advisory locks, so that they differ from others.
const LOCKS: i32 = 0x0a6a_7a00;

/// The address of the test database. There is no default on purpose: the
/// tests must never run in a database that somebody uses.
pub fn database_url() -> String {
    std::env::var(VARIABLE)
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| {
            panic!(
                "set {VARIABLE} to a PostgreSQL database that is only for tests (CONTRIBUTING.md)"
            )
        })
}

/// A connection without any settings of Agata.
pub async fn plain_connection() -> PgConnection {
    let mut connection = PgConnection::connect(&database_url())
        .await
        .unwrap_or_else(|error| panic!("cannot connect to {VARIABLE}: {error}"));
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&mut connection)
        .await
        .expect("the name of the database");
    assert!(
        is_test_database(&name),
        "{VARIABLE} names the database {name:?}, but its name must contain the word `test`, such as in `agata_test`"
    );
    connection
}

/// Whether `test` is a word of the name, as in `agata_test`.
pub fn is_test_database(name: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "test")
}

/// Whether the helper gives out such names.
pub fn is_test_schema(name: &str) -> bool {
    name.strip_prefix("test_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// Lets only one test at a time change defaults of the database, also among
/// several runs. The lock goes with the connection.
pub async fn lock_database_defaults(connection: &mut PgConnection) {
    sqlx::query("SELECT pg_advisory_lock($1, 1)")
        .bind(LOCKS)
        .execute(connection)
        .await
        .expect("the lock for the defaults of the database");
}

/// Adds parameters to a database URL.
pub fn with_options(url: &str, options: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{options}")
}

/// Passes connections on to the test database, and replaces text of the client
/// by other text of the same length.
pub async fn forward(listener: TcpListener, from: &'static str, to: &'static str) {
    assert_eq!(from.len(), to.len());
    let target = PgConnectOptions::from_str(&database_url()).expect("a database URL");
    while let Ok((client, _)) = listener.accept().await {
        let server = TcpStream::connect((target.get_host(), target.get_port()))
            .await
            .expect("the test database");
        tokio::spawn(async move {
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = server.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_server, &mut to_client).await });
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(length @ 1..) = from_client.read(&mut buffer).await {
                let bytes = &mut buffer[..length];
                if !from.is_empty()
                    && let Some(at) = bytes.windows(from.len()).position(|w| w == from.as_bytes())
                {
                    bytes[at..at + from.len()].copy_from_slice(to.as_bytes());
                }
                if to_server.write_all(bytes).await.is_err() {
                    break;
                }
            }
        });
    }
}

/// Runs a test with a schema name that nobody else uses. The schema does not
/// exist yet, and is dropped at the end, also after a panic.
pub async fn with_schema<T>(test: impl AsyncFnOnce(StoreConfig) -> T) -> T {
    let mut owner = plain_connection().await;
    prepare(&mut owner).await;
    let schema = format!("test_{}", uuid::Uuid::now_v7().simple());
    register(&mut owner, &schema).await;

    let result = {
        let mut test = pin!(test(StoreConfig {
            database_url: database_url(),
            schema: schema.clone(),
            max_connections: 4,
        }));
        std::future::poll_fn(|context| {
            match catch_unwind(AssertUnwindSafe(|| test.as_mut().poll(context))) {
                Ok(Poll::Pending) => Poll::Pending,
                Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
                Err(panic) => Poll::Ready(Err(panic)),
            }
        })
        .await
    };
    let dropped = remove(&mut owner, &schema).await;
    match result {
        Ok(value) => {
            dropped.expect("dropping the schema of the test");
            value
        }
        Err(panic) => resume_unwind(panic),
    }
}

/// Creates the list of schemas and drops what killed runs have left behind.
async fn prepare(owner: &mut PgConnection) {
    let mut transaction = owner.begin().await.expect("a transaction");
    // `IF NOT EXISTS` alone fails if two tests create the table at once.
    sqlx::query("SELECT pg_advisory_xact_lock($1, 0)")
        .bind(LOCKS)
        .execute(&mut *transaction)
        .await
        .expect("the lock for the list of schemas");
    transaction
        .execute("CREATE TABLE IF NOT EXISTS public.agata_test_schema (name text PRIMARY KEY)")
        .await
        .expect("the list of schemas");
    transaction.commit().await.expect("a commit");

    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM public.agata_test_schema")
        .fetch_all(&mut *owner)
        .await
        .expect("the list of schemas");
    for name in names {
        let abandoned: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
            .bind(LOCKS)
            .bind(&name)
            .fetch_one(&mut *owner)
            .await
            .expect("a lock");
        if abandoned {
            let removed = remove(owner, &name).await;
            unlock(owner, &name).await;
            removed.expect("dropping a schema that a killed run has left");
        }
    }
}

/// Locks the name before anybody can see it in the list.
pub async fn register(owner: &mut PgConnection, schema: &str) {
    sqlx::query("SELECT pg_advisory_lock($1, hashtext($2))")
        .bind(LOCKS)
        .bind(schema)
        .execute(&mut *owner)
        .await
        .expect("a lock");
    sqlx::query("INSERT INTO public.agata_test_schema (name) VALUES ($1)")
        .bind(schema)
        .execute(&mut *owner)
        .await
        .expect("an entry in the list of schemas");
}

async fn unlock(owner: &mut PgConnection, schema: &str) {
    sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2))")
        .bind(LOCKS)
        .bind(schema)
        .execute(owner)
        .await
        .expect("an unlock");
}

pub async fn remove(owner: &mut PgConnection, schema: &str) -> Result<(), sqlx::Error> {
    assert!(
        is_test_schema(schema),
        "{schema:?} is not a schema of a test"
    );
    // A connection that the test has left open must not block this forever.
    owner.execute("SET lock_timeout = '10s'").await?;
    owner
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
        )))
        .await?;
    sqlx::query("DELETE FROM public.agata_test_schema WHERE name = $1")
        .bind(schema)
        .execute(owner)
        .await?;
    Ok(())
}

pub async fn schema_exists(connection: &mut PgConnection, schema: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_namespace WHERE nspname = $1)")
        .bind(schema)
        .fetch_one(connection)
        .await
        .expect("a look at the schemas")
}

/// A statement with the types of its parameters, and with values for them.
pub struct Prepared<'a> {
    pub types: &'a str,
    pub statement: &'a str,
    pub values: String,
}

/// The plan of each statement, and how many buffers it reads, on a connection that has
/// made its plans before `grow` has filled the tables. Nothing tells the server to make
/// new ones.
pub async fn with_old_plans(
    pool: &Pool,
    statements: &[Prepared<'_>],
    grow: &str,
) -> Vec<(String, f64)> {
    let mut connection = pool.acquire().await.expect("a connection");
    let mut sql = async |statement: String| -> Vec<String> {
        // As the engine does before its statements.
        let mut transaction = begin(&mut connection).await.expect("a transaction");
        limit_statements(&mut transaction, Duration::from_secs(60))
            .await
            .expect("limited");
        let rows = sqlx::raw_sql(AssertSqlSafe(statement))
            .fetch_all(&mut *transaction)
            .await
            .expect("SQL");
        transaction.rollback().await.expect("rolled back");
        let lines = rows.iter().filter_map(|row| row.try_get(0).ok());
        lines.collect()
    };
    for (n, prepared) in statements.iter().enumerate() {
        let Prepared {
            types,
            statement,
            values,
        } = prepared;
        sql(format!(
            "SET LOCAL plan_cache_mode = force_generic_plan;
             PREPARE s{n} ({types}) AS {statement}; EXPLAIN EXECUTE s{n} ({values})"
        ))
        .await;
    }
    pool.execute(AssertSqlSafe(grow.to_owned()))
        .await
        .expect("more rows");
    let mut found = Vec::new();
    for (n, prepared) in statements.iter().enumerate() {
        let plan = sql(format!(
            "SET LOCAL plan_cache_mode = force_generic_plan;
             EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) EXECUTE s{n} ({})",
            prepared.values
        ))
        .await;
        // The first line is about the whole statement.
        let all = plan.iter().find(|line| line.contains("Buffers: shared"));
        let words = all.expect("a number of buffers").split([' ', ',']);
        let buffers = words
            .filter_map(|word| {
                let hit = word.strip_prefix("hit=");
                hit.or_else(|| word.strip_prefix("read="))
            })
            .map(|number| number.parse::<f64>().expect("a number"))
            .sum();
        found.push((plan.join("\n"), buffers));
    }
    found
}
