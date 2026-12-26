//! Lists of process definitions.
//!
//! Versions of one process are in the order of their numbers, and the latest versions of all
//! processes in the order of the keys. The unique index on key and version has both orders.
//! A key never changes. The ID of the latest version does: in the order of the IDs, a process
//! that gets a new version between two pages would move behind the reader, and be missing.

use jiff::Timestamp;
use sqlx::Row;
use sqlx::postgres::{PgConnection, PgRow};
use sqlx::types::Uuid;

use super::{BothOrders, Order, Page, Range, in_order, query};
use crate::read::time;

/// Which definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefinitionFilter {
    All,
    /// All versions of a process.
    Key(String),
    /// The latest version of each process: the one that a start by key takes. A process that
    /// only tenants have is there with a version of one of them.
    Latest,
}

/// A version of a process, without its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub id: Uuid,
    pub key: String,
    pub version: i32,
    /// The beginning of the name, and `None` for one of a tenant. So is the version tag.
    pub name: Option<String>,
    pub version_tag: Option<String>,
    pub deployment: Uuid,
    pub format: i16,
    pub has_tenant: bool,
    pub created_at: Timestamp,
}

impl Definition {
    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            key: row.try_get("key")?,
            version: row.try_get("version")?,
            name: row.try_get("name")?,
            version_tag: row.try_get("version_tag")?,
            deployment: row.try_get("deployment_id")?,
            format: row.try_get("compiled_format")?,
            has_tenant: row.try_get("has_tenant")?,
            created_at: time(row.try_get("created_at")?),
        })
    }
}

/// The columns of the row `t`, with at most `$max` characters of a name.
macro_rules! definition_columns {
    ($max:literal) => {
        concat!(
            "SELECT t.id, t.key, t.version, t.deployment_id, t.compiled_format, t.created_at,
                    t.tenant_id IS NOT NULL AS has_tenant,
                    CASE WHEN t.tenant_id IS NULL THEN left(t.name, ",
            $max,
            ") END AS name,
                    CASE WHEN t.tenant_id IS NULL THEN left(t.version_tag, ",
            $max,
            ") END AS version_tag "
        )
    };
}

macro_rules! all {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            definition_columns!("$3"),
            "FROM ",
            rows!($next, $dir, "process_definition", "true"),
            " ORDER BY t.id ",
            $dir
        )
    };
}

/// `$1` is the key; `$4` and `$5` are the version and the tenant of the last entry.
macro_rules! versions {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            definition_columns!("$3"),
            "FROM (SELECT * FROM process_definition
                   WHERE (key, version, coalesce(tenant_id, '')) ",
            $next,
            " ($1, $4, $5) AND key ",
            $bound,
            " $1
                   ORDER BY key ",
            $dir,
            ", version ",
            $dir,
            ", coalesce(tenant_id, '') ",
            $dir,
            " LIMIT $2) t
             ORDER BY t.version ",
            $dir,
            ", coalesce(t.tenant_id, '') ",
            $dir
        )
    };
}

/// `$1` is the last key, or `NULL` for the first page. Each step looks up only the next key,
/// so it does not matter how many versions there are, except for those of tenants, which it
/// skips one by one.
macro_rules! latest {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            "WITH RECURSIVE keys (key, n) AS (
                 SELECT CASE WHEN $1::text IS NULL
                     THEN (SELECT d.key FROM process_definition d ORDER BY d.key ",
            $dir,
            " LIMIT 1)
                     ELSE (SELECT d.key FROM process_definition d WHERE d.key ",
            $next,
            " $1 ORDER BY d.key ",
            $dir,
            " LIMIT 1) END, 1::bigint
                 UNION ALL
                 SELECT (SELECT d.key FROM process_definition d WHERE d.key ",
            $next,
            " k.key ORDER BY d.key ",
            $dir,
            " LIMIT 1), k.n + 1
                 FROM keys k WHERE k.key IS NOT NULL AND k.n < $2) ",
            definition_columns!("$3"),
            "FROM keys k CROSS JOIN LATERAL (
                 (SELECT * FROM process_definition d
                  WHERE d.key = k.key AND coalesce(d.tenant_id, '') = ''
                  ORDER BY d.key DESC, d.version DESC LIMIT 1)
                 UNION ALL
                 (SELECT * FROM process_definition d WHERE d.key = k.key
                  ORDER BY d.key DESC, d.version DESC, coalesce(d.tenant_id, '') DESC LIMIT 1)
                 LIMIT 1) t
             WHERE k.key IS NOT NULL ORDER BY k.n"
        )
    };
}

#[doc(hidden)]
pub const DEFINITIONS: BothOrders = both_orders!(all);
#[doc(hidden)]
pub const VERSIONS: BothOrders = both_orders!(versions);
#[doc(hidden)]
pub const LATEST: BothOrders = both_orders!(latest);

/// A definition by its ID; public only for tests of its plan.
#[doc(hidden)]
pub const DEFINITION: &str = concat!(
    definition_columns!("$2"),
    "FROM process_definition t WHERE t.id = $1"
);

/// Where a page of [`VERSIONS`] or [`LATEST`] begins; public only for tests of its plan.
#[doc(hidden)]
pub const PLACE: &str = "SELECT key, version, coalesce(tenant_id, '') FROM process_definition
    WHERE id = $1";

/// A page of definitions, with at most `max_name` characters of a name. `None` if the page
/// has to begin after a definition that is not there, or that does not fit the filter.
pub async fn definitions(
    connection: &mut PgConnection,
    filter: &DefinitionFilter,
    range: Range,
    max_name: i32,
) -> Result<Option<Page<Definition>>, sqlx::Error> {
    if *filter == DefinitionFilter::All {
        let rows = query(&DEFINITIONS, range).bind(max_name);
        return page(&rows.fetch_all(connection).await?, range).map(Some);
    }
    let last: Option<(String, i32, String)> = match range.after {
        Some(id) => {
            match sqlx::query_as(PLACE)
                .bind(id)
                .fetch_optional(&mut *connection)
                .await?
            {
                Some(last) => Some(last),
                None => return Ok(None),
            }
        }
        None => None,
    };
    let rows = match filter {
        DefinitionFilter::Key(key) => {
            if last.as_ref().is_some_and(|(last, ..)| last != key) {
                return Ok(None);
            }
            // In front of the first page. No version has these numbers.
            let version = match range.order {
                Order::NewestFirst => i32::MAX,
                Order::OldestFirst => i32::MIN,
            };
            let (version, tenant) = last
                .map_or((version, String::new()), |(_, version, tenant)| {
                    (version, tenant)
                });
            sqlx::query(in_order(&VERSIONS, range.order))
                .bind(key)
                .bind(range.rows())
                .bind(max_name)
                .bind(version)
                .bind(tenant)
        }
        _ => sqlx::query(in_order(&LATEST, range.order))
            .bind(last.map(|(key, ..)| key))
            .bind(range.rows())
            .bind(max_name),
    };
    page(&rows.fetch_all(connection).await?, range).map(Some)
}

fn page(rows: &[PgRow], range: Range) -> Result<Page<Definition>, sqlx::Error> {
    Page::read(rows, range.limit, |_| Ok(true), Definition::read)
}

/// One definition, with at most `max_name` characters of a name.
pub async fn definition(
    connection: &mut PgConnection,
    id: Uuid,
    max_name: i32,
) -> Result<Option<Definition>, sqlx::Error> {
    let row = sqlx::query(DEFINITION).bind(id).bind(max_name);
    let row = row.fetch_optional(connection).await?;
    row.as_ref().map(Definition::read).transpose()
}
