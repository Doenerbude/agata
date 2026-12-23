//! PostgreSQL persistence for Agata.
//!
//! All tables live in a dedicated schema (default `agata`, ADO-9). It is set as
//! the connection's `search_path`, so SQL in this crate is written unqualified.

use std::str::FromStr;

use jiff::{RoundMode, TimestampRound, Unit};
use jiff_sqlx::ToSqlx;
use sqlx::Connection;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions};

pub use sqlx::PgPool as Pool;

/// Migrations embedded at compile time from `/migrations`.
pub fn migrations() -> Migrator {
    sqlx::migrate!("../../migrations")
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("invalid schema name {0:?}: use lowercase letters, digits and '_'")]
    InvalidSchema(String),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

#[derive(Debug, Clone)]
pub struct StoreConfig {
    pub database_url: String,
    pub schema: String,
    pub max_connections: u32,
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
/// role and the URL. A pooler must work in session mode.
fn options(cfg: &StoreConfig) -> Result<PgConnectOptions, StoreError> {
    check_schema(&cfg.schema)?;
    Ok(PgConnectOptions::from_str(&cfg.database_url)?
        .application_name("agata")
        .options([
            ("search_path", cfg.schema.as_str()),
            ("default_transaction_isolation", "read committed"),
            ("idle_in_transaction_session_timeout", "60s"),
        ]))
}

/// Opens a connection pool whose connections use the schema as search_path,
/// `READ COMMITTED` and time limits (ADR-0064).
pub async fn connect(cfg: &StoreConfig) -> Result<PgPool, StoreError> {
    let opts = options(cfg)?.options([("statement_timeout", "30s")]);
    let pool = PgPoolOptions::new()
        .max_connections(cfg.max_connections)
        .connect_with(opts)
        .await?;
    Ok(pool)
}

/// Creates the schema if needed and applies pending migrations.
///
/// Both happen under the advisory lock of sqlx, so nodes can start at once.
/// The connection has no time limits: waiting for another node and changing a
/// large table can take long.
pub async fn migrate(cfg: &StoreConfig) -> Result<(), StoreError> {
    let opts = options(cfg)?.options([("statement_timeout", "0"), ("lock_timeout", "0")]);
    let mut connection = PgConnection::connect_with(&opts).await?;
    let mut migrator = migrations();
    // sqlx puts the name into its SQL as it is: `options` has checked it.
    migrator.create_schema(cfg.schema.clone());
    // After an error, the lock goes with the connection.
    migrator.run(&mut connection).await?;
    connection.close().await?;
    tracing::info!(schema = cfg.schema, "database migrations applied");
    Ok(())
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
    use super::check_schema;

    #[test]
    fn schema_names() {
        assert!(check_schema("agata").is_ok());
        assert!(check_schema("tenant_42").is_ok());
        assert!(check_schema("Agata").is_err());
        assert!(check_schema("x; DROP TABLE y").is_err());
        assert!(check_schema("").is_err());
    }
}
