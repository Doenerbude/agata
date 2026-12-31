//! The jobs that start processes at a time (ADR-0077 points 8, 9 and 12).
//!
//! A definition has a schedule as long as one of its jobs carries the cycle in `repeat`.
//! Only the latest version of a process has one. A deployment replaces it, and the job that
//! is due hands it on to the next one ([`go_on`]). The two exclude each other with a lock on
//! the row of the definition, which comes before those of the jobs. Who starts an instance
//! locks its job and does not wait for another one.
//!
//! Such a job has no instance yet. For acquiring, which takes one job of each instance, its
//! column `process_instance_id` has a random key that no instance ever gets. Nobody may show
//! it. The instance gets its ID when it starts, because lists are in the order of the IDs.

use jiff::Timestamp;
use sqlx::Row;
use sqlx::postgres::PgConnection;
use sqlx::types::Uuid;

use crate::read::{optional_time, time};
use crate::timestamptz;

/// How many starts without attempts a schedule keeps.
pub const MAX_FAILED: i32 = 10;

/// How many of its starts can wait at once, because they fail or no node can run them. The
/// oldest ones above that are removed like failed ones.
pub const MAX_WAITING: i32 = 1_000;

/// The first job of a schedule.
///
/// No `Debug`: a retry cycle can come from an expression.
pub struct NewStart<'a> {
    pub id: Uuid,
    pub definition: Uuid,
    /// The format of the definition.
    pub format: i16,
    pub planned_at: Timestamp,
    /// The text of the cycle and the time from which it counts.
    pub cycle: Option<(&'a str, Timestamp)>,
    /// The time zone of the cycle.
    pub zone: &'a str,
    /// The ID of the start event.
    pub element: &'a str,
    pub retries: i32,
    pub retry_policy: &'a str,
    pub priority: i32,
}

/// What a deployment has removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Removed {
    pub schedules: usize,
    /// Starts that had no attempts left.
    pub failed: i64,
    /// Starts whose time had come, but that had not started an instance yet.
    pub waiting: i64,
}

/// The statement that locks the definitions with jobs of [`lock_old`]; public only for
/// tests of its plan. It looks up the jobs of each version of the keys.
#[doc(hidden)]
pub const LOCK_OLD: &str = "WITH old AS MATERIALIZED (
         SELECT d.id FROM process_definition d
         WHERE d.key = ANY($1) AND coalesce(d.tenant_id, '') = ''
     ), scheduled AS MATERIALIZED (
         SELECT o.id FROM old o CROSS JOIN LATERAL (
             SELECT FROM job j WHERE j.definition_id = o.id AND j.kind = 'timer_start' LIMIT 1) j
     )
     SELECT id FROM process_definition WHERE id = ANY(ARRAY(SELECT id FROM scheduled))
     ORDER BY id FOR NO KEY UPDATE";

/// Locks the definitions of these keys that have jobs of a schedule, in the transaction of a
/// deployment, which has the lock of [`lock_deployments`](crate::definition::lock_deployments).
/// From then on, no schedule of them goes on.
pub async fn lock_old(
    connection: &mut PgConnection,
    keys: &[&str],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(LOCK_OLD)
        .bind(keys)
        .fetch_all(connection)
        .await
}

/// The statement of [`remove`]; public only for tests of its plan.
#[doc(hidden)]
pub const REMOVE: &str = "WITH removed AS (
         DELETE FROM job WHERE kind = 'timer_start' AND definition_id = ANY($1)
         RETURNING retries, planned_at
     )
     SELECT count(*) FILTER (WHERE retries <= 0),
         count(*) FILTER (WHERE retries > 0 AND planned_at <= clock_timestamp()) FROM removed";

/// Removes all jobs of these schedules, in a new statement after [`lock_old`]. It waits for
/// a start that is being stored right now.
pub async fn remove(
    connection: &mut PgConnection,
    definitions: &[Uuid],
) -> Result<Removed, sqlx::Error> {
    if definitions.is_empty() {
        return Ok(Removed::default());
    }
    let (failed, waiting) = sqlx::query_as(REMOVE)
        .bind(definitions)
        .fetch_one(connection)
        .await?;
    Ok(Removed {
        schedules: definitions.len(),
        failed,
        waiting,
    })
}

/// Writes the first jobs of new schedules. A time in the past is due now.
pub async fn insert(
    connection: &mut PgConnection,
    starts: &[NewStart<'_>],
) -> Result<(), sqlx::Error> {
    fn column<'s, T>(starts: &'s [NewStart<'_>], of: impl Fn(&'s NewStart<'_>) -> T) -> Vec<T> {
        starts.iter().map(of).collect()
    }
    if starts.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO job (id, kind, process_instance_id, definition_id, compiled_format,
             planned_at, due_at, repeat, repeat_from, payload, retries, retry_policy, priority)
         SELECT id, 'timer_start', gen_random_uuid(), definition, format,
             planned_at, greatest(planned_at, now()), cycle, cycle_from,
             jsonb_build_object('zone', zone, 'element', element), retries, policy, priority
         FROM unnest($1::uuid[], $2::uuid[], $3::int2[], $4::timestamptz[], $5::text[],
                 $6::timestamptz[], $7::text[], $8::text[], $9::int4[], $10::text[],
                 $11::int4[])
             AS n (id, definition, format, planned_at, cycle, cycle_from, zone,
                 element, retries, policy, priority)",
    )
    .bind(column(starts, |s| s.id))
    .bind(column(starts, |s| s.definition))
    .bind(column(starts, |s| s.format))
    .bind(column(starts, |s| timestamptz(s.planned_at)))
    .bind(column(starts, |s| s.cycle.map(|(text, _)| text)))
    .bind(column(starts, |s| {
        s.cycle.map(|(_, from)| timestamptz(from))
    }))
    .bind(column(starts, |s| s.zone))
    .bind(column(starts, |s| s.element))
    .bind(column(starts, |s| s.retries))
    .bind(column(starts, |s| s.retry_policy))
    .bind(column(starts, |s| s.priority))
    .execute(connection)
    .await?;
    Ok(())
}

/// A job that has to hand on the cycle, and what the next time depends on.
///
/// No `Debug`: the cycle can come from an expression.
pub struct Due {
    /// `None` if another attempt has handed it on already.
    pub cycle: Option<String>,
    pub cycle_from: Option<Timestamp>,
    pub planned_at: Option<Timestamp>,
    pub zone: Option<String>,
    pub retry_policy: Option<String>,
    /// By the clock of the database.
    pub now: Timestamp,
    /// No later version of the process is there.
    pub is_latest: bool,
}

/// Whether there is no later version than `$definition`, in a new statement after a lock.
/// Without the definition, it is not the latest one either.
macro_rules! is_latest {
    ($definition:literal) => {
        concat!(
            "coalesce((SELECT d.id = (
                 SELECT l.id FROM process_definition l
                 WHERE l.key = d.key AND coalesce(l.tenant_id, '') = coalesce(d.tenant_id, '')
                 ORDER BY l.version DESC LIMIT 1)
             FROM process_definition d WHERE d.id = ",
            $definition,
            "), false)"
        )
    };
}

/// The statement of [`due`] after its lock; public only for tests of its plan.
#[doc(hidden)]
pub const DUE: &str = concat!(
    "SELECT repeat, repeat_from, planned_at, payload ->> 'zone' AS zone, retry_policy,
            clock_timestamp() AS now, ",
    is_latest!("$3"),
    " AS is_latest
     FROM job WHERE id = $1 AND lock_owner = $2 FOR UPDATE"
);

/// Locks a definition against a deployment, a schedule that goes on, and [`trim`].
async fn lock(connection: &mut PgConnection, definition: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT FROM process_definition WHERE id = $1 FOR NO KEY UPDATE")
        .bind(definition)
        .execute(connection)
        .await?;
    Ok(())
}

/// Locks the definition and its job, on which this node has the lease `token`. `None` if the
/// lease is lost or the job is gone. It waits for a deployment that replaces the schedule.
pub async fn due(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
    definition: Uuid,
) -> Result<Option<Due>, sqlx::Error> {
    lock(connection, definition).await?;
    // A new statement sees what was stored before the lock.
    let row = sqlx::query(DUE)
        .bind(job)
        .bind(token)
        .bind(definition)
        .fetch_optional(connection)
        .await?;
    row.map(|row| {
        Ok(Due {
            cycle: row.try_get("repeat")?,
            cycle_from: optional_time(&row, "repeat_from")?,
            planned_at: optional_time(&row, "planned_at")?,
            zone: row.try_get("zone")?,
            retry_policy: row.try_get("retry_policy")?,
            now: time(row.try_get("now")?),
            is_latest: row.try_get("is_latest")?,
        })
    })
    .transpose()
}

/// The job of the next repetition.
#[derive(Debug, Clone, Copy)]
pub struct Next {
    pub id: Uuid,
    pub planned_at: Timestamp,
    pub retries: i32,
}

/// The statement of [`go_on`] that writes the next job; public only for tests of its plan.
#[doc(hidden)]
pub const NEXT: &str = "INSERT INTO job (id, kind, process_instance_id, definition_id, tenant_id,
         compiled_format, planned_at, due_at, repeat, repeat_from, payload, retries,
         retry_policy, priority, lost_leases)
     SELECT $2, j.kind, gen_random_uuid(), j.definition_id, j.tenant_id, j.compiled_format, $3,
         greatest($3, now()), j.repeat, j.repeat_from, j.payload, $4, j.retry_policy, j.priority,
         CASE WHEN EXISTS (
             SELECT FROM job s WHERE s.definition_id = j.definition_id
                 AND s.kind = 'timer_start' AND s.lost_leases > 0) THEN 1 ELSE 0 END
     FROM job j WHERE j.id = $1
     ON CONFLICT (definition_id, planned_at) WHERE kind = 'timer_start' DO NOTHING";

/// Hands the cycle of a job on to `next`, or ends it. A suspect stays one, but its lost
/// leases count from now on. As long as a start of the schedule is a suspect, `next` is one,
/// too, and runs alone, until [`works`]. The caller has called [`due`].
///
/// Returns whether `next` is written: not if the same time was planned before.
pub async fn go_on(
    connection: &mut PgConnection,
    job: Uuid,
    next: Option<Next>,
) -> Result<bool, sqlx::Error> {
    let mut is_written = false;
    if let Some(next) = next {
        let done = sqlx::query(NEXT)
            .bind(job)
            .bind(next.id)
            .bind(timestamptz(next.planned_at))
            .bind(next.retries)
            .execute(&mut *connection)
            .await?;
        is_written = done.rows_affected() > 0;
    }
    sqlx::query(
        "UPDATE job SET repeat = NULL, repeat_from = NULL, lost_leases = least(lost_leases, 1)
         WHERE id = $1",
    )
    .bind(job)
    .execute(connection)
    .await?;
    Ok(is_written)
}

/// The statement of [`works`]; public only for tests of its plan.
#[doc(hidden)]
pub const WORKS: &str = "WITH suspect AS MATERIALIZED (
         SELECT id FROM job
         WHERE kind = 'timer_start' AND definition_id = $1 AND lost_leases > 0
             AND (repeat IS NOT NULL OR retries <= 0) AND lock_expires_at IS NULL
         FOR UPDATE SKIP LOCKED
     )
     UPDATE job SET lost_leases = 0 WHERE id = ANY(ARRAY(SELECT id FROM suspect))";

/// A start of this schedule has ended by itself, so the next one can run next to other jobs
/// again. A start that has lost a lease itself and still waits stays a suspect. Never waits
/// for a lock, so the caller can have locked a job.
pub async fn works(connection: &mut PgConnection, definition: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(WORKS)
        .bind(definition)
        .execute(connection)
        .await?;
    Ok(())
}

/// The statement of [`trim`]; public only for tests of its plan. The jobs of one schedule
/// are few, and their index has them in the order of their times.
#[doc(hidden)]
pub const TRIM: &str = "WITH starts AS MATERIALIZED (
         SELECT id, retries <= 0 AS has_failed,
             row_number() OVER (PARTITION BY retries <= 0 ORDER BY planned_at DESC) AS place
         FROM job
         WHERE kind = 'timer_start' AND definition_id = $1 AND repeat IS NULL
     ), extra AS MATERIALIZED (
         SELECT j.id FROM starts s CROSS JOIN LATERAL (
             SELECT id FROM job
             WHERE id = s.id AND repeat IS NULL AND lock_expires_at IS NULL
                 AND (retries <= 0) = s.has_failed
             LIMIT 1 FOR UPDATE SKIP LOCKED) j
         WHERE s.place > CASE WHEN s.has_failed THEN $2::int4 ELSE $3::int4 END
     ), removed AS (
         DELETE FROM job WHERE id = ANY(ARRAY(SELECT id FROM extra)) RETURNING id
     ), counted AS MATERIALIZED (SELECT count(*) AS n FROM removed)
     UPDATE process_definition
         SET removed_starts = least(removed_starts::bigint + (SELECT n FROM counted), 2147483647)
     WHERE id = $1 AND (SELECT n FROM counted) > 0";

/// Removes the oldest starts above [`MAX_FAILED`] and [`MAX_WAITING`] and counts them. The
/// caller may have locked a job only after its definition, as [`due`] does. A start that
/// somebody is working on stays until the next time.
pub async fn trim(connection: &mut PgConnection, definition: Uuid) -> Result<(), sqlx::Error> {
    lock(connection, definition).await?;
    sqlx::query(TRIM)
        .bind(definition)
        .bind(MAX_FAILED)
        .bind(MAX_WAITING)
        .execute(connection)
        .await?;
    Ok(())
}

/// Whether the job of a start may start its instance now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Now,
    /// A later version of the process is there, so nothing starts.
    Replaced,
    /// This node does not have the lease any more, or the job is gone.
    Lost,
    /// Another transaction has locked the job.
    Busy,
}

/// The statement of [`turn`]; public only for tests of its plan.
#[doc(hidden)]
pub const TURN: &str = concat!(
    "SELECT coalesce(lock_owner = $2, false), ",
    is_latest!("job.definition_id"),
    " FROM job WHERE id = $1 FOR UPDATE SKIP LOCKED"
);

/// Locks the job of a start and says whether it may go on. Never waits.
pub async fn turn(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
) -> Result<Turn, sqlx::Error> {
    let found: Option<(bool, bool)> = sqlx::query_as(TURN)
        .bind(job)
        .bind(token)
        .fetch_optional(&mut *connection)
        .await?;
    Ok(match found {
        Some((true, true)) => Turn::Now,
        Some((true, false)) => Turn::Replaced,
        Some((false, _)) => Turn::Lost,
        None => {
            let is_there: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT FROM job WHERE id = $1)")
                    .bind(job)
                    .fetch_one(connection)
                    .await?;
            if is_there { Turn::Busy } else { Turn::Lost }
        }
    })
}

/// Deletes the job of a start that has ended, after [`due`] or [`turn`].
pub async fn end(connection: &mut PgConnection, job: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM job WHERE id = $1 AND kind = 'timer_start'")
        .bind(job)
        .execute(connection)
        .await?;
    Ok(())
}

/// The starts of a definition by its timer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Starts {
    /// When the timer fires next. Of a cycle, it is in the past if no node has got to it yet.
    pub next: Option<Timestamp>,
    /// How many starts were removed because of [`MAX_FAILED`] and [`MAX_WAITING`].
    pub removed: i32,
}

/// The statement of [`starts`]; public only for tests of its plan.
#[doc(hidden)]
pub const STARTS: &str = "SELECT d.removed_starts, (
         SELECT j.planned_at FROM job j
         WHERE j.definition_id = d.id AND j.kind = 'timer_start' AND j.retries > 0
             AND (j.repeat IS NOT NULL OR j.planned_at > now())
         ORDER BY j.planned_at LIMIT 1) AS next
     FROM process_definition d WHERE d.id = $1";

/// `None` if there is no such definition.
pub async fn starts(
    connection: &mut PgConnection,
    definition: Uuid,
) -> Result<Option<Starts>, sqlx::Error> {
    let row = sqlx::query(STARTS)
        .bind(definition)
        .fetch_optional(connection)
        .await?;
    row.map(|row| {
        Ok(Starts {
            next: optional_time(&row, "next")?,
            removed: row.try_get("removed_starts")?,
        })
    })
    .transpose()
}
