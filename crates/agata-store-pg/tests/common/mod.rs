//! A schema of its own for each test with PostgreSQL. Tests of other crates
//! include this file with `#[path]`.
//!
//! The schemas of all tests are listed in the table `public.agata_test_schema`.
//! A test holds an advisory lock while it uses its schema, so the next run can
//! tell what a killed one has left behind. Nothing else is ever dropped.
#![allow(dead_code)] // Not every test file uses everything.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::pin;
use std::task::Poll;

use agata_store_pg::StoreConfig;
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};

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
    assert_ne!(
        name, "agata",
        "{VARIABLE} must not be the database of Agata"
    );
    connection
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
