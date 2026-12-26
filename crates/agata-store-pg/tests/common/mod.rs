//! A schema of its own for each test with PostgreSQL. Tests of other crates
//! include this file with `#[path]`.
//!
//! The schemas of all tests are listed in the table `public.agata_test_schema`.
//! A test holds an advisory lock while it uses its schema, so the next run can
//! tell what a killed one has left behind. Nothing else is ever dropped.
#![allow(dead_code)] // Not every test file uses everything.

use std::collections::HashSet;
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

/// What a statement has done.
pub struct Done {
    pub plan: String,
    pub buffers: f64,
    /// Rows that it has got from an index, in all loops, and rows that it has thrown away.
    pub rows: f64,
}

impl Done {
    fn of(plan: &[String]) -> Self {
        let after = |line: &str, label: &str| -> Option<f64> {
            let (_, rest) = line.rsplit_once(label)?;
            let end = rest.find([' ', ',', ')']).unwrap_or(rest.len());
            Some(rest[..end].parse().expect("a number"))
        };
        // The first line is about the whole statement.
        let all = plan.iter().find(|line| line.contains("Buffers: shared"));
        let all = all.expect("a number of buffers");
        let buffers = ["hit=", "read="].iter().filter_map(|label| {
            let shared = all.split(", ").next()?;
            after(shared, label)
        });
        let buffers = buffers.sum();
        let mut rows = 0.0;
        let mut loops = 1.0;
        for line in plan {
            if let Some(count) = after(line, "loops=") {
                loops = count;
                if line.contains("Index") && line.contains("Scan") {
                    rows += loops * after(line, "rows=").expect("rows");
                }
            } else if line.contains("Rows Removed by") {
                rows += loops * after(line, ": ").expect("a number");
            }
        }
        Self {
            plan: plan.join("\n"),
            buffers,
            rows,
        }
    }
}

/// What tables have when a connection makes its plans.
pub struct Small {
    pub name: String,
    /// Fills the empty tables.
    pub rows: String,
    /// Fills them further, after the plans are made.
    pub large: String,
    /// Whether they get a VACUUM, or only an ANALYZE. Without the first, PostgreSQL thinks
    /// that reading from an index alone is not possible.
    pub is_vacuumed: bool,
}

impl Small {
    /// Leaves only these rows, and lets the server look at them.
    async fn fill(&self, pool: &Pool, tables: &[&str]) {
        for table in tables {
            sql(pool, &format!("TRUNCATE {table} CASCADE")).await;
        }
        sql(pool, &self.rows).await;
        look_at(pool, tables, self.is_vacuumed).await;
    }
}

async fn look_at(pool: &Pool, tables: &[&str], vacuum: bool) {
    let vacuum = if vacuum { "VACUUM " } else { "" };
    for table in tables {
        sql(pool, &format!("{vacuum}ANALYZE {table}")).await;
    }
}

/// Otherwise the server could forget the plans, or make other ones.
async fn stop_autovacuum(pool: &Pool, tables: &[&str]) {
    for table in tables {
        let stop = format!("ALTER TABLE {table} SET (autovacuum_enabled = off)");
        sql(pool, &stop).await;
    }
}

impl Prepared<'_> {
    fn prepare(&self, n: usize) -> String {
        format!("PREPARE s{n} ({}) AS {}", self.types, self.statement)
    }

    fn explain(&self, n: usize, options: &str) -> String {
        format!("EXPLAIN {options} EXECUTE s{n} ({})", self.values)
    }
}

const RUN: &str = "(ANALYZE, BUFFERS, TIMING OFF)";

/// What each statement does with plans for each of the `small` tables, once they are large.
/// The same plan reads the same rows. So the tables, which take long to fill, become large
/// only for as many of the small ones as it needs to try every different plan of every
/// statement.
pub async fn with_old_plans<'a>(
    pool: &Pool,
    statements: &[Prepared<'_>],
    tables: &[&str],
    small: &'a [Small],
) -> Vec<(&'a str, Vec<Done>)> {
    let mut found = Vec::new();
    for small in with_different_plans(pool, statements, tables, small).await {
        let done = with_plans_for(pool, statements, tables, small).await;
        found.push((&*small.name, done));
    }
    found
}

/// Those of the `small` tables that together lead to every different plan of every
/// statement.
async fn with_different_plans<'a>(
    pool: &Pool,
    statements: &[Prepared<'_>],
    tables: &[&str],
    small: &'a [Small],
) -> Vec<&'a Small> {
    stop_autovacuum(pool, tables).await;
    let mut connection = pool.acquire().await.expect("a connection");
    let mut texts = HashSet::new();
    let different = statements.iter().enumerate();
    let different: Vec<_> = different
        .filter(|(_, prepared)| texts.insert(prepared.statement))
        .collect();
    for (n, prepared) in &different {
        sql_on(&mut connection, &prepared.prepare(*n)).await;
    }
    let mut plans = Vec::new();
    for small in small {
        small.fill(pool, tables).await;
        let mut of_small = HashSet::new();
        for (n, prepared) in &different {
            let plan = explained(&mut connection, &prepared.explain(*n, "(COSTS OFF)")).await;
            of_small.insert((*n, plan));
        }
        plans.push((small, of_small));
    }
    connection.close().await.expect("closed");
    let mut missing: HashSet<_> = plans.iter().flat_map(|(_, plans)| plans).cloned().collect();
    let mut chosen = Vec::new();
    while !missing.is_empty() {
        let next = plans
            .iter()
            .max_by_key(|(_, plans)| plans.intersection(&missing).count());
        let (small, plans) = next.expect("somebody has the plan");
        missing.retain(|plan| !plans.contains(plan));
        chosen.push(*small);
    }
    chosen
}

/// What each statement does now, with new plans.
pub async fn with_new_plans(
    pool: &Pool,
    statements: &[Prepared<'_>],
    tables: &[&str],
) -> Vec<Done> {
    look_at(pool, tables, true).await;
    let mut connection = pool.acquire().await.expect("a connection");
    let mut done = Vec::new();
    for (n, prepared) in statements.iter().enumerate() {
        sql_on(&mut connection, &prepared.prepare(n)).await;
        done.push(Done::of(
            &explained(&mut connection, &prepared.explain(n, RUN)).await,
        ));
    }
    connection.close().await.expect("closed");
    done
}

/// What each statement does on a connection that has made its plans when the `tables` had
/// only what is `small`, and before they became large. Nothing in the tables tells the
/// server to make new plans.
///
/// But each schema that another test creates or drops makes all sessions of the database
/// forget their plans. A new plan has other costs. Then it starts again.
async fn with_plans_for(
    pool: &Pool,
    statements: &[Prepared<'_>],
    tables: &[&str],
    small: &Small,
) -> Vec<Done> {
    for _ in 0..50 {
        small.fill(pool, tables).await;
        // It has no plans yet.
        let mut connection = pool.acquire().await.expect("a connection");
        let mut old = Vec::new();
        for (n, prepared) in statements.iter().enumerate() {
            sql_on(&mut connection, &prepared.prepare(n)).await;
            old.push(explained(&mut connection, &prepared.explain(n, "")).await);
        }
        sql(pool, &small.large).await;
        let mut found = Vec::new();
        for (n, prepared) in statements.iter().enumerate() {
            let plan = explained(&mut connection, &prepared.explain(n, RUN)).await;
            let cost = |plan: &[String]| {
                let (_, cost) = plan[0].split_once("(cost=").expect("costs");
                cost.split_once(')').expect("an end").0.to_owned()
            };
            if cost(&plan) == cost(&old[n]) {
                found.push(Done::of(&plan));
            }
        }
        connection.close().await.expect("closed");
        if found.len() == statements.len() {
            return found;
        }
    }
    panic!("the server has made new plans again and again");
}

async fn sql_on(connection: &mut PgConnection, statement: &str) {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(connection)
        .await
        .expect("SQL");
}

async fn sql(pool: &Pool, statement: &str) {
    pool.execute(AssertSqlSafe(statement.to_owned()))
        .await
        .expect("SQL");
}

/// The lines of a plan, in a transaction as those of the engine, which is rolled back.
async fn explained(connection: &mut PgConnection, explain: &str) -> Vec<String> {
    let mut transaction = begin(connection).await.expect("a transaction");
    limit_statements(&mut transaction, Duration::from_secs(60))
        .await
        .expect("limited");
    let explain = format!("SET LOCAL plan_cache_mode = force_generic_plan; {explain}");
    let rows = sqlx::raw_sql(AssertSqlSafe(explain))
        .fetch_all(&mut *transaction)
        .await
        .expect("a plan");
    transaction.rollback().await.expect("rolled back");
    let lines = rows.iter().filter_map(|row| row.try_get(0).ok());
    lines.collect()
}
