//! Lists for the API (ADR-0068 point 3): instances, user tasks, external tasks, jobs and
//! process definitions.
//!
//! **Lists are in the order of the IDs**, which are UUIDv7, so that is the order of creation.
//! Only the versions of a process and the latest definitions have an order of their own. An
//! ID never changes and exists once, so a page that begins after one neither repeats nor
//! skips an entry, whatever comes and goes meanwhile.
//!
//! **What a statement reads depends on the page and not on the size of the tables**: it goes
//! through one index that begins with the filters and ends with the ID, and stops when the
//! page is full. So there is a statement for each filter, and none for what no index can
//! answer. Only [`InstanceFilter::Key`] also looks at each version of the process, so it
//! reads more the more versions there are. This has to be true for every plan, also for one
//! that a connection has made while the tables were empty:
//!
//! - The comparisons and the order name the columns of the filter, too, although the filter
//!   fixes them: `(topic, id) < ($3, $1) AND topic >= $3 ORDER BY topic DESC, id DESC`. Only
//!   the right index has this order. With `topic = $3 AND id < $1 ORDER BY id DESC`, a plan
//!   could go through the primary key and compare the topic of every row.
//! - PostgreSQL ends a search early only by its first column that is no equality. So the
//!   columns before the last filter are compared with `=`.
//! - A filter without a value, such as `assignee IS NULL`, is a column of its index, too, if
//!   other filters could make the primary key look as good.
//! - Other rows are looked up by their ID, each in a `LATERAL` with `LIMIT 1`.
//! - An index that begins with another column than the ID is partial, if only with
//!   `WHERE topic IS NOT NULL`. Otherwise it costs the same as the primary key for
//!   `id = $1` while the table is empty, and a plan could look up every ID in it.
//!
//! The transaction has to begin with
//! [`limit_statements`](crate::external_task::limit_statements).

use jiff::Timestamp;
use sqlx::postgres::{PgConnection, PgRow};
use sqlx::types::Uuid;
use sqlx::{Postgres, Row, query::Query};

use crate::read::{Job, UserTask, job, optional_time, time};

/// The order of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    #[default]
    NewestFirst,
    OldestFirst,
}

/// Which part of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub order: Order,
    /// The last ID of the page before.
    pub after: Option<Uuid>,
    /// The most entries.
    pub limit: usize,
}

impl Range {
    /// In front of the first page. No instance, task or job has one of these IDs.
    fn start(self) -> Uuid {
        self.after.unwrap_or(match self.order {
            Order::NewestFirst => Uuid::max(),
            Order::OldestFirst => Uuid::nil(),
        })
    }

    /// One more than wanted tells whether there are more.
    fn rows(self) -> i64 {
        i64::try_from(self.limit)
            .unwrap_or(i64::MAX)
            .saturating_add(1)
    }
}

/// A part of a list.
pub struct Page<T> {
    pub entries: Vec<T>,
    /// Where the next page begins, if there can be one.
    pub next: Option<Uuid>,
    /// Rows that cannot be read. They are not in `entries`.
    pub damaged: Vec<Uuid>,
}

impl<T> Page<T> {
    /// `fits` says whether a row can still be part of the page. The first one always is.
    fn read(
        rows: &[PgRow],
        limit: usize,
        fits: impl Fn(&PgRow) -> Result<bool, sqlx::Error>,
        read: impl Fn(&PgRow) -> Result<T, sqlx::Error>,
    ) -> Result<Self, sqlx::Error> {
        let mut page = Self {
            entries: Vec::with_capacity(rows.len().min(limit)),
            next: None,
            damaged: Vec::new(),
        };
        let mut last = None;
        for (n, row) in rows.iter().enumerate() {
            if n >= limit || n > 0 && !fits(row)? {
                page.next = last;
                break;
            }
            let id = row.try_get("id")?;
            last = Some(id);
            match read(row) {
                Ok(entry) => page.entries.push(entry),
                Err(_) => page.damaged.push(id),
            }
        }
        Ok(page)
    }
}

/// A statement for each [`Order`]. `$body` is a macro that gets the comparison with the last
/// ID, the one with the values of the filter, the direction, and which of two IDs is next.
macro_rules! both_orders {
    ($body:ident $(, $more:tt)*) => {
        [
            $body!("<", ">=", "DESC", "greatest" $(, $more)*),
            $body!(">", "<=", "ASC", "least" $(, $more)*),
        ]
    };
}

type BothOrders = [&'static str; 2];

fn in_order(statements: &BothOrders, order: Order) -> &'static str {
    match order {
        Order::NewestFirst => statements[0],
        Order::OldestFirst => statements[1],
    }
}

/// The definition of the row `t`.
macro_rules! definition_of_row {
    () => {
        "LEFT JOIN LATERAL (SELECT d.key, d.version, d.deployment_id FROM process_definition d
              WHERE d.id = t.definition_id LIMIT 1) d ON true"
    };
}

// ───────────────────────────── Instances ─────────────────────────────

/// The states of instances that have ended. They are the only ones that the lists find in
/// the history: a new one has to come here.
const ENDED: [&str; 2] = [crate::instance::COMPLETED, crate::instance::TERMINATED];

/// Which instances.
///
/// No `Debug`: a business key can be personal data.
#[derive(Clone)]
pub enum InstanceFilter {
    State(States),
    /// This version of a process.
    Definition(Uuid, States),
    /// All versions of a process.
    Key(String, States),
    BusinessKey(String, States),
    /// Those that have a job or an external task without retries.
    Failed,
    Stuck,
}

/// In which states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum States {
    All,
    /// They run.
    Active,
    Completed,
    Terminated,
}

impl States {
    fn are_running(self) -> bool {
        matches!(self, Self::All | Self::Active)
    }

    fn ended(self) -> &'static [&'static str] {
        match self {
            Self::All => &ENDED,
            Self::Active => &[],
            Self::Completed => &ENDED[..1],
            Self::Terminated => &ENDED[1..],
        }
    }
}

/// No `Debug`: the business key can be personal data.
pub struct Instance {
    pub id: Uuid,
    pub definition: Uuid,
    pub definition_key: String,
    pub definition_version: i32,
    pub business_key: Option<String>,
    pub state: String,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub stuck: bool,
}

/// The rows of the instances in `ids`. Whether one runs is up to its row in
/// `process_instance`, as in [`crate::read::instance`].
macro_rules! instances {
    ($dir:literal) => {
        concat!(
            " SELECT i.id, r.* FROM ids i LEFT JOIN LATERAL (
                 (SELECT t.definition_id, d.key, d.version, t.business_key, t.state, t.started_at,
                         NULL::timestamptz AS ended_at, t.stuck
                  FROM process_instance t ",
            definition_of_row!(),
            "     WHERE t.id = i.id LIMIT 1)
                 UNION ALL
                 (SELECT h.definition_id, h.definition_key, h.definition_version, h.business_key,
                         h.state, h.started_at, h.ended_at, false
                  FROM hist_process_instance h
                  WHERE h.id = i.id
                      AND NOT EXISTS (SELECT FROM process_instance p WHERE p.id = i.id)
                  LIMIT 1)
                 LIMIT 1) r ON true
             ORDER BY i.id ",
            $dir
        )
    };
}

/// `$3` says whether those that run are wanted, and `$4` has the states of those that have
/// ended. Both tables are read up to the limit, and the first ones of both are the page.
///
/// No instance has the ID that is excluded. The comparison only tells PostgreSQL that the ID
/// is not `NULL`, which the index for this statement asks for.
macro_rules! by_state {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            "WITH ids AS MATERIALIZED (
                 (SELECT p.id FROM process_instance p WHERE $3 AND p.id ",
            $next,
            " $1
                  ORDER BY p.id ",
            $dir,
            " LIMIT $2)
                 UNION ALL
                 (SELECT e.id FROM unnest($4::text[]) s (state) CROSS JOIN LATERAL (
                      SELECT h.id FROM hist_process_instance h
                      WHERE h.ended_at IS NOT NULL
                          AND h.id <> '00000000-0000-0000-0000-000000000000'::uuid
                          AND (h.state, h.id) ",
            $next,
            " (s.state, $1) AND h.state ",
            $bound,
            " s.state
                      ORDER BY h.state ",
            $dir,
            ", h.id ",
            $dir,
            " LIMIT $2) e
                  ORDER BY e.id ",
            $dir,
            " LIMIT $2)
                 ORDER BY id ",
            $dir,
            " LIMIT $2)",
            instances!($dir)
        )
    };
}

/// As [`by_state`], with the business key `$5`.
macro_rules! by_business_key {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            "WITH ids AS MATERIALIZED (
                 (SELECT p.id FROM process_instance p
                  WHERE $3 AND (p.business_key, p.id) ",
            $next,
            " ($5, $1)
                      AND p.business_key ",
            $bound,
            " $5
                  ORDER BY p.business_key ",
            $dir,
            ", p.id ",
            $dir,
            " LIMIT $2)
                 UNION ALL
                 (SELECT e.id FROM unnest($4::text[]) s (state) CROSS JOIN LATERAL (
                      SELECT h.id FROM hist_process_instance h
                      WHERE h.ended_at IS NOT NULL AND h.business_key = $5
                          AND (h.state, h.id) ",
            $next,
            " (s.state, $1) AND h.state ",
            $bound,
            " s.state
                      ORDER BY h.state ",
            $dir,
            ", h.id ",
            $dir,
            " LIMIT $2) e
                  ORDER BY e.id ",
            $dir,
            " LIMIT $2)
                 ORDER BY id ",
            $dir,
            " LIMIT $2)",
            instances!($dir)
        )
    };
}

/// As [`by_state`], for the definitions that `$versions` finds with `$5`.
///
/// The statement first looks at the next instance of each version, which takes longer the more
/// there are. Then it reads only the versions that come first with it: a page cannot have
/// instances of others.
macro_rules! by_definition {
    ($next:literal, $bound:literal, $dir:literal, $first:literal, $versions:literal) => {
        concat!(
            "WITH versions AS MATERIALIZED (",
            $versions,
            "),
             running AS MATERIALIZED (
                 SELECT v.id FROM versions v CROSS JOIN LATERAL (
                     SELECT p.id FROM process_instance p
                     WHERE (p.definition_id, p.id) ",
            $next,
            " (v.id, $1)
                         AND p.definition_id ",
            $bound,
            " v.id
                     ORDER BY p.definition_id ",
            $dir,
            ", p.id ",
            $dir,
            " LIMIT 1) f
                 WHERE $3 ORDER BY f.id ",
            $dir,
            " LIMIT $2),
             ended AS MATERIALIZED (
                 SELECT v.id, s.state FROM versions v CROSS JOIN unnest($4::text[]) s (state)
                 CROSS JOIN LATERAL (
                     SELECT h.id FROM hist_process_instance h
                     WHERE h.ended_at IS NOT NULL AND h.definition_id = v.id
                         AND (h.state, h.id) ",
            $next,
            " (s.state, $1) AND h.state ",
            $bound,
            " s.state
                     ORDER BY h.state ",
            $dir,
            ", h.id ",
            $dir,
            " LIMIT 1) f
                 ORDER BY f.id ",
            $dir,
            " LIMIT $2),
             ids AS MATERIALIZED (
                 (SELECT e.id FROM running v CROSS JOIN LATERAL (
                      SELECT p.id FROM process_instance p
                      WHERE (p.definition_id, p.id) ",
            $next,
            " (v.id, $1)
                          AND p.definition_id ",
            $bound,
            " v.id
                      ORDER BY p.definition_id ",
            $dir,
            ", p.id ",
            $dir,
            " LIMIT $2) e
                  ORDER BY e.id ",
            $dir,
            " LIMIT $2)
                 UNION ALL
                 (SELECT e.id FROM ended v CROSS JOIN LATERAL (
                      SELECT h.id FROM hist_process_instance h
                      WHERE h.ended_at IS NOT NULL AND h.definition_id = v.id
                          AND (h.state, h.id) ",
            $next,
            " (v.state, $1) AND h.state ",
            $bound,
            " v.state
                      ORDER BY h.state ",
            $dir,
            ", h.id ",
            $dir,
            " LIMIT $2) e
                  ORDER BY e.id ",
            $dir,
            " LIMIT $2)
                 ORDER BY id ",
            $dir,
            " LIMIT $2)",
            instances!($dir)
        )
    };
}

macro_rules! stuck {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            "WITH ids AS MATERIALIZED (
                 SELECT p.id FROM process_instance p WHERE p.stuck AND p.id ",
            $next,
            " $1
                 ORDER BY p.id ",
            $dir,
            " LIMIT $2)",
            instances!($dir)
        )
    };
}

macro_rules! instance_of_job {
    () => {
        "coalesce(j.process_instance_id, '00000000-0000-0000-0000-000000000000')"
    };
}

/// The next instance with something that has failed, after `$after`. An instance can have
/// thousands, so each step looks up only the next instance. The jobs that will start one
/// are left out. The expression of their instance is that of the index `job_failed_instance`,
/// and fits to no other one.
macro_rules! next_failed {
    ($next:literal, $dir:literal, $first:literal, $after:literal) => {
        concat!(
            $first,
            "((SELECT ",
            instance_of_job!(),
            " FROM job j
                 WHERE coalesce(j.retries <= 0, false)
                     AND j.kind NOT IN ('timer_start', 'call_start', 'message_start')
                     AND ",
            instance_of_job!(),
            " ",
            $next,
            " ",
            $after,
            "
                 ORDER BY ",
            instance_of_job!(),
            " ",
            $dir,
            " LIMIT 1),
                (SELECT t.process_instance_id FROM external_task t
                 WHERE t.retries <= 0 AND t.process_instance_id ",
            $next,
            " ",
            $after,
            "
                 ORDER BY t.process_instance_id ",
            $dir,
            " LIMIT 1))"
        )
    };
}

macro_rules! failed {
    ($next:literal, $bound:literal, $dir:literal, $first:literal) => {
        concat!(
            "WITH RECURSIVE failed (id, n) AS (
                 SELECT ",
            next_failed!($next, $dir, $first, "$1"),
            ", 1::bigint
                 UNION ALL
                 SELECT ",
            next_failed!($next, $dir, $first, "f.id"),
            ", f.n + 1
                 FROM failed f WHERE f.id IS NOT NULL AND f.n < $2),
             ids AS MATERIALIZED (SELECT id FROM failed WHERE id IS NOT NULL)",
            instances!($dir)
        )
    };
}

/// The statements of [`instances`]; public, as all of this module, only for tests of their
/// plans.
#[doc(hidden)]
pub const BY_STATE: BothOrders = both_orders!(by_state);
#[doc(hidden)]
pub const BY_BUSINESS_KEY: BothOrders = both_orders!(by_business_key);
#[doc(hidden)]
pub const BY_DEFINITION: BothOrders = both_orders!(by_definition, "SELECT $5::uuid AS id");
#[doc(hidden)]
pub const BY_KEY: BothOrders = both_orders!(
    by_definition,
    "SELECT d.id FROM process_definition d WHERE d.key = $5"
);
#[doc(hidden)]
pub const STUCK: BothOrders = both_orders!(stuck);
#[doc(hidden)]
pub const FAILED: BothOrders = both_orders!(failed);

/// A page of instances, all of the same moment.
pub async fn instances(
    connection: &mut PgConnection,
    filter: &InstanceFilter,
    range: Range,
) -> Result<Page<Instance>, sqlx::Error> {
    let with_states = |statements, states: States| {
        query(statements, range)
            .bind(states.are_running())
            .bind(states.ended())
    };
    let query = match filter {
        InstanceFilter::State(states) => with_states(&BY_STATE, *states),
        InstanceFilter::Definition(id, states) => with_states(&BY_DEFINITION, *states).bind(id),
        InstanceFilter::Key(key, states) => with_states(&BY_KEY, *states).bind(key),
        InstanceFilter::BusinessKey(key, states) => {
            with_states(&BY_BUSINESS_KEY, *states).bind(key)
        }
        InstanceFilter::Failed => query(&FAILED, range),
        InstanceFilter::Stuck => query(&STUCK, range),
    };
    let rows = query.fetch_all(connection).await?;
    Page::read(
        &rows,
        range.limit,
        |_| Ok(true),
        |row| {
            Ok(Instance {
                id: row.try_get("id")?,
                definition: row.try_get("definition_id")?,
                definition_key: row.try_get("key")?,
                definition_version: row.try_get("version")?,
                business_key: row.try_get("business_key")?,
                state: row.try_get("state")?,
                started_at: time(row.try_get("started_at")?),
                ended_at: optional_time(row, "ended_at")?,
                stuck: row.try_get("stuck")?,
            })
        },
    )
}

/// A statement with the first two parameters.
fn query<'q>(
    statements: &BothOrders,
    range: Range,
) -> Query<'q, Postgres, sqlx::postgres::PgArguments> {
    sqlx::query(in_order(statements, range.order))
        .bind(range.start())
        .bind(range.rows())
}

// ───────────────────────────── Tasks and jobs ─────────────────────────────

/// The rows of a table in the order of their IDs.
macro_rules! rows {
    ($next:literal, $dir:literal, $table:literal, $condition:literal) => {
        concat!(
            "(SELECT * FROM ",
            $table,
            " WHERE ",
            $condition,
            " AND id ",
            $next,
            " $1
              ORDER BY id ",
            $dir,
            " LIMIT $2) t"
        )
    };
}

/// Those in which `$column` is `$value`.
macro_rules! rows_with {
    ($next:literal, $bound:literal, $dir:literal, $table:literal, $condition:literal,
     $column:literal, $value:literal) => {
        concat!(
            "(SELECT * FROM ",
            $table,
            " WHERE ",
            $condition,
            "
                  AND (",
            $column,
            ", id) ",
            $next,
            " (",
            $value,
            ", $1) AND ",
            $column,
            " ",
            $bound,
            " ",
            $value,
            "
              ORDER BY ",
            $column,
            " ",
            $dir,
            ", id ",
            $dir,
            " LIMIT $2) t"
        )
    };
}

/// `all` rows with this condition, those `with` the value `$3` in a column, or those for
/// `which` an expression is true. An index has to begin with the column or the expression.
macro_rules! source {
    ($next:literal, $bound:literal, $dir:literal, $table:literal, (all $condition:literal)) => {
        rows!($next, $dir, $table, $condition)
    };
    ($next:literal, $bound:literal, $dir:literal, $table:literal,
     (with $column:literal, $condition:literal)) => {
        rows_with!($next, $bound, $dir, $table, $condition, $column, "$3")
    };
    ($next:literal, $bound:literal, $dir:literal, $table:literal,
     (which $expression:literal, $condition:literal)) => {
        rows_with!($next, $bound, $dir, $table, $condition, $expression, "true")
    };
}

mod definitions;

pub use definitions::*;

/// Which user tasks.
///
/// No `Debug`: the assignee can be personal data.
#[derive(Clone)]
pub enum UserTaskFilter {
    All,
    Instance(Uuid),
    Assignee(String),
    /// Neither an assignee nor candidates.
    Unassigned,
}

/// `$4` is the most memory for the candidates of all tasks. Each one takes about 64 bytes
/// besides its text. Behind that, a task has no candidates and does not `fit`. Nor does the
/// row `$2`: it only tells that there are more, so nobody reads its candidates, not even
/// their size.
macro_rules! user_tasks {
    ($next:literal, $bound:literal, $dir:literal, $first:literal, $source:tt) => {
        concat!(
            "SELECT t.id, t.process_instance_id, t.element_id, t.name, t.definition_id, d.key,
                    d.version, d.deployment_id, t.assignee, t.priority, t.due_at, t.follow_up_at, t.form_key,
                    t.form_ref, t.form_binding, t.form_version, t.form_version_tag, t.not_set,
                    t.created_at, t.fits,
                    CASE WHEN t.fits OR t.n = 1 THEN t.candidate_users ELSE '{}' END
                        AS candidate_users,
                    CASE WHEN t.fits OR t.n = 1 THEN t.candidate_groups ELSE '{}' END
                        AS candidate_groups
             FROM (SELECT t.*, t.n < $2 AND
                          sum(CASE WHEN t.n < $2 THEN
                                  octet_length(array_to_string(t.candidate_users, ''))
                                  + octet_length(array_to_string(t.candidate_groups, ''))
                                  + 64 * (cardinality(t.candidate_users)
                                          + cardinality(t.candidate_groups))
                              END) OVER (ORDER BY t.id ", $dir, ") <= coalesce($4::bigint, 0)
                              AS fits
                   FROM (SELECT t.*, row_number() OVER (ORDER BY t.id ", $dir, ") AS n
                         FROM ", source!($next, $bound, $dir, "user_task", $source), ") t) t ",
            definition_of_row!(),
            " ORDER BY t.id ", $dir
        )
    };
}

#[doc(hidden)]
pub const USER_TASKS: BothOrders = both_orders!(user_tasks, (all "true"));
#[doc(hidden)]
pub const USER_TASKS_OF_INSTANCE: BothOrders =
    both_orders!(user_tasks, (with "process_instance_id", "true"));
#[doc(hidden)]
pub const USER_TASKS_OF_ASSIGNEE: BothOrders = both_orders!(user_tasks, (with "assignee", "true"));
#[doc(hidden)]
pub const UNASSIGNED: BothOrders = both_orders!(
    user_tasks,
    (which "(assignee IS NULL)",
     "assignee IS NULL AND candidate_users = '{}' AND candidate_groups = '{}'")
);

/// A page of user tasks. It ends before their candidates take more than `max_candidates`
/// bytes of memory together, but always has one task if there is any.
pub async fn user_tasks(
    connection: &mut PgConnection,
    filter: &UserTaskFilter,
    range: Range,
    max_candidates: i64,
) -> Result<Page<(Uuid, UserTask)>, sqlx::Error> {
    let query = match filter {
        UserTaskFilter::All => query(&USER_TASKS, range).bind(None::<Uuid>),
        UserTaskFilter::Unassigned => query(&UNASSIGNED, range).bind(None::<Uuid>),
        UserTaskFilter::Instance(id) => query(&USER_TASKS_OF_INSTANCE, range).bind(id),
        UserTaskFilter::Assignee(user) => query(&USER_TASKS_OF_ASSIGNEE, range).bind(user),
    };
    let rows = query.bind(max_candidates).fetch_all(connection).await?;
    let fits = |row: &PgRow| Ok(row.try_get::<Option<bool>, _>("fits")?.unwrap_or(true));
    Page::read(&rows, range.limit, fits, |row| {
        Ok((row.try_get("id")?, UserTask::read(row)?))
    })
}

/// Which external tasks.
///
/// No `Debug`: a topic can come from a variable.
#[derive(Clone)]
pub enum ExternalTaskFilter {
    All,
    Instance(Uuid),
    /// Those without retries.
    Failed,
    FailedOfInstance(Uuid),
    FailedOfTopic(String),
}

/// An external task that waits.
///
/// No `Debug`: the business key and the error can be personal data.
pub struct ExternalTask {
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
    pub worker: Option<String>,
    pub lock_expires_at: Option<Timestamp>,
    pub error_message: Option<String>,
    pub not_set: Vec<String>,
    pub created_at: Timestamp,
}

macro_rules! external_tasks {
    ($next:literal, $bound:literal, $dir:literal, $first:literal, $source:tt) => {
        concat!(
            "SELECT t.id, t.process_instance_id, t.topic, t.element_id, t.definition_id, d.key,
                    d.version, t.business_key, t.priority, t.retries, t.worker_id,
                    t.lock_expires_at, t.error_message, t.not_set, t.created_at
             FROM ",
            source!($next, $bound, $dir, "external_task", $source),
            " ",
            definition_of_row!(),
            " ORDER BY t.id ",
            $dir
        )
    };
}

#[doc(hidden)]
pub const EXTERNAL_TASKS: BothOrders = both_orders!(external_tasks, (all "true"));
#[doc(hidden)]
pub const EXTERNAL_TASKS_OF_INSTANCE: BothOrders =
    both_orders!(external_tasks, (with "process_instance_id", "true"));
#[doc(hidden)]
pub const FAILED_TASKS: BothOrders = both_orders!(external_tasks, (all "retries <= 0"));
#[doc(hidden)]
pub const FAILED_TASKS_OF_INSTANCE: BothOrders =
    both_orders!(external_tasks, (with "process_instance_id", "retries <= 0"));
#[doc(hidden)]
pub const FAILED_TASKS_OF_TOPIC: BothOrders =
    both_orders!(external_tasks, (with "topic", "retries <= 0"));

/// A page of external tasks.
pub async fn external_tasks(
    connection: &mut PgConnection,
    filter: &ExternalTaskFilter,
    range: Range,
) -> Result<Page<ExternalTask>, sqlx::Error> {
    let query = match filter {
        ExternalTaskFilter::All => query(&EXTERNAL_TASKS, range),
        ExternalTaskFilter::Failed => query(&FAILED_TASKS, range),
        ExternalTaskFilter::Instance(id) => query(&EXTERNAL_TASKS_OF_INSTANCE, range).bind(id),
        ExternalTaskFilter::FailedOfInstance(id) => {
            query(&FAILED_TASKS_OF_INSTANCE, range).bind(id)
        }
        ExternalTaskFilter::FailedOfTopic(topic) => {
            query(&FAILED_TASKS_OF_TOPIC, range).bind(topic)
        }
    };
    let rows = query.fetch_all(connection).await?;
    Page::read(
        &rows,
        range.limit,
        |_| Ok(true),
        |row| {
            Ok(ExternalTask {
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
                worker: row.try_get("worker_id")?,
                lock_expires_at: optional_time(row, "lock_expires_at")?,
                error_message: row.try_get("error_message")?,
                not_set: row.try_get("not_set")?,
                created_at: time(row.try_get("created_at")?),
            })
        },
    )
}

/// Which jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobFilter {
    All,
    Instance(Uuid),
    /// Those without attempts.
    Failed,
    FailedOfInstance(Uuid),
}

/// A job with what it belongs to. Jobs of later versions can lack an instance.
pub struct ListedJob {
    pub id: Uuid,
    pub instance: Option<Uuid>,
    /// With key and version.
    pub definition: Option<(Uuid, String, i32)>,
    pub element: Option<String>,
    pub job: Job,
    pub created_at: Timestamp,
}

macro_rules! jobs {
    ($next:literal, $bound:literal, $dir:literal, $first:literal, $source:tt) => {
        concat!(
            "SELECT t.id, CASE WHEN t.kind <> 'timer_start' THEN t.process_instance_id
                    END AS process_instance_id, t.definition_id, d.key, d.version,
                    coalesce(e.element_id, CASE WHEN t.kind = 'timer_start'
                        THEN t.payload ->> 'element' END) AS element_id,
                    t.kind AS job_kind, t.planned_at, t.retries, t.priority, t.due_at,
                    t.lock_expires_at IS NOT NULL AS is_leased, t.error_code, t.last_error,
                    t.created_at
             FROM ",
            source!($next, $bound, $dir, "job", $source),
            " ",
            definition_of_row!(),
            " LEFT JOIN LATERAL (SELECT e.element_id FROM element_instance e
                  WHERE e.id = t.element_instance_id LIMIT 1) e ON true
             ORDER BY t.id ",
            $dir
        )
    };
}

#[doc(hidden)]
pub const JOBS: BothOrders = both_orders!(jobs, (all "true"));
#[doc(hidden)]
pub const JOBS_OF_INSTANCE: BothOrders = both_orders!(jobs, (with "process_instance_id", "true"));
#[doc(hidden)]
pub const FAILED_JOBS: BothOrders = both_orders!(jobs, (all "retries <= 0"));
#[doc(hidden)]
pub const FAILED_JOBS_OF_INSTANCE: BothOrders =
    both_orders!(jobs, (with "process_instance_id", "retries <= 0"));

/// A page of jobs.
pub async fn jobs(
    connection: &mut PgConnection,
    filter: JobFilter,
    range: Range,
) -> Result<Page<ListedJob>, sqlx::Error> {
    let query = match filter {
        JobFilter::All => query(&JOBS, range),
        JobFilter::Failed => query(&FAILED_JOBS, range),
        JobFilter::Instance(id) => query(&JOBS_OF_INSTANCE, range).bind(id),
        JobFilter::FailedOfInstance(id) => query(&FAILED_JOBS_OF_INSTANCE, range).bind(id),
    };
    let rows = query.fetch_all(connection).await?;
    Page::read(
        &rows,
        range.limit,
        |_| Ok(true),
        |row| {
            let definition = match (row.try_get("definition_id")?, row.try_get("key")?) {
                (Some(id), Some(key)) => Some((id, key, row.try_get("version")?)),
                _ => None,
            };
            Ok(ListedJob {
                id: row.try_get("id")?,
                instance: row.try_get("process_instance_id")?,
                definition,
                element: row.try_get("element_id")?,
                job: job(row)?.ok_or(sqlx::Error::RowNotFound)?,
                created_at: time(row.try_get("created_at")?),
            })
        },
    )
}
