//! External tasks: finding and locking them for workers, and changing their locks
//! (ADR-0067).
//!
//! **Nothing here waits for a lock**, so no order of locks can end in a deadlock.
//! Fetching locks only tasks, with `SKIP LOCKED`. Every change of a lock is one
//! statement of its own that locks one row and nothing else. Only a command locks more:
//! its instance, and then its task ([`hold`]).

use sqlx::postgres::PgConnection;
use sqlx::types::Uuid;

/// Locks the row of a task until the end of the transaction, after its instance.
/// Returns whether `worker` has locked the task, also if that has expired. `None` if
/// there is no such task, or if another transaction has locked the row.
pub async fn hold(
    connection: &mut PgConnection,
    task: Uuid,
    worker: &str,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(worker_id = $2, false) FROM external_task WHERE id = $1
         FOR UPDATE SKIP LOCKED",
    )
    .bind(task)
    .bind(worker)
    .fetch_optional(connection)
    .await
}
