//! Idempotency keys (ADR-0068 point 5).
//!
//! A command writes its key as the last statement of its transaction ([`keep`]), so the
//! key and its effect exist together or not at all. If another transaction is writing the
//! same key, the statement waits for its end. Whoever has written a key waits for nothing
//! any more, so this adds no circle to the lock order.
//!
//! Keys expire by the clock of the database, as leases do.

use std::time::Duration;

use sqlx::Row;
use sqlx::postgres::PgConnection;

use crate::job::limit_locks;
use crate::{StoreError, begin};

/// How long a key is valid, in hours.
const VALID: i32 = 24;

/// How long [`keep`] waits for another transaction with the same key. That one has only its
/// commit left, so a longer wait means that something is wrong with it.
const WAIT: Duration = Duration::from_secs(5);

/// How many keys [`delete_expired`] should delete at once, if that is fast enough.
pub const BATCH: i64 = 1_000;

/// A key of somebody, with the SHA-256 of the request that it is for.
#[derive(Clone, Copy)]
pub struct Key<'a> {
    pub principal: &'a str,
    pub key: &'a str,
    pub hash: &'a [u8; 32],
}

/// What is stored for a key that is valid.
///
/// No `Debug`: the answer belongs to the client alone.
pub struct Kept {
    pub hash: Vec<u8>,
    pub status: i16,
    /// The length of the answer in bytes.
    pub len: i32,
    /// `None` if it is longer than was asked for.
    pub answer: Option<String>,
}

/// The statement of [`find`]; public only for tests of its plan. The `coalesce` keeps out
/// the index for the expiry: with a plan from when the table was small, it would read all
/// valid keys.
#[doc(hidden)]
pub const FIND: &str = "SELECT request_hash, status, octet_length(answer) AS len,
        CASE WHEN octet_length(answer) <= $3 THEN answer END AS answer
    FROM idempotency_key
    WHERE principal = $1 AND key = $2 AND coalesce(expires_at >= now(), false)";

/// The statement of [`keep`]; public only for tests of its plan.
#[doc(hidden)]
pub const KEEP: &str = "INSERT INTO idempotency_key AS k
        (principal, key, request_hash, status, answer, expires_at)
    VALUES ($1, $2, $3, $4, $5, now() + make_interval(hours => $6))
    ON CONFLICT (principal, key) DO UPDATE SET request_hash = EXCLUDED.request_hash,
        status = EXCLUDED.status, answer = EXCLUDED.answer, expires_at = EXCLUDED.expires_at
    WHERE k.expires_at < now()";

/// The statement of [`delete_expired`]; public only for tests of its plan.
///
/// It finds the rows by their place, which leaves only one way to read them, also for a
/// plan from when the table was small. A row that gets a new request meanwhile has
/// another place.
#[doc(hidden)]
pub const DELETE: &str = "DELETE FROM idempotency_key WHERE ctid = ANY(ARRAY(
        SELECT ctid FROM idempotency_key WHERE expires_at < now()
        ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED))";

/// Finds a key that has not expired. An answer of more than `max_len` bytes is not read.
///
/// # Errors
///
/// Those of the database.
pub async fn find(
    connection: &mut PgConnection,
    principal: &str,
    key: &str,
    max_len: i32,
) -> Result<Option<Kept>, sqlx::Error> {
    let mut transaction = begin(connection).await.map_err(|error| match error {
        StoreError::Begin(error) | StoreError::Db(error) => error,
        // `begin` has no others.
        error => sqlx::Error::Protocol(error.to_string()),
    })?;
    let row = sqlx::query(FIND)
        .bind(principal)
        .bind(key)
        .bind(max_len)
        .fetch_optional(&mut *transaction)
        .await?;
    transaction.rollback().await?;
    let kept = row.map(|row| {
        Ok(Kept {
            hash: row.try_get("request_hash")?,
            status: row.try_get("status")?,
            len: row.try_get("len")?,
            answer: row.try_get("answer")?,
        })
    });
    kept.transpose()
}

/// Stores the answer of a request with a key. `false` means that a valid key is there, so
/// another request was faster and this one has to roll back.
///
/// Limits all waiting for locks in this transaction from now on, so it has to be the last
/// statement.
///
/// # Errors
///
/// Those of the database. The SQLSTATE is `55P03` if another transaction holds the key for
/// too long.
pub async fn keep(
    connection: &mut PgConnection,
    key: Key<'_>,
    status: i16,
    answer: &str,
) -> Result<bool, sqlx::Error> {
    limit_locks(connection, WAIT).await?;
    let done = sqlx::query(KEEP)
        .bind(key.principal)
        .bind(key.key)
        .bind(&key.hash[..])
        .bind(status)
        .bind(answer)
        .bind(VALID)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Deletes up to `most` expired keys, the oldest ones first, and says how many. It
/// leaves out those that somebody else is deleting or using again.
///
/// # Errors
///
/// Those of the database.
pub async fn delete_expired(connection: &mut PgConnection, most: i64) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(DELETE).bind(most).execute(connection).await?;
    Ok(done.rows_affected())
}
