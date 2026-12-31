//! Looking for whatever waits for a message (ADR-0078).
//!
//! These reads lock nothing. A search begins with whatever has the fewest rows: the
//! instance, the name, the business key or one of the variables of the process instance.
//! [`counts`] says how many each of them has, up to a limit, and [`receivers`] reads those
//! of one of them and checks the rest. A command then locks the instance and asks
//! [`still_fits`], which has the same condition, so the two never disagree.
//!
//! Every statement leads PostgreSQL by the index of its beginning: whoever looks for a
//! rare key must not pay for the 100,000 others that wait for the same name.

use sqlx::postgres::{PgArguments, PgConnection};
use sqlx::query::{QueryAs, QueryScalar};
use sqlx::types::Uuid;
use sqlx::{FromRow, Postgres};

/// The longest JSON of a variable that the index `variable_value` has.
pub const MAX_INDEXED: usize = 256;

/// What a receiver has to fit.
///
/// No `Debug`: the texts can be personal data.
pub struct Wanted<'a> {
    pub name: &'a str,
    pub business_key: Option<&'a str>,
    pub instance: Option<Uuid>,
    /// Of the process instance.
    pub variables: Vec<Value<'a>>,
    /// What the element sees in its own scope and in those around it, without the process
    /// instance.
    pub local_variables: Vec<Value<'a>>,
}

/// The value that a variable has to have. Two values are equal if their types and their
/// `jsonb` are: so `1` is `1.0`, but not `"1"`.
pub struct Value<'a> {
    pub name: &'a str,
    pub kind: &'static str,
    /// The text of the `jsonb`.
    pub value: String,
    /// Whether the index has every variable with this value. Only those of the process
    /// instance can be the beginning of a search.
    pub is_indexed: bool,
}

/// With what a search begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beginning {
    Instance,
    Name,
    BusinessKey,
    /// The place in [`Wanted::variables`].
    Variable(usize),
}

/// Something that waits for the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct Receiver {
    /// Of the subscription and the element instance.
    pub id: Uuid,
    pub instance: Uuid,
}

/// The parameters `$1` to `$9` of every statement here:
/// name, business key, instance, and the names, types and values of both lists.
///
/// Every table is read by a key, once for each candidate and value. `OFFSET 0` and the
/// scalar subqueries keep PostgreSQL from joining the tables in another order, which it does
/// if it makes the plan while they are small.
macro_rules! fits {
    () => {
        "s.kind = 'message' AND s.name = $1 AND s.process_instance_id IS NOT NULL
         AND ($3::uuid IS NULL OR s.process_instance_id = $3)
         AND ($2::text IS NULL OR coalesce((
             SELECT p.business_key = $2 FROM process_instance p
             WHERE p.id = s.process_instance_id), false))
         AND NOT EXISTS (
             SELECT FROM UNNEST($4::text[], $5::text[], $6::text[]) AS n (name, type, value)
             WHERE NOT coalesce((
                 SELECT v.type = n.type AND v.value = n.value::jsonb FROM variable v
                 WHERE v.scope_id = s.process_instance_id AND v.name = n.name), false)
             OFFSET 0)
         AND NOT EXISTS (
             SELECT FROM UNNEST($7::text[], $8::text[], $9::text[]) AS n (name, type, value)
             WHERE NOT coalesce((
                 WITH RECURSIVE around (id, parent_id, depth) AS (
                     SELECT coalesce(e.attached_to, e.id), e.parent_id, 0
                     FROM element_instance e WHERE e.id = s.element_instance_id
                     UNION ALL
                     SELECT e.id, e.parent_id, a.depth + 1
                     FROM around a CROSS JOIN LATERAL (
                         SELECT * FROM element_instance e WHERE e.id = a.parent_id OFFSET 0) AS e
                     WHERE a.depth < 1000
                 )
                 SELECT v.type = n.type AND v.value = n.value::jsonb
                 FROM around a CROSS JOIN LATERAL (
                     SELECT * FROM variable v WHERE v.scope_id = a.id AND v.name = n.name
                     OFFSET 0) AS v
                 ORDER BY a.depth LIMIT 1), false)
             OFFSET 0)"
    };
}

/// The rows of the index `variable_value` with the name and the value of `n`. Others with the
/// same hash are possible, so this is only where a search begins.
macro_rules! indexed_variable {
    () => {
        "jsonb_hash_extended(v.value, hashtextextended(v.name, 0))
                 = jsonb_hash_extended(n.value::jsonb, hashtextextended(n.name, 0))
             AND v.scope_id = v.process_instance_id AND v.json_size <= 256"
    };
}

/// Up to `$5` rows for the name, the business key and each variable.
#[doc(hidden)]
pub const COUNTS: &str = concat!(
    "SELECT (SELECT count(*) FROM (SELECT FROM event_subscription
                WHERE kind = 'message' AND name = $1
                    AND coalesce(process_instance_id IS NOT NULL, false)
                LIMIT $5) AS found),
            CASE WHEN $2::text IS NOT NULL THEN
                (SELECT count(*) FROM (SELECT FROM process_instance WHERE business_key = $2
                    LIMIT $5) AS found) END,
            ARRAY(SELECT (SELECT count(*) FROM (SELECT FROM variable v WHERE ",
    indexed_variable!(),
    " LIMIT $5) AS found)
                FROM UNNEST($3::text[], $4::text[]) WITH ORDINALITY AS n (name, value, place)
                ORDER BY n.place)"
);

/// `$sql` finds the instances to begin with. `OFFSET 0` keeps PostgreSQL from beginning
/// with the name instead.
macro_rules! from_instances {
    ($($sql:expr),+) => {
        concat!(
            "SELECT s.id, s.process_instance_id AS instance
             FROM (", $($sql),+, " OFFSET 0) AS b
             CROSS JOIN LATERAL (SELECT * FROM event_subscription s
                 WHERE s.kind = 'message' AND s.name = $1 AND s.process_instance_id = b.id
                     AND coalesce(s.process_instance_id IS NOT NULL, false)
                 OFFSET 0) AS s
             WHERE ",
            fits!(),
            " LIMIT 2"
        )
    };
}

/// The statement of [`receivers`]; public only for tests of its plans. Two receivers are
/// enough to know that there are several.
#[doc(hidden)]
#[must_use]
pub fn receivers_statement(beginning: Beginning) -> &'static str {
    match beginning {
        Beginning::Name => concat!(
            "SELECT s.id, s.process_instance_id AS instance FROM (
                 SELECT * FROM event_subscription
                 WHERE kind = 'message' AND name = $1
                     AND coalesce(process_instance_id IS NOT NULL, false)
                 OFFSET 0) AS s
             WHERE ",
            fits!(),
            " LIMIT 2"
        ),
        Beginning::Instance => from_instances!("SELECT $3::uuid AS id"),
        Beginning::BusinessKey => {
            from_instances!("SELECT id FROM process_instance WHERE business_key = $2")
        }
        // A process instance has a name only once.
        Beginning::Variable(_) => from_instances!(
            "SELECT v.process_instance_id AS id
             FROM (SELECT $10::text AS name, $11::text AS value) AS n
             JOIN variable v ON ",
            indexed_variable!()
        ),
    }
}

/// The statement of [`still_fits`], with the receiver as `$10`.
#[doc(hidden)]
pub const STILL_FITS: &str = concat!(
    "SELECT EXISTS (SELECT FROM event_subscription s WHERE s.id = $10 AND ",
    fits!(),
    ")"
);

/// The statement of [`waiting`].
#[doc(hidden)]
pub const WAITING: &str = "SELECT (SELECT count(*) FROM (SELECT FROM event_subscription s
         WHERE s.kind = 'message' AND s.name = n.name
             AND coalesce(s.process_instance_id IS NOT NULL, false)
         LIMIT $2) AS found)
     FROM UNNEST($1::text[]) WITH ORDINALITY AS n (name, place) ORDER BY n.place";

/// How many rows a search would have to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counted {
    pub beginning: Beginning,
    pub rows: i64,
}

/// How many rows each possible beginning has, counted up to `limit`.
///
/// # Errors
///
/// Only those of the database.
pub async fn counts(
    connection: &mut PgConnection,
    wanted: &Wanted<'_>,
    limit: i64,
) -> Result<Vec<Counted>, sqlx::Error> {
    let indexed: Vec<_> = wanted
        .variables
        .iter()
        .enumerate()
        .filter(|(_, variable)| variable.is_indexed)
        .collect();
    let names: Vec<_> = indexed.iter().map(|(_, variable)| variable.name).collect();
    let values: Vec<_> = indexed.iter().map(|(_, v)| v.value.as_str()).collect();
    let (name, business_key, variables): (i64, Option<i64>, Vec<i64>) = sqlx::query_as(COUNTS)
        .bind(wanted.name)
        .bind(wanted.business_key)
        .bind(names)
        .bind(values)
        .bind(limit)
        .fetch_one(connection)
        .await?;
    let name = Some((Beginning::Name, name));
    let business_key = business_key.map(|rows| (Beginning::BusinessKey, rows));
    let places = indexed.iter().map(|(place, _)| Beginning::Variable(*place));
    let all = name.into_iter().chain(business_key);
    let all = all.chain(places.zip(variables));
    Ok(all
        .map(|(beginning, rows)| Counted { beginning, rows })
        .collect())
}

/// Binds `$1` to `$9`.
macro_rules! bind_wanted {
    ($query:expr, $wanted:expr) => {{
        let wanted: &Wanted<'_> = $wanted;
        let column = |values: &[Value<'_>], text: fn(&Value<'_>) -> String| {
            values.iter().map(text).collect::<Vec<String>>()
        };
        let mut query = $query
            .bind(wanted.name.to_owned())
            .bind(wanted.business_key.map(str::to_owned))
            .bind(wanted.instance);
        for values in [&wanted.variables, &wanted.local_variables] {
            query = query
                .bind(column(values, |v| v.name.to_owned()))
                .bind(column(values, |v| v.kind.to_owned()))
                .bind(column(values, |v| v.value.clone()));
        }
        query
    }};
}

/// Whatever fits, but at most two.
///
/// # Errors
///
/// Only those of the database.
pub async fn receivers(
    connection: &mut PgConnection,
    wanted: &Wanted<'_>,
    beginning: Beginning,
) -> Result<Vec<Receiver>, sqlx::Error> {
    let query: QueryAs<'_, Postgres, Receiver, PgArguments> =
        sqlx::query_as(receivers_statement(beginning));
    let mut query = bind_wanted!(query, wanted);
    if let Beginning::Variable(place) = beginning {
        let variable = wanted.variables.get(place);
        query = query
            .bind(variable.map(|variable| variable.name.to_owned()))
            .bind(variable.map(|variable| variable.value.clone()));
    }
    query.fetch_all(connection).await
}

/// Whether the receiver still waits and fits. This has to be a new statement after the lock
/// on its instance: one that waits for the lock could see old variables.
///
/// # Errors
///
/// Only those of the database.
pub async fn still_fits(
    connection: &mut PgConnection,
    wanted: &Wanted<'_>,
    receiver: Uuid,
) -> Result<bool, sqlx::Error> {
    let query: QueryScalar<'_, Postgres, bool, PgArguments> = sqlx::query_scalar(STILL_FITS);
    let query = bind_wanted!(query, wanted);
    query.bind(receiver).fetch_one(connection).await
}

/// How many wait for each of the names, counted up to `limit`, in the order of the names.
///
/// # Errors
///
/// Only those of the database.
pub async fn waiting(
    connection: &mut PgConnection,
    names: &[String],
    limit: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(WAITING)
        .bind(names)
        .bind(limit)
        .fetch_all(connection)
        .await
}
