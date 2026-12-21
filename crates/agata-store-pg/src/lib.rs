//! PostgreSQL persistence for Agata.
//!
//! All tables live in a dedicated schema (default `agata`, ADO-9). It is set as
//! the connection's `search_path`, so SQL in this crate is written unqualified.

use std::str::FromStr;

use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

pub use sqlx::PgPool as Pool;

/// Migrations embedded at compile time from `/migrations`.
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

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

/// Opens a connection pool whose connections use `schema` as search_path.
pub async fn connect(cfg: &StoreConfig) -> Result<PgPool, StoreError> {
    check_schema(&cfg.schema)?;
    let opts = PgConnectOptions::from_str(&cfg.database_url)?
        .application_name("agata")
        .options([("search_path", cfg.schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(cfg.max_connections)
        .connect_with(opts)
        .await?;
    Ok(pool)
}

/// Creates the schema if needed and applies pending migrations.
/// sqlx takes a PostgreSQL advisory lock, so concurrent nodes are safe.
pub async fn migrate(pool: &PgPool, schema: &str) -> Result<(), StoreError> {
    check_schema(schema)?;
    sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS {schema}"))
        .execute(pool)
        .await?;
    MIGRATOR.run(pool).await?;
    tracing::info!(schema, "database migrations applied");
    Ok(())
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
