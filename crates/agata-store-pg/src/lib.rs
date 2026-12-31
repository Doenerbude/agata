//! PostgreSQL persistence for Agata.
//!
//! All tables live in a dedicated schema (default `agata`, ADO-9). It is set as
//! the connection's `search_path`, so SQL in this crate is written unqualified.

pub mod definition;
pub mod external_task;
pub mod idempotency;
pub mod instance;
pub mod job;
pub mod list;
pub mod message;
pub mod read;
pub mod schedule;

use std::collections::BTreeSet;
use std::fmt;
use std::pin::pin;
use std::str::FromStr;
use std::time::Duration;

use jiff::{RoundMode, TimestampRound, Unit};
use jiff_sqlx::ToSqlx;
use sqlx::migrate::{Migrate, MigrateError, Migrator};
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions};
use sqlx::{Connection, PgTransaction, Postgres};

pub use sqlx::PgPool as Pool;

/// Migrations embedded at compile time from `/migrations`.
pub fn migrations() -> Migrator {
    sqlx::migrate!("../../migrations")
}

#[derive(thiserror::Error)]
pub enum StoreError {
    #[error("invalid schema name {0:?}: use lowercase letters, digits and '_'")]
    InvalidSchema(String),
    #[error(
        "the connection does not use the schema {0:?}: a pooler in between must pass on the startup parameter `options`"
    )]
    SettingsLost(String),
    /// Something has changed the instance without locking it.
    #[error("rows of the process instance {0} that a command changes do not exist")]
    RowsMissing(sqlx::types::Uuid),
    /// The connection was lost before the transaction, so nothing has happened.
    #[error("no transaction could begin: {0}")]
    Begin(sqlx::Error),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// Only the message: the details of an error of PostgreSQL can have the values of
/// a row.
impl fmt::Debug for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StoreError({self})")
    }
}

/// The SQLSTATE of an error that the server has reported. Unlike its details, it
/// never has a value of a row, so it can be logged.
pub fn sqlstate(error: &sqlx::Error) -> Option<String> {
    let code = error.as_database_error()?.code()?;
    Some(code.into_owned())
}

/// Whether the database cannot be reached, is overloaded or ends its work, so that
/// trying again can help. Otherwise the statement is wrong.
pub fn is_away(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        // Connections, resources, the operator, and a transaction that was idle.
        error => sqlstate(error).is_some_and(|code| {
            let classes = ["08", "53", "57", "25P03"];
            classes.iter().any(|class| code.starts_with(class))
        }),
    }
}

#[derive(Clone)]
pub struct StoreConfig {
    pub database_url: String,
    pub schema: String,
    pub max_connections: u32,
}

/// Leaves out the database URL.
impl fmt::Debug for StoreConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            database_url: _,
            schema,
            max_connections,
        } = self;
        f.debug_struct("StoreConfig")
            .field("schema", schema)
            .field("max_connections", max_connections)
            .finish_non_exhaustive()
    }
}

/// Validates a schema name so it can be safely interpolated into SQL.
fn check_schema(schema: &str) -> Result<(), StoreError> {
    let mut chars = schema.chars();
    let ok = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && schema.len() <= 63;
    if ok {
        Ok(())
    } else {
        Err(StoreError::InvalidSchema(schema.to_owned()))
    }
}

/// Options of every connection. They win over defaults of the database, the
/// role and the URL. A pooler must keep them (docs/03-architecture.md, §10).
fn options(cfg: &StoreConfig) -> Result<PgConnectOptions, StoreError> {
    check_schema(&cfg.schema)?;
    Ok(parse_url(&cfg.database_url)?
        .application_name("agata")
        .options([
            ("search_path", cfg.schema.as_str()),
            ("default_transaction_isolation", "read committed"),
            ("idle_in_transaction_session_timeout", "60s"),
        ]))
}

/// The parameters of a database URL that sqlx knows, besides `options[…]`.
const URL_PARAMETERS: [&str; 18] = [
    "sslmode",
    "ssl-mode",
    "sslrootcert",
    "ssl-root-cert",
    "ssl-ca",
    "sslcert",
    "ssl-cert",
    "sslkey",
    "ssl-key",
    "statement-cache-capacity",
    "host",
    "hostaddr",
    "port",
    "dbname",
    "user",
    "password",
    "application_name",
    "options",
];

/// Reads the database URL. sqlx logs a parameter that it does not know together with
/// its value, which can be a password with a typo in its name. So its messages are
/// dropped, and only the name is logged here.
fn parse_url(url: &str) -> Result<PgConnectOptions, sqlx::Error> {
    let quiet = tracing::subscriber::NoSubscriber::default();
    let options = tracing::subscriber::with_default(quiet, || PgConnectOptions::from_str(url))?;
    let query = url.split_once('?').map_or("", |(_, query)| query);
    for (name, _) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        if !URL_PARAMETERS.contains(&name) && !name.starts_with("options") {
            tracing::warn!(
                name = %name.escape_debug(),
                "the database URL has an unknown parameter, which has no effect"
            );
        }
    }
    Ok(options)
}

/// How long a connection of the pool can be idle before it is tested when somebody
/// takes it. Under load, this saves a round trip for each command.
const UNTESTED: Duration = Duration::from_secs(1);

/// Begins the transaction of a command, in one round trip.
///
/// Its statements use generic plans, because planning takes about as long as
/// running them. The plans avoid to read whole tables if there is another way: a
/// connection keeps its plans, also those that it has made while the tables were
/// almost empty.
///
/// # Errors
///
/// Only [`StoreError::Begin`]. The connection must not be used again then.
pub async fn begin(connection: &mut PgConnection) -> Result<PgTransaction<'_>, StoreError> {
    begin_read(connection).await.map_err(StoreError::Begin)
}

/// The same for reads, which have only errors of the database. Without it, a statement can
/// get another plan than the one that its test has seen.
///
/// # Errors
///
/// Only those of the database. The connection must not be used again then.
pub async fn begin_read(connection: &mut PgConnection) -> Result<PgTransaction<'_>, sqlx::Error> {
    connection
        .begin_with(
            "BEGIN; SET LOCAL plan_cache_mode = force_generic_plan; SET LOCAL enable_seqscan = off",
        )
        .await
}

/// A connection that surely still works, for whoever does not try again. A command
/// saves this round trip, because [`begin`] tells it.
///
/// # Errors
///
/// Those of the pool, and the last one if more connections are lost than the pool can
/// have.
pub async fn tested(pool: &Pool) -> Result<PoolConnection<Postgres>, sqlx::Error> {
    let mut left = pool.options().get_max_connections();
    loop {
        let mut connection = pool.acquire().await?;
        match connection.ping().await {
            Ok(()) => return Ok(connection),
            Err(error) => {
                drop(connection.detach());
                left = left.checked_sub(1).ok_or(error)?;
            }
        }
    }
}

/// Opens a connection pool whose connections use the schema as search_path,
/// `READ COMMITTED` and time limits (ADR-0064).
pub async fn connect(cfg: &StoreConfig) -> Result<PgPool, StoreError> {
    let opts = options(cfg)?.options([("statement_timeout", "30s")]);
    let pool = PgPoolOptions::new()
        .max_connections(cfg.max_connections)
        .test_before_acquire(false)
        .before_acquire(|connection, state| {
            Box::pin(async move {
                if state.idle_for >= UNTESTED {
                    connection.ping().await?;
                }
                Ok(true)
            })
        })
        // Its buffers have grown with the largest value, and never shrink alone.
        .after_release(|connection, _| {
            connection.shrink_buffers();
            Box::pin(async { Ok(true) })
        })
        .connect_with(opts)
        .await?;
    check_settings(&mut *pool.acquire().await?, &cfg.schema).await?;
    Ok(pool)
}

/// Finds out whether something in between, such as a pooler, has dropped the
/// startup options.
async fn check_settings(connection: &mut PgConnection, schema: &str) -> Result<(), StoreError> {
    let used: String = sqlx::query_scalar("SELECT current_setting('search_path')")
        .fetch_one(connection)
        .await?;
    if used == schema {
        Ok(())
    } else {
        Err(StoreError::SettingsLost(schema.to_owned()))
    }
}

/// How long a node waits for a server that is starting, as the pool does.
const CONNECT_LIMIT: Duration = Duration::from_secs(30);

/// How long a node waits for the migrations of another one without a word.
const QUIET_WAIT: Duration = Duration::from_secs(5);

/// How long a migration waits for a table that others use. Everybody who comes after it
/// waits behind it, so it gives up soon, and tries again after a pause. But it waits for a
/// second longer than `deadlock_timeout`, which is one second by default: only after that,
/// PostgreSQL stops an automatic VACUUM for it. The setting is in milliseconds.
const TABLE_WAIT: &str = "SELECT set_config('lock_timeout',
    least(setting::bigint + 1000, 2147483647)::text, false)
    FROM pg_settings WHERE name = 'deadlock_timeout'";
const TABLE_PAUSE: Duration = Duration::from_secs(1);

/// How often it tries. No transaction of Agata is open for as long as that.
const TABLE_TRIES: u32 = 150;

/// The connection for [`migrate`]; public only for tests.
///
/// Statements and waiting for locks may take long. But a node that has stopped
/// between two statements loses the connection, and with it the lock.
#[doc(hidden)]
pub async fn migration_connection(
    cfg: &StoreConfig,
    limit: Duration,
) -> Result<PgConnection, StoreError> {
    let opts = options(cfg)?.options([
        ("statement_timeout", "0"),
        ("lock_timeout", "0"),
        ("idle_session_timeout", "60s"),
    ]);
    // Only a pool tries again while the server is starting.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(limit)
        .connect_lazy_with(opts);
    Ok(pool.acquire().await?.detach())
}

/// Waits for a future, and logs a warning if it takes longer than `limit`.
async fn warn_if_slow<T>(future: impl Future<Output = T>, limit: Duration, schema: &str) -> T {
    let mut future = pin!(future);
    if let Ok(value) = tokio::time::timeout(limit, &mut future).await {
        return value;
    }
    tracing::warn!(schema, "waiting for the migrations of another node");
    future.await
}

/// Creates the schema if needed and applies pending migrations.
///
/// Both happen under the advisory lock of sqlx, so nodes can start at once. If a later
/// version of Agata has migrated the database, nothing is changed and a warning is logged,
/// so that nodes of two versions can work together during an upgrade (ADR-0017).
///
/// # Errors
///
/// Among others, if an applied migration has failed, has changed, or is unknown and not
/// newer than all of this version, or if one of this version is missing in a newer database.
pub async fn migrate(cfg: &StoreConfig) -> Result<(), StoreError> {
    let mut connection = migration_connection(cfg, CONNECT_LIMIT).await?;
    let result = migrate_on(&mut connection, &cfg.schema).await;
    // This also frees the lock.
    let _ = connection.close().await;
    match result? {
        None => tracing::info!(schema = cfg.schema, "database migrations applied"),
        Some(newest) => tracing::warn!(
            schema = cfg.schema,
            newest_migration = newest,
            "a newer version of Agata has migrated the database: this node works on and changes no tables, but only consecutive minor versions work together, so update it soon"
        ),
    }
    Ok(())
}

/// Returns the newest applied migration if it is of a later version of Agata.
async fn migrate_on(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Option<i64>, StoreError> {
    check_settings(connection, schema).await?;
    warn_if_slow(connection.lock(), QUIET_WAIT, schema).await?;
    let mut migrator = migrations();
    migrator.set_locking(false);
    // sqlx puts the name into its SQL as it is: `options` has checked it.
    migrator.create_schema(schema.to_owned());
    // Nobody else migrates until this connection ends, so this stays true.
    let newest = newer_migration(connection, &migrator).await?;
    // The others are checked already. sqlx still checks the checksums, and that none has failed.
    migrator.set_ignore_missing(newest.is_some());
    sqlx::query(TABLE_WAIT).execute(&mut *connection).await?;
    for _ in 1..TABLE_TRIES {
        match migrator.run(&mut *connection).await {
            // Nothing of this migration is there, and those before it stay.
            Err(error) if has_not_got_its_table(&error) => {
                tracing::warn!(schema, "a migration waits until nobody uses its table");
                tokio::time::sleep(TABLE_PAUSE).await;
            }
            result => return Ok(result.map(|()| newest)?),
        }
    }
    migrator.run(connection).await?;
    Ok(newest)
}

/// The newest applied migration, if it is newer than all that this version knows. sqlx
/// refuses every migration that it does not know. Here, only newer ones are fine, and only if
/// nothing else is unknown and this version has nothing to add: it must not change tables
/// that a later version has made.
async fn newer_migration(
    connection: &mut PgConnection,
    migrator: &Migrator,
) -> Result<Option<i64>, StoreError> {
    let list = "_sqlx_migrations";
    let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(list)
        .fetch_one(&mut *connection)
        .await?;
    if !exists {
        return Ok(None);
    }
    let applied = connection.list_applied_migrations(list).await?;
    let applied: BTreeSet<i64> = applied.iter().map(|migration| migration.version).collect();
    let known: BTreeSet<i64> = migrator.iter().map(|migration| migration.version).collect();
    let Some(&newest) = applied.last().filter(|newest| Some(*newest) > known.last()) else {
        return Ok(None);
    };
    let is_older = |version: &&i64| Some(*version) < known.last();
    if let Some(&unknown) = applied.difference(&known).find(is_older) {
        return Err(MigrateError::VersionMissing(unknown).into());
    }
    if let Some(&pending) = known.difference(&applied).next() {
        return Err(MigrateError::VersionTooOld(pending, newest).into());
    }
    Ok(Some(newest))
}

/// It has waited for too long, or PostgreSQL has ended a deadlock. Both can go well next time.
fn has_not_got_its_table(error: &MigrateError) -> bool {
    let (MigrateError::Execute(error) | MigrateError::ExecuteMigration(error, _)) = error else {
        return false;
    };
    matches!(sqlstate(error).as_deref(), Some("55P03" | "40P01"))
}

/// The value to bind for a `timestamptz` column. PostgreSQL keeps microseconds,
/// so nanoseconds are cut off. `jiff-sqlx` alone would move times before 2000
/// forward instead.
pub fn timestamptz(at: jiff::Timestamp) -> jiff_sqlx::Timestamp {
    let microseconds = TimestampRound::new()
        .smallest(Unit::Microsecond)
        .mode(RoundMode::Floor);
    // Never fails: the earliest timestamp is a whole second.
    at.round(microseconds).unwrap_or(at).to_sqlx()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::{
        StoreConfig, StoreError, check_schema, connect, migrate, migration_connection, parse_url,
        warn_if_slow,
    };

    fn config(database_url: &str, schema: &str) -> StoreConfig {
        StoreConfig {
            database_url: database_url.into(),
            schema: schema.into(),
            max_connections: 1,
        }
    }

    #[test]
    fn debug_output_leaves_out_the_database_url() {
        let text = format!("{:?}", config("postgres://user:pass@host/name", "agata"));
        assert!(
            text.contains("agata") && !text.contains("postgres:"),
            "{text}"
        );
    }

    /// The URL cannot be parsed, so the schema was checked before it was used.
    #[tokio::test]
    async fn a_wrong_schema_name_fails_before_connecting() {
        let config = config("no url", "x; DROP TABLE y");
        let migrated = migrate(&config).await;
        assert!(matches!(migrated, Err(StoreError::InvalidSchema(_))));
        let connected = connect(&config).await;
        assert!(matches!(connected, Err(StoreError::InvalidSchema(_))));
    }

    /// A server that takes the connection and never says anything.
    #[tokio::test]
    async fn a_silent_server_ends_with_an_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let config = config(&format!("postgres://a:a@127.0.0.1:{port}/a"), "agata");
        let attempt = migration_connection(&config, Duration::from_millis(200));
        let result = tokio::time::timeout(Duration::from_secs(5), attempt).await;
        assert!(matches!(result, Ok(Err(StoreError::Db(_)))));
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

    #[tokio::test]
    async fn only_a_long_wait_is_logged_and_only_once() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let text = || String::from_utf8(log.0.lock().expect("the log").clone()).expect("text");

        assert_eq!(
            warn_if_slow(async { 1 }, Duration::from_secs(5), "a").await,
            1
        );
        assert_eq!(text(), "");
        let slow = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            2
        };
        assert_eq!(warn_if_slow(slow, Duration::from_millis(20), "a").await, 2);
        assert_eq!(text().matches("WARN").count(), 1, "{}", text());
    }

    #[test]
    fn a_parameter_that_nobody_knows_is_logged_without_its_value() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let url = "postgres://a:secret1@h/d?pasword=secret2&sslmode=require&options[x]=secret3";
        parse_url(url).expect("a URL");
        let text = String::from_utf8(log.0.lock().expect("the log").clone()).expect("text");
        assert_eq!(text.matches("WARN").count(), 1, "{text}");
        assert!(
            text.contains("pasword") && !text.contains("secret"),
            "{text}"
        );
    }

    #[test]
    fn schema_names() {
        assert!(check_schema("agata").is_ok());
        assert!(check_schema("tenant_42").is_ok());
        assert!(check_schema("Agata").is_err());
        assert!(check_schema("x; DROP TABLE y").is_err());
        assert!(check_schema("").is_err());
    }
}
