//! The rows of deployments and process definitions.
//!
//! One function for each statement. What the stored definitions mean is up to the
//! engine.

use std::time::Duration;

use jiff::Timestamp;
use sqlx::FromRow;
use sqlx::postgres::PgConnection;
use sqlx::types::Uuid;

use crate::timestamptz;

/// First key of the advisory lock for deployments; the second one is the schema.
/// Locks with two keys never meet those with one, such as the lock of sqlx for
/// migrations.
const DEPLOYMENTS: i32 = 0x0a6a_7a01;

/// Lets only one transaction at a time give out versions in this schema. It has
/// to run in a transaction, whose end frees the lock.
///
/// PostgreSQL serves the nodes in the order in which they ask. `false` means that
/// `limit` was not enough; the transaction can then only be rolled back.
pub async fn lock_deployments(
    connection: &mut PgConnection,
    limit: Duration,
) -> Result<bool, sqlx::Error> {
    // 0 would mean no limit.
    let limit = limit.as_millis().max(1);
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(format!("{limit}ms"))
        .execute(&mut *connection)
        .await?;
    // The limit is for the lock alone: the next statements run without it.
    let locked = sqlx::query(
        "SELECT pg_advisory_xact_lock($1, current_schema()::regnamespace::oid::int4),
                set_config('lock_timeout', '0', true)",
    )
    .bind(DEPLOYMENTS)
    .execute(connection)
    .await;
    match locked {
        Ok(_) => Ok(true),
        Err(error) if is_timeout(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether `lock_timeout` or `statement_timeout` has ended a statement, or
/// somebody has canceled it. It has changed nothing.
pub fn is_timeout(error: &sqlx::Error) -> bool {
    // `lock_not_available` and `query_canceled`
    let code = error.as_database_error().and_then(|error| error.code());
    matches!(code.as_deref(), Some("55P03" | "57014"))
}

/// A deployment with everything that belongs to it.
pub struct Deployment<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub at: Timestamp,
    pub files: Vec<File<'a>>,
    pub definitions: Vec<Definition<'a>>,
}

pub struct File<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub content: &'a [u8],
}

/// Each key may be there only once.
pub struct Definition<'a> {
    pub id: Uuid,
    /// The ID of its file.
    pub file: Uuid,
    pub key: &'a str,
    pub name: Option<&'a str>,
    pub version_tag: Option<&'a str>,
    pub history_ttl_days: Option<i32>,
    pub compiled: &'a [u8],
    pub format: i16,
}

/// The statement of [`insert`]; public only for tests of its plan.
#[doc(hidden)]
pub const INSERT: &str = "
    WITH new_deployment AS (
        INSERT INTO deployment (id, name, created_at) VALUES ($1, $2, $3)
    ), new_resource AS (
        INSERT INTO resource (id, deployment_id, name, content, sha256)
        SELECT id, $1, name, content, sha256(content)
        FROM UNNEST($4::uuid[], $5::text[], $6::bytea[]) AS f (id, name, content)
    )
    INSERT INTO process_definition
        (id, resource_id, key, name, version_tag, history_ttl, compiled, compiled_format,
         deployment_id, created_at, version)
    SELECT id, resource_id, key, name, version_tag, make_interval(days => ttl), compiled, format,
           $1, $3,
           1 + coalesce((
               SELECT max(old.version) FROM process_definition old
               WHERE old.key = new.key AND coalesce(old.tenant_id, '') = ''
           ), 0)
    FROM UNNEST($7::uuid[], $8::uuid[], $9::text[], $10::text[], $11::text[], $12::int4[],
                $13::bytea[], $14::int2[])
        AS new (id, resource_id, key, name, version_tag, ttl, compiled, format)
    RETURNING id, version";

/// Stores a deployment and gives each definition the next version of its key. The
/// result has the ID and version of each definition, in any order.
///
/// The caller holds the lock of [`lock_deployments`], so that a new statement
/// sees all versions that were given out before.
pub async fn insert(
    connection: &mut PgConnection,
    deployment: &Deployment<'_>,
) -> Result<Vec<(Uuid, i32)>, sqlx::Error> {
    let files = &deployment.files;
    let new = &deployment.definitions;
    sqlx::query_as(INSERT)
        .bind(deployment.id)
        .bind(deployment.name)
        .bind(timestamptz(deployment.at))
        .bind(files.iter().map(|f| f.id).collect::<Vec<_>>())
        .bind(files.iter().map(|f| f.name).collect::<Vec<_>>())
        .bind(files.iter().map(|f| f.content).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.id).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.file).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.key).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.name).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.version_tag).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.history_ttl_days).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.compiled).collect::<Vec<_>>())
        .bind(new.iter().map(|d| d.format).collect::<Vec<_>>())
        .fetch_all(connection)
        .await
}

/// The ID and number of the latest version of a key, without tenants.
pub async fn latest(
    connection: &mut PgConnection,
    key: &str,
) -> Result<Option<(Uuid, i32)>, sqlx::Error> {
    // No key has this character, and PostgreSQL refuses it in every text.
    if key.contains('\0') {
        return Ok(None);
    }
    sqlx::query_as(
        "SELECT id, version FROM process_definition
         WHERE key = $1 AND coalesce(tenant_id, '') = ''
         ORDER BY version DESC LIMIT 1",
    )
    .bind(key)
    .fetch_optional(connection)
    .await
}

/// The ID of one version of a key, without tenants.
pub async fn version(
    connection: &mut PgConnection,
    key: &str,
    version: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    if key.contains('\0') {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT id FROM process_definition
         WHERE key = $1 AND version = $2 AND coalesce(tenant_id, '') = ''",
    )
    .bind(key)
    .bind(version)
    .fetch_optional(connection)
    .await
}

/// A stored definition.
#[derive(FromRow)]
pub struct Stored {
    pub key: String,
    pub version: i32,
    pub has_tenant: bool,
    pub format: i16,
    /// The size of `compiled` in bytes.
    pub len: i32,
    /// `None` if it is larger than the caller wants.
    pub compiled: Option<Vec<u8>>,
}

/// Loads a definition, but not its compiled form if that is longer than `max_len`
/// bytes.
pub async fn load(
    connection: &mut PgConnection,
    id: Uuid,
    max_len: i32,
) -> Result<Option<Stored>, sqlx::Error> {
    sqlx::query_as(
        "SELECT key, version, tenant_id IS NOT NULL AS has_tenant, compiled_format AS format,
                octet_length(compiled) AS len,
                CASE WHEN octet_length(compiled) <= $2 THEN compiled END AS compiled
         FROM process_definition WHERE id = $1",
    )
    .bind(id)
    .bind(max_len)
    .fetch_optional(connection)
    .await
}

/// The file of a definition, without its content.
#[derive(FromRow)]
pub struct FileInfo {
    pub name: String,
    /// The size of the content in bytes.
    pub len: i32,
    /// Whether the definition belongs to a tenant.
    pub has_tenant: bool,
}

/// A column of the file `r` of the definition `$1`.
macro_rules! file {
    ($columns:literal, $condition:literal) => {
        concat!(
            "SELECT ",
            $columns,
            " FROM process_definition d CROSS JOIN LATERAL (
                 SELECT * FROM resource r WHERE r.id = d.resource_id LIMIT 1) r
             WHERE d.id = $1",
            $condition
        )
    };
}

/// The statements of [`file`] and [`content`]; public only for tests of their plans.
#[doc(hidden)]
pub const FILE: &str = file!(
    "r.name, octet_length(r.content) AS len, d.tenant_id IS NOT NULL AS has_tenant",
    ""
);
#[doc(hidden)]
pub const CONTENT: &str = file!("r.content", " AND octet_length(r.content) <= $2");

/// The file from which a definition was deployed.
pub async fn file(
    connection: &mut PgConnection,
    definition: Uuid,
) -> Result<Option<FileInfo>, sqlx::Error> {
    sqlx::query_as(FILE)
        .bind(definition)
        .fetch_optional(connection)
        .await
}

/// The content of the file, byte for byte. `None` also if it is longer than `max_len`
/// bytes.
pub async fn content(
    connection: &mut PgConnection,
    definition: Uuid,
    max_len: i32,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar(CONTENT)
        .bind(definition)
        .bind(max_len)
        .fetch_optional(connection)
        .await
}
