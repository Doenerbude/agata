//! External tasks: finding and locking them for workers, and changing their locks
//! (ADR-0067).
//!
//! **Nothing here waits for a lock**, so no order of locks can end in a deadlock.
//! Fetching locks only tasks, with `SKIP LOCKED`. Every change of a lock is one
//! statement of its own that locks one row and nothing else. Only a command locks more:
//! its instance, and then its task ([`hold`]).
//!
//! Locks are set and compared with the clock of the database.

use std::time::Duration;

use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use sqlx::postgres::{PgConnection, PgListener, PgPoolOptions, PgRow};
use sqlx::types::{Json, Uuid};
use sqlx::{FromRow, Row};
use tokio::time::timeout;

use crate::{StoreConfig, StoreError, options};

/// The condition of a task `t` that a worker can get, besides its lock. The indexes
/// `external_task_never_locked` and `external_task_expiry` have it, too.
macro_rules! ready {
    () => {
        "NOT t.suspended AND (t.retries IS NULL OR t.retries > 0)"
    };
}

/// Whether this node knows the format of the instance of task `t` (ADR-0084 point 4). A
/// task without one is older than this rule.
macro_rules! known {
    ($format:literal) => {
        concat!(
            "coalesce(t.compiled_format <= ",
            $format,
            "::smallint, true)"
        )
    };
}

/// How many expired locks of a topic a fetch reads at least, if there are as many.
/// Those that expired first come first, so a fetch does not read all of them if very
/// many expire at once. The priority decides among those that it has read.
macro_rules! expired {
    () => {
        "1000"
    };
}

/// How many more tasks than wanted [`choose`] looks at first, and then each time that
/// other workers are fetching all of them right now.
const IN_WORK: [i64; 3] = [100, 1_000, 5_000];

/// The statement of [`choose`]; public only for tests of its plan. The first part
/// takes the best tasks of all topics together, without locks: those that nobody has
/// locked, and those whose lock has expired. The second one goes through them in this
/// order and stops when it has locked enough. So nothing else is locked, also with many
/// topics, and what others are fetching is skipped.
///
/// Each candidate, its instance and its definition are looked up by their ID, so no plan can
/// read a whole table for them.
///
/// The limit for expired locks is never less than the one for candidates. So fewer
/// candidates than that are all that there are.
#[doc(hidden)]
pub const CHOOSE: &str = concat!(
    "WITH candidates AS MATERIALIZED (
         SELECT f.*, w.lock_ms FROM unnest($1::text[], $2::bigint[]) AS w (topic, lock_ms)
         CROSS JOIN LATERAL (
             (SELECT t.id, t.priority, t.created_at FROM external_task t
              WHERE t.topic = w.topic AND t.lock_expires_at IS NULL AND ",
    ready!(),
    " AND ",
    known!("$5"),
    "         ORDER BY t.priority DESC, t.created_at LIMIT $4)
             UNION ALL
             (SELECT e.id, e.priority, e.created_at FROM (
                  SELECT t.id, t.priority, t.created_at FROM external_task t
                  WHERE t.topic = w.topic AND t.lock_expires_at <= now() AND ",
    ready!(),
    " AND ",
    known!("$5"),
    "             ORDER BY t.lock_expires_at LIMIT greatest($4, ",
    expired!(),
    ")) e
              ORDER BY e.priority DESC, e.created_at LIMIT $4)) f
         ORDER BY f.priority DESC, f.created_at LIMIT $4
     ), locked AS MATERIALIZED (
         SELECT t.*, c.lock_ms
         FROM (SELECT * FROM candidates ORDER BY priority DESC, created_at) c
         CROSS JOIN LATERAL (
             SELECT * FROM external_task t
             WHERE t.id = c.id
                 AND coalesce((t.lock_expires_at IS NULL OR t.lock_expires_at <= now()) AND ",
    ready!(),
    " AND ",
    known!("$5"),
    "            , false)
             LIMIT 1 FOR UPDATE SKIP LOCKED) t
         LIMIT $3
     )
     SELECT all_candidates.count AS candidates, l.id, l.process_instance_id, l.topic,
            l.element_id, l.business_key, l.priority, l.retries, l.error_message, l.not_set,
            l.created_at, d.id AS definition_id, d.key, d.version, p.variables_size,
            clock_timestamp() + l.lock_ms * interval '1 millisecond' AS expires_at
     FROM (SELECT count(*) FROM candidates) all_candidates
     LEFT JOIN (locked l
         CROSS JOIN LATERAL (SELECT p.definition_id, p.variables_size FROM process_instance p
             WHERE p.id = l.process_instance_id LIMIT 1) p
         CROSS JOIN LATERAL (SELECT d.id, d.key, d.version FROM process_definition d
             WHERE d.id = p.definition_id LIMIT 1) d) ON true
     ORDER BY l.priority DESC, l.created_at"
);

/// A task that this transaction has locked.
///
/// No `Debug`: the business key and the error can be personal data.
pub struct FreeTask {
    pub id: Uuid,
    pub instance: Uuid,
    pub topic: String,
    pub element: String,
    pub definition: Uuid,
    pub definition_key: String,
    pub definition_version: i32,
    pub business_key: Option<String>,
    pub priority: i32,
    pub retries: Option<i32>,
    pub error_message: Option<String>,
    pub not_set: Vec<String>,
    pub created_at: Timestamp,
    /// When its lock ends if it begins now.
    pub expires_at: Timestamp,
    /// Of all variables of its instance.
    pub variables_size: i64,
}

impl FreeTask {
    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        let time = |column| {
            let at: jiff_sqlx::Timestamp = row.try_get(column)?;
            Ok::<_, sqlx::Error>(at.to_jiff())
        };
        Ok(Self {
            id: row.try_get("id")?,
            instance: row.try_get("process_instance_id")?,
            topic: row.try_get("topic")?,
            element: row.try_get("element_id")?,
            definition: row.try_get("definition_id")?,
            definition_key: row.try_get("key")?,
            definition_version: row.try_get("version")?,
            business_key: row.try_get("business_key")?,
            priority: row.try_get("priority")?,
            retries: row.try_get("retries")?,
            error_message: row.try_get("error_message")?,
            not_set: row.try_get("not_set")?,
            created_at: time("created_at")?,
            expires_at: time("expires_at")?,
            variables_size: row.try_get("variables_size")?,
        })
    }
}

/// Locks the rows of at most `limit` free tasks: the highest priority first, then the
/// oldest. `lock_ms` has the length of the lock for each topic; [`lock`] sets it. Each
/// topic may be there only once. Tasks with a higher format than `format` stay for others.
pub async fn choose(
    connection: &mut PgConnection,
    topics: &[String],
    lock_ms: &[i64],
    limit: i64,
    format: i16,
) -> Result<Vec<FreeTask>, sqlx::Error> {
    let mut tasks = Vec::new();
    for in_work in IN_WORK {
        let most = limit.saturating_add(in_work);
        let rows = sqlx::query(CHOOSE)
            .bind(topics)
            .bind(lock_ms)
            .bind(limit)
            .bind(most)
            .bind(format)
            .fetch_all(&mut *connection)
            .await?;
        let mut candidates = 0;
        tasks.clear();
        for row in &rows {
            candidates = row.try_get("candidates")?;
            // Without any task, there is still one row.
            if row.try_get::<Option<Uuid>, _>("id")?.is_some() {
                tasks.push(FreeTask::read(row)?);
            }
        }
        let is_full = i64::try_from(tasks.len()).is_ok_and(|count| count >= limit);
        if is_full || candidates < most {
            break;
        }
    }
    Ok(tasks)
}

/// The variables that the tasks of `$1` to `$3` see, as `$columns`: those of the task
/// itself hide those of its instance. `$3` has the names that are wanted, or `NULL`.
macro_rules! visible {
    ($columns:literal) => {
        concat!(
            "unnest($1::uuid[], $2::uuid[], $3::jsonb[]) WITH ORDINALITY
                 AS t (task, instance, names, n)
             CROSS JOIN LATERAL (
                 SELECT DISTINCT ON (a.name) a.* FROM (
                     SELECT v.scope_id, v.name, ",
            $columns,
            "        FROM variable v
                     WHERE t.names IS NULL AND v.scope_id IN (t.task, t.instance)
                     UNION ALL
                     SELECT v.scope_id, v.name, ",
            $columns,
            "        FROM jsonb_array_elements_text(t.names) AS w (name)
                     JOIN variable v ON v.scope_id IN (t.task, t.instance) AND v.name = w.name) a
                 ORDER BY a.name, a.scope_id = t.task DESC) v"
        )
    };
}

/// The statement of [`sizes`]; public only for tests of its plan.
#[doc(hidden)]
pub const SIZES: &str = concat!(
    "SELECT t.n, count(*) AS entries, sum(octet_length(v.name))::bigint AS names,
            coalesce(sum(v.json_size) FILTER (WHERE v.json_size <= $4), 0)::bigint AS json,
            coalesce(max(6 * least(v.size, $4) + 4 * v.json_size)
                     FILTER (WHERE v.json_size <= $4), 0)::bigint AS largest
     FROM ",
    visible!("v.size, v.json_size"),
    " GROUP BY t.n"
);

/// The statement of [`values`]; public only for tests of its plan.
#[doc(hidden)]
pub const VALUES: &str = concat!(
    "SELECT n, name, type, size, json_size, fits,
            CASE WHEN fits AND octet_length(value::text) <= json_size THEN value::text END AS value
     FROM (
         SELECT n, name, type, size, json_size, value,
                json_size <= $4 AND sum(CASE WHEN json_size <= $4 THEN json_size ELSE 0 END)
                    OVER (ORDER BY n, name) <= $5 AS fits
         FROM (SELECT t.n, v.* FROM ",
    visible!("v.type, v.size, v.json_size, v.value"),
    ") visible
     ) summed
     ORDER BY n, name LIMIT $6"
);

/// A task whose variables somebody wants.
pub struct Reader<'a> {
    pub task: Uuid,
    pub instance: Uuid,
    /// Only these variables. `None` for all that it sees.
    pub names: Option<&'a [String]>,
}

/// What the variables of a task need.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, FromRow)]
pub struct Sizes {
    pub entries: i64,
    /// The bytes of all names.
    pub names: i64,
    /// The bytes of the JSON of all values that are not too long.
    pub json: i64,
    /// The most memory for reading one of them.
    pub largest: i64,
}

macro_rules! bind_readers {
    ($query:expr, $readers:expr) => {
        $query
            .bind($readers.iter().map(|r| r.task).collect::<Vec<_>>())
            .bind($readers.iter().map(|r| r.instance).collect::<Vec<_>>())
            .bind(
                $readers
                    .iter()
                    .map(|r| r.names.map(Json))
                    .collect::<Vec<_>>(),
            )
    };
}

/// The sizes for each task, in the same order. A value with more than `max_len` bytes
/// of JSON counts as an entry, but not with its size.
pub async fn sizes(
    connection: &mut PgConnection,
    readers: &[Reader<'_>],
    max_len: i64,
) -> Result<Vec<Sizes>, sqlx::Error> {
    let rows = bind_readers!(sqlx::query(SIZES), readers)
        .bind(max_len)
        .fetch_all(connection)
        .await?;
    let mut sizes = vec![Sizes::default(); readers.len()];
    for row in rows {
        if let Some(of_task) = place(&row)?.and_then(|place| sizes.get_mut(place)) {
            *of_task = Sizes::from_row(&row)?;
        }
    }
    Ok(sizes)
}

/// The place of a task in the list of the caller.
fn place(row: &PgRow) -> Result<Option<usize>, sqlx::Error> {
    let number: i64 = row.try_get("n")?;
    Ok(usize::try_from(number - 1).ok())
}

/// A variable that a task sees.
///
/// No `Debug`: it has a value of a process.
pub struct SeenVariable {
    /// The place of its task in the list of the caller.
    pub task: usize,
    pub name: String,
    pub kind: String,
    pub size: i64,
    pub json_size: i64,
    /// Whether it is among the first ones that fit. The others have no value.
    pub fits: bool,
    /// Also `None` if the row is damaged: it has no value, or a longer one than its
    /// `json_size` says.
    pub value: Option<String>,
}

/// The variables of the tasks, by task and name: at most `max_entries`, with at most
/// `max_json` bytes of JSON for all and `max_len` for each. They can have changed since
/// [`sizes`], but never take more than that.
pub async fn values(
    connection: &mut PgConnection,
    readers: &[Reader<'_>],
    max_len: i64,
    max_json: i64,
    max_entries: i64,
) -> Result<Vec<SeenVariable>, sqlx::Error> {
    let rows = bind_readers!(sqlx::query(VALUES), readers)
        .bind(max_len)
        .bind(max_json)
        .bind(max_entries)
        .fetch_all(connection)
        .await?;
    let read = |row: PgRow| {
        Ok(SeenVariable {
            task: place(&row)?.unwrap_or(usize::MAX),
            name: row.try_get("name")?,
            kind: row.try_get("type")?,
            size: row.try_get("size")?,
            json_size: row.try_get("json_size")?,
            fits: row.try_get("fits")?,
            value: row.try_get("value")?,
        })
    };
    rows.into_iter().map(read).collect()
}

/// The statement of [`lock`]; public only for tests of its plan.
#[doc(hidden)]
pub const LOCK: &str = "UPDATE external_task SET worker_id = $1,
         lock_expires_at = ($3::timestamptz[])[array_position($2::uuid[], id)]
     WHERE id = ANY($2)";

/// Gives tasks that [`choose`] has returned in this transaction to a worker, each until
/// its time. Returns how many there were.
pub async fn lock(
    connection: &mut PgConnection,
    worker: &str,
    tasks: &[(Uuid, Timestamp)],
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(LOCK)
        .bind(worker)
        .bind(tasks.iter().map(|(id, _)| *id).collect::<Vec<_>>())
        .bind(tasks.iter().map(|(_, at)| at.to_sqlx()).collect::<Vec<_>>())
        .execute(connection)
        .await?;
    Ok(done.rows_affected())
}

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

/// What happens to the lock of a task.
///
/// No `Debug`: the texts of an error can have personal data.
#[derive(Clone, Copy)]
pub enum Change<'a> {
    /// It ends so many milliseconds from now, if it has not ended yet.
    Extend { worker: &'a str, lock_ms: i64 },
    /// The worker could not do the task. Others can have it after a pause, if there are
    /// retries left.
    Fail {
        worker: &'a str,
        retries: i32,
        pause_ms: i64,
        message: Option<&'a str>,
        details: Option<&'a str>,
    },
    /// Everybody can have it now.
    Unlock,
    /// It can be tried so often from now on. Its lock stays.
    SetRetries(i32),
}

/// What [`change`] has found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    Done(ChangedTask),
    NoSuchTask,
    /// Another transaction is working on the task, or has just deleted it. Trying again tells.
    Busy,
    /// Another worker has the lock, or nobody.
    NotLocked,
    /// It has ended, and only a lock that has not can be extended.
    Expired,
    /// This node does not know the format of its instance.
    TooNew,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedTask {
    pub instance: Uuid,
    pub topic: String,
    /// `None` if everybody can have it.
    pub expires_at: Option<Timestamp>,
    pub retries: Option<i32>,
    /// Whether anything was written. A task that nobody has locked cannot be unlocked.
    pub is_written: bool,
    /// Whether no lock or pause goes on.
    pub is_free: bool,
}

/// Changes the row of one task if it is `$needed` and the worker `$holds` the lock, in
/// one statement that does not wait for the row. A lock that has ended is `$valid` for a
/// failure, but not if it should end later. A plan from when the table was empty also
/// finds the row by its ID: there is nothing that it could compare all rows with.
macro_rules! change_statement {
    ($format:literal, $needed:literal, $holds:literal, $valid:literal, $set:literal) => {
        concat!(
            "WITH seen AS (
                 SELECT process_instance_id, topic, lock_expires_at, retries, ",
            $needed,
            " AS needed, ",
            known!($format),
            " AS known FROM external_task t WHERE id = $1
             ), task AS (
                 SELECT id, ",
            $holds,
            " AS holds, ",
            $valid,
            " AS valid FROM external_task t WHERE id = $1 AND ",
            known!($format),
            " AND ",
            $needed,
            " FOR UPDATE SKIP LOCKED
             ), changed AS (
                 UPDATE external_task t SET ",
            $set,
            " WHERE t.id = (SELECT id FROM task WHERE holds AND valid)
                 RETURNING t.process_instance_id, t.topic, t.lock_expires_at, t.retries
             ), result AS (
                 SELECT * FROM changed UNION ALL
                 SELECT process_instance_id, topic, lock_expires_at, retries FROM seen
                 WHERE NOT needed
             )
             SELECT seen.needed, seen.known, task.holds, task.valid, result.*,
                    coalesce(result.lock_expires_at <= clock_timestamp(), true) AS free
             FROM (SELECT) one LEFT JOIN seen ON true LEFT JOIN task ON true
             LEFT JOIN result ON true"
        )
    };
}

/// The statements of [`change`]; public only for tests of their plans.
#[doc(hidden)]
pub const EXTEND: &str = change_statement!(
    "$4",
    "true",
    "coalesce(worker_id = $2, false)",
    "coalesce(lock_expires_at > clock_timestamp(), false)",
    "lock_expires_at = clock_timestamp() + $3 * interval '1 millisecond'"
);

/// Without a pause, the task has no lock at all then, like a new one.
#[doc(hidden)]
pub const FAIL: &str = change_statement!(
    "$7",
    "true",
    "coalesce(worker_id = $2, false)",
    "true",
    "lock_expires_at =
         CASE WHEN $3 > 0 THEN clock_timestamp() + $3 * interval '1 millisecond' END,
     retries = $4, error_message = $5, error_details = $6"
);

#[doc(hidden)]
pub const UNLOCK: &str = change_statement!(
    "$2",
    "(worker_id IS NOT NULL OR lock_expires_at IS NOT NULL)",
    "true",
    "true",
    "worker_id = NULL, lock_expires_at = NULL"
);

#[doc(hidden)]
pub const SET_RETRIES: &str = change_statement!("$3", "true", "true", "true", "retries = $2");

/// Changes the lock of a task, if its row is free, its format is at most `format`, and
/// `change` is allowed.
pub async fn change(
    connection: &mut PgConnection,
    task: Uuid,
    change: Change<'_>,
    format: i16,
) -> Result<Changed, sqlx::Error> {
    let query = match change {
        Change::Extend { worker, lock_ms } => {
            sqlx::query(EXTEND).bind(task).bind(worker).bind(lock_ms)
        }
        Change::Fail {
            worker,
            retries,
            pause_ms,
            message,
            details,
        } => sqlx::query(FAIL)
            .bind(task)
            .bind(worker)
            .bind(pause_ms)
            .bind(retries)
            .bind(message)
            .bind(details),
        Change::Unlock => sqlx::query(UNLOCK).bind(task),
        Change::SetRetries(retries) => sqlx::query(SET_RETRIES).bind(task).bind(retries),
    };
    let row = query.bind(format).fetch_one(connection).await?;
    let Some(is_needed) = row.try_get::<Option<bool>, _>("needed")? else {
        return Ok(Changed::NoSuchTask);
    };
    if row.try_get::<Option<bool>, _>("known")? == Some(false) {
        return Ok(Changed::TooNew);
    }
    let holds: Option<bool> = row.try_get("holds")?;
    let valid: Option<bool> = row.try_get("valid")?;
    Ok(match (holds, valid) {
        (None, _) if is_needed => Changed::Busy,
        (Some(false), _) => Changed::NotLocked,
        (_, Some(false)) => Changed::Expired,
        _ => Changed::Done(ChangedTask {
            instance: row.try_get("process_instance_id")?,
            topic: row.try_get("topic")?,
            expires_at: row
                .try_get::<Option<jiff_sqlx::Timestamp>, _>("lock_expires_at")?
                .map(jiff_sqlx::Timestamp::to_jiff),
            retries: row.try_get("retries")?,
            is_written: is_needed,
            is_free: row.try_get::<Option<bool>, _>("free")?.unwrap_or(false),
        }),
    })
}

/// The statement of [`topics_with_tasks`]; public only for tests of its plan.
#[doc(hidden)]
pub const TOPICS_WITH_TASKS: &str = concat!(
    "SELECT w.topic FROM unnest($1::text[]) AS w (topic) CROSS JOIN LATERAL (
         SELECT FROM (
             (SELECT t.id FROM external_task t
              WHERE t.topic = w.topic AND t.lock_expires_at IS NULL AND ",
    ready!(),
    " AND ",
    known!("$2"),
    "         ORDER BY t.priority DESC, t.created_at LIMIT 1)
             UNION ALL
             (SELECT t.id FROM external_task t
              WHERE t.topic = w.topic AND t.lock_expires_at <= now() AND ",
    ready!(),
    " AND ",
    known!("$2"),
    "         ORDER BY t.lock_expires_at LIMIT 1)) f
         LIMIT 1) t"
);

/// Those of the topics that have a free task of at most this format.
pub async fn topics_with_tasks(
    connection: &mut PgConnection,
    topics: &[String],
    format: i16,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(TOPICS_WITH_TASKS)
        .bind(topics)
        .bind(format)
        .fetch_all(connection)
        .await
}

/// From now on, the server ends each statement of this transaction after `left`. So it
/// does not go on, with its locks, long after nobody waits for it any more: closing a
/// connection does not stop a statement.
///
/// Its plans also use only the ways of reading that take what an index gives and stop at
/// the limit. A connection keeps its plans for some time. One that was made while a table
/// was small could otherwise read all of it once it is large.
pub async fn limit_statements(
    connection: &mut PgConnection,
    left: Duration,
) -> Result<(), sqlx::Error> {
    // 0 would be no limit.
    let millis = left.as_millis().max(1);
    sqlx::query(
        "SELECT set_config('statement_timeout', $1, true),
                set_config('enable_seqscan', 'off', true),
                set_config('enable_bitmapscan', 'off', true),
                set_config('enable_hashjoin', 'off', true),
                set_config('enable_mergejoin', 'off', true)",
    )
    .bind(millis.to_string())
    .execute(connection)
    .await?;
    Ok(())
}

/// The channel for messages between nodes. It belongs to the whole database, so each
/// message names its schema.
const CHANNEL: &str = "agata";

/// Sends a message to all nodes, at most 7,999 bytes.
pub async fn notify(connection: &mut PgConnection, message: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(message)
        .execute(connection)
        .await?;
    Ok(())
}

/// Receives the messages of all nodes, with a connection of its own.
pub async fn listen(config: &StoreConfig) -> Result<PgListener, StoreError> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options(config)?);
    let mut listener = PgListener::connect_with(&pool).await?;
    listener.listen(CHANNEL).await?;
    Ok(listener)
}

/// Whether the connection of a listener still works. Messages that arrive meanwhile are
/// not lost.
pub async fn check_listener(listener: &mut PgListener, limit: Duration) -> Result<(), StoreError> {
    match timeout(limit, sqlx::raw_sql("SELECT").execute(listener)).await {
        Ok(result) => Ok(result.map(|_| ())?),
        Err(_) => Err(sqlx::Error::PoolTimedOut.into()),
    }
}
