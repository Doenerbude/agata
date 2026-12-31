//! The rows of one process instance: locking, loading and writing them.
//!
//! One function for each statement. A command locks the instance, loads it in a
//! **new** statement, and writes all changes with one more (ADR-0064): a single
//! statement that waits for the lock and joins other rows can return the new
//! instance with old rows.
//!
//! The functions need a transaction that the caller has begun: without one, a
//! lock ends with its statement.
//!
//! The types here are those of the tables. What they mean, and whether loaded
//! rows make sense, is up to the engine.

use std::future::poll_fn;
use std::time::Duration;

use jiff::Timestamp;
use sqlx::postgres::{PgConnection, PgRow};
use sqlx::types::{Json, Uuid};
use sqlx::{FromRow, Row};

use crate::{StoreError, timestamptz};

/// What the lock on an instance returns.
///
/// No `Debug`: the business key can be personal data.
#[derive(Clone, FromRow)]
pub struct LockedRow {
    pub id: Uuid,
    pub definition_id: Uuid,
    pub business_key: Option<String>,
    pub variables_size: i64,
    pub variables_json_size: i64,
    /// The format of the instance (ADR-0084): only a node that knows it may go on. `None`
    /// if the definition is missing.
    pub format: Option<i16>,
}

/// How a command names its instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Instance(Uuid),
    /// The instance that an external task belongs to.
    ExternalTask(Uuid),
    /// The instance that a user task belongs to.
    UserTask(Uuid),
    /// The instance that a job belongs to.
    Job(Uuid),
    /// The instance of whatever waits for a message.
    Subscription(Uuid),
}

/// The columns of [`LockedRow`]. A task or job never moves to another instance, so it
/// does not matter that the inner `SELECT` runs before the lock is there.
macro_rules! lock_where {
    ($id:literal) => {
        concat!(
            "SELECT id, definition_id, business_key, variables_size, variables_json_size,
                 greatest(required_format, (SELECT d.compiled_format FROM process_definition d
                     WHERE d.id = process_instance.definition_id)) AS format
             FROM process_instance WHERE id = ",
            $id,
            " FOR UPDATE SKIP LOCKED"
        )
    };
}

/// Locks an instance until the end of the transaction. `None` if there is no such
/// instance or task, or if another transaction has locked it: this never waits.
/// [`find`] tells which.
pub async fn lock(
    connection: &mut PgConnection,
    target: Target,
) -> Result<Option<LockedRow>, sqlx::Error> {
    let (statement, id) = match target {
        Target::Instance(id) => (lock_where!("$1"), id),
        Target::ExternalTask(id) => (
            lock_where!("(SELECT process_instance_id FROM external_task WHERE id = $1)"),
            id,
        ),
        Target::UserTask(id) => (
            lock_where!("(SELECT process_instance_id FROM user_task WHERE id = $1)"),
            id,
        ),
        Target::Job(id) => (
            lock_where!("(SELECT process_instance_id FROM job WHERE id = $1)"),
            id,
        ),
        Target::Subscription(id) => (
            lock_where!("(SELECT process_instance_id FROM event_subscription WHERE id = $1)"),
            id,
        ),
    };
    sqlx::query_as(statement)
        .bind(id)
        .fetch_optional(connection)
        .await
}

/// The ID of the instance, locked or not, if there is such an instance or task.
pub async fn find(
    connection: &mut PgConnection,
    target: Target,
) -> Result<Option<Uuid>, sqlx::Error> {
    let (statement, id) = match target {
        Target::Instance(id) => ("SELECT id FROM process_instance WHERE id = $1", id),
        Target::ExternalTask(id) => (
            "SELECT process_instance_id FROM external_task WHERE id = $1",
            id,
        ),
        Target::UserTask(id) => (
            "SELECT process_instance_id FROM user_task WHERE id = $1",
            id,
        ),
        // The row of a start event has no instance.
        Target::Subscription(id) => (
            "SELECT id FROM process_instance
             WHERE id = (SELECT process_instance_id FROM event_subscription WHERE id = $1)",
            id,
        ),
        // No foreign key says that the instance of a job exists.
        Target::Job(id) => (
            "SELECT id FROM process_instance
             WHERE id = (SELECT process_instance_id FROM job WHERE id = $1)",
            id,
        ),
    };
    sqlx::query_scalar(statement)
        .bind(id)
        .fetch_optional(connection)
        .await
}

/// One row of [`load`].
pub enum LoadedRow<'r> {
    Element(LoadedElement),
    Variable(LoadedVariable<'r>),
}

pub struct LoadedElement {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    pub attached_to: Option<Uuid>,
    pub element: String,
    pub element_type: String,
    pub kind: String,
    pub flow: Option<String>,
    /// In the order of arrival. An entry is `None` only if the row is damaged.
    pub arrivals: Option<Vec<Option<String>>>,
}

pub struct LoadedVariable<'r> {
    pub scope: Uuid,
    pub name: String,
    pub kind: String,
    /// The text of the `jsonb`; `None` only if the row is damaged.
    pub value: Option<&'r str>,
}

/// Passes the elements of an instance to `each`, and then its variables if they
/// are wanted. Only one row at a time is in memory. The first error ends it, and
/// the rows after it are not kept.
pub async fn load<E: From<sqlx::Error>>(
    connection: &mut PgConnection,
    instance: Uuid,
    with_variables: bool,
    mut each: impl FnMut(LoadedRow<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let mut rows = sqlx::query(
        "SELECT false AS is_variable, id, parent_id, element_id AS name, element_type AS type,
                kind, flow_id, join_arrivals, attached_to, NULL AS value
         FROM element_instance WHERE process_instance_id = $1
         UNION ALL
         SELECT true, scope_id, NULL, name, type, NULL, NULL, NULL, NULL, value::text
         FROM variable WHERE process_instance_id = $1 AND $2",
    )
    .bind(instance)
    .bind(with_variables)
    .fetch(connection);
    while let Some(row) = poll_fn(|context| rows.as_mut().poll_next(context)).await {
        each(loaded(&row?)?)?;
    }
    Ok(())
}

fn loaded(row: &PgRow) -> Result<LoadedRow<'_>, sqlx::Error> {
    Ok(if row.try_get("is_variable")? {
        LoadedRow::Variable(LoadedVariable {
            scope: row.try_get("id")?,
            name: row.try_get("name")?,
            kind: row.try_get("type")?,
            value: row.try_get("value")?,
        })
    } else {
        LoadedRow::Element(LoadedElement {
            id: row.try_get("id")?,
            parent: row.try_get("parent_id")?,
            attached_to: row.try_get("attached_to")?,
            element: row.try_get("name")?,
            element_type: row.try_get("type")?,
            kind: row.try_get("kind")?,
            flow: row.try_get("flow_id")?,
            // One dimension that starts at 1, or no path fits.
            arrivals: match row.try_get("join_arrivals") {
                Err(sqlx::Error::ColumnDecode { .. }) => Some(vec![None]),
                arrivals => arrivals?,
            },
        })
    })
}

/// What a command changes in an instance that runs afterwards. No row may be in
/// two of the lists for its table.
pub struct Write<'a> {
    pub instance: Uuid,
    /// Whether the instance has no row yet.
    pub is_new: bool,
    pub definition: Uuid,
    pub definition_key: &'a str,
    pub business_key: Option<&'a str>,
    /// Only for a new instance.
    pub start_user: Option<&'a str>,
    pub stuck: bool,
    /// Of all variables that the instance has now.
    pub variables_size: i64,
    pub variables_json_size: i64,
    /// The time of the command.
    pub at: Timestamp,
    pub new_elements: Vec<Element<'a>>,
    pub changed_elements: Vec<Element<'a>>,
    pub deleted_elements: Vec<Uuid>,
    pub new_external_tasks: Vec<ExternalTask<'a>>,
    pub deleted_external_tasks: Vec<Uuid>,
    pub new_user_tasks: Vec<UserTask<'a>>,
    pub deleted_user_tasks: Vec<Uuid>,
    pub new_jobs: Vec<Job<'a>>,
    pub deleted_jobs: Vec<Uuid>,
    pub new_subscriptions: Vec<Subscription<'a>>,
    pub deleted_subscriptions: Vec<Uuid>,
    /// Each with the ID of its row.
    pub new_variables: Vec<(Uuid, Variable<'a>)>,
    pub changed_variables: Vec<Variable<'a>>,
    /// By scope and name.
    pub deleted_variables: Vec<(Uuid, &'a str)>,
    pub history: Steps<'a>,
}

/// What the elements of an instance have done in a command (ADR-0070).
#[derive(Default)]
pub struct Steps<'a> {
    /// Those that have started, also if they have ended since.
    pub started: Vec<Step<'a>>,
    /// Those that have started in an earlier command, and have ended now.
    pub completed: Vec<Uuid>,
    /// As `completed`, for those that were canceled. [`end`] does not need them:
    /// whatever waits then and is not completed is canceled.
    pub canceled: Vec<Uuid>,
}

pub struct Step<'a> {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    pub element: &'a str,
    pub element_type: &'static str,
    /// `active`, or how it has ended.
    pub state: &'static str,
}

/// The state of an element or an instance in the history that has not ended.
pub const ACTIVE: &str = "active";
pub const COMPLETED: &str = "completed";
/// Only of an element.
pub const CANCELED: &str = "canceled";
/// Only of an instance: it was canceled from outside.
pub const TERMINATED: &str = "terminated";

pub struct Element<'a> {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    /// The activity of a boundary event.
    pub attached_to: Option<Uuid>,
    /// Whether other elements can be in it or attached to it. For one where this is
    /// false, the database refuses them. It counts only for new rows: a stored one keeps
    /// what it has.
    pub is_outer: bool,
    pub element: &'a str,
    pub element_type: &'static str,
    pub kind: &'static str,
    pub flow: Option<&'a str>,
    pub arrivals: Option<Vec<&'a str>>,
}

pub struct ExternalTask<'a> {
    pub id: Uuid,
    pub element: &'a str,
    pub topic: &'a str,
    pub priority: i32,
    pub not_set: Vec<&'static str>,
}

#[derive(Default)]
pub struct UserTask<'a> {
    pub id: Uuid,
    pub element: &'a str,
    /// Only one that differs from the model, see [`crate::read::UserTask::name`].
    pub name: Option<&'a str>,
    pub assignee: Option<&'a str>,
    pub candidate_users: &'a [String],
    pub candidate_groups: &'a [String],
    pub due_at: Option<Timestamp>,
    pub follow_up_at: Option<Timestamp>,
    pub priority: i32,
    pub form_key: Option<&'a str>,
    pub form_ref: Option<&'a str>,
    pub form_binding: Option<&'static str>,
    pub form_version: Option<i32>,
    pub form_version_tag: Option<&'a str>,
    pub not_set: Vec<&'static str>,
}

/// A new job.
pub struct Job<'a> {
    /// Also of the element instance that is the async boundary or waits for the timer.
    pub id: Uuid,
    /// [`ASYNC_JOB`] or [`TIMER_JOB`].
    pub kind: &'static str,
    /// When a timer fires. A job without this time, or with one in the past, is due at
    /// once, by the clock of the database.
    pub planned_at: Option<Timestamp>,
    /// The job is not due before this is over, by the same clock.
    pub pause: Duration,
    pub retries: i32,
    pub retry_policy: &'a str,
    /// A higher one runs first (ADR-0075).
    pub priority: i32,
    /// The cycle of a timer that fires again, and the time from which it counts.
    pub repeat: Option<(&'a str, Timestamp)>,
}

/// What waits for a message (ADR-0078).
pub struct Subscription<'a> {
    /// Also of the element instance that waits.
    pub id: Uuid,
    pub element: &'a str,
    pub name: &'a str,
}

/// The kind of a [`Job`] that goes on behind an async boundary.
pub const ASYNC_JOB: &str = "async";
/// The kind of a [`Job`] that fires a timer.
pub const TIMER_JOB: &str = "timer";
/// The kind of a job that starts an instance at a time; see [`schedule`](crate::schedule).
pub const TIMER_START_JOB: &str = "timer_start";

pub struct Variable<'a> {
    pub scope: Uuid,
    pub name: &'a str,
    pub kind: &'static str,
    /// The text of the `jsonb`.
    pub value: String,
    pub size: i64,
    pub json_size: i64,
}

/// A `text[]` from a `jsonb` array. `UNNEST` flattens arrays of arrays, so lists
/// come in as `jsonb`, one for each row.
macro_rules! texts {
    ($json:literal) => {
        concat!(
            "ARRAY(SELECT t.item FROM jsonb_array_elements_text(",
            $json,
            ") WITH ORDINALITY AS t (item, place) ORDER BY t.place)"
        )
    };
}

/// Adds the elements that have started to the history.
macro_rules! history_of_started {
    ($first:literal, $second:literal, $third:literal, $fourth:literal, $fifth:literal, $at:literal) => {
        concat!(
            ", hist_started AS (
        INSERT INTO hist_element_instance
            (id, process_instance_id, root_instance_id, parent_id, element_id, element_type, state,
             started_at, ended_at)
        SELECT n.id, $1, $1, n.parent_id, n.element_id, n.element_type, n.state, ",
            $at,
            ", CASE WHEN n.state <> 'active' THEN ",
            $at,
            " END
        FROM UNNEST(",
            $first,
            "::uuid[], ",
            $second,
            "::uuid[], ",
            $third,
            "::text[], ",
            $fourth,
            "::text[], ",
            $fifth,
            "::text[])
            AS n (id, parent_id, element_id, element_type, state)
    )"
        )
    };
}

/// The format of the instance, for its new jobs and tasks (ADR-0084 point 4).
macro_rules! format_of_instance {
    () => {
        "greatest((SELECT compiled_format FROM process_definition WHERE id = $3),
                   (SELECT required_format FROM process_instance WHERE id = $1))"
    };
}

/// `$sql` if the flag of its part is `true`, otherwise nothing.
macro_rules! only_if {
    (true, $($sql:expr),+) => { concat!($($sql),+) };
    (false, $($sql:expr),+) => { "" };
}

/// As [`only_if`], but for the opposite flag.
macro_rules! only_if_not {
    (true, $($sql:expr),+) => { "" };
    (false, $($sql:expr),+) => { concat!($($sql),+) };
}

/// The statement that writes a command, in the shape that the flags name: whether
/// the instance is new, and whether external tasks, user tasks, jobs and variables
/// change. Subscriptions count as jobs, because few commands have either, and one more flag
/// would double the statements. PostgreSQL sets up every part of a statement, also one without rows,
/// so the parts that a command does not need are left out. A new instance has no
/// rows to change or delete.
///
/// Every shape has the same parameters with the same numbers. `sqlx` sends their
/// types, so PostgreSQL accepts those that a shape does not use. No shape reads `$2`
/// (`is_new`) any more; it keeps the numbers of the others. Only literals are joined
/// here (ADR-0003).
///
/// Every part sees the rows as they were before the statement, and the parts have
/// no fixed order. So no row may be in two of them. Foreign keys are checked when
/// all parts are done: an element cannot go without everything in it and attached to it.
///
/// The history of an instance that exists is no reason to fail: a row of it that is
/// missing is only counted. `removal_time IS NULL` keeps its updates in the open
/// partition (ADR-0070), and `ended_at IS NULL` lets them use its small index.
///
/// Rows are found by their own key, and the instance is only a check. In
/// `coalesce`, no index can serve it, and PostgreSQL does not estimate that one
/// row passes. Otherwise a plan for instances of usual size compares each row of
/// a large one with the whole list of changes.
macro_rules! write_statement {
    ($new:tt, $external_tasks:tt, $user_tasks:tt, $jobs:tt, $variables:tt) => {
        concat!(
            "WITH ",
            only_if!($new, "instance AS (
        INSERT INTO process_instance
            (id, definition_id, business_key, root_instance_id, state, start_user, started_at,
             stuck, variables_size, variables_json_size)
        VALUES ($1, $3, $5, $1, 'active', $6, $10, $7, $8, $9)
        RETURNING 1
    )"),
            only_if_not!($new, "instance AS (
        UPDATE process_instance
        SET revision = revision + 1, stuck = $7, variables_size = $8, variables_json_size = $9
        WHERE id = $1
        RETURNING 1
    )"),
            ", new_elements AS (
        INSERT INTO element_instance
            (id, process_instance_id, parent_id, attached_to, outer_key, element_id,
             element_type, kind, flow_id, join_arrivals, started_at)
        SELECT n.id, $1, n.parent_id, n.attached_to, CASE WHEN n.is_outer THEN n.id END,
               n.element_id, n.element_type, n.kind, n.flow_id,
               CASE WHEN n.arrivals IS NOT NULL THEN ",
    texts!("n.arrivals"),
    " END, $10
        FROM UNNEST($11::uuid[], $12::uuid[], $13::text[], $14::text[], $15::text[], $16::text[],
                    $17::jsonb[], $75::uuid[], $76::boolean[])
            AS n (id, parent_id, element_id, element_type, kind, flow_id, arrivals, attached_to,
                  is_outer)
    )",
            only_if_not!($new, ", changed_elements AS (
        UPDATE element_instance e
        SET kind = n.kind, flow_id = n.flow_id,
            join_arrivals = CASE WHEN n.arrivals IS NOT NULL THEN ",
    texts!("n.arrivals"),
    " END
        FROM UNNEST($18::uuid[], $19::text[], $20::text[], $21::jsonb[])
            AS n (id, kind, flow_id, arrivals)
        WHERE e.id = n.id AND coalesce(e.process_instance_id = $1, false)
        RETURNING 1
    ), deleted_elements AS (
        DELETE FROM element_instance
        WHERE id = ANY($22) AND coalesce(process_instance_id = $1, false)
        RETURNING 1
    )"),
            only_if!($external_tasks, ", new_external_tasks AS (
        INSERT INTO external_task
            (id, topic, process_instance_id, element_id, definition_id, definition_key,
             business_key, priority, not_set, created_at, compiled_format)
        SELECT n.id, n.topic, $1, n.element_id, $3, $4, $5, n.priority, ",
    texts!("n.not_set"),
    ", $10, ",
    format_of_instance!(),
    "
        FROM UNNEST($23::uuid[], $24::text[], $25::text[], $26::integer[], $27::jsonb[])
            AS n (id, element_id, topic, priority, not_set)
    )"),
            only_if!($external_tasks, only_if_not!($new, ", deleted_external_tasks AS (
        DELETE FROM external_task WHERE id = ANY($28) AND coalesce(process_instance_id = $1, false)
        RETURNING 1
    )")),
            only_if!($user_tasks, ", new_user_tasks AS (
        INSERT INTO user_task
            (id, process_instance_id, element_id, definition_id, assignee, candidate_users,
             candidate_groups, due_at, follow_up_at, priority, form_key, form_ref, form_binding,
             form_version, form_version_tag, not_set, created_at, name)
        SELECT n.id, $1, n.element_id, $3, n.assignee, ",
    texts!("n.users"),
    ", ",
    texts!("n.groups"),
    ", n.due_at, n.follow_up_at, n.priority, n.form_key, n.form_ref, n.form_binding,
               n.form_version, n.form_version_tag, ",
    texts!("n.not_set"),
    ", $10, n.name
        FROM UNNEST($29::uuid[], $30::text[], $31::text[], $32::jsonb[], $33::jsonb[],
                    $34::timestamptz[], $35::timestamptz[], $36::integer[], $37::text[],
                    $38::text[], $39::text[], $40::integer[], $41::text[], $42::jsonb[],
                    $70::text[])
            AS n (id, element_id, assignee, users, groups, due_at, follow_up_at, priority,
                  form_key, form_ref, form_binding, form_version, form_version_tag, not_set,
                  name)
    )"),
            only_if!($user_tasks, only_if_not!($new, ", deleted_user_tasks AS (
        DELETE FROM user_task WHERE id = ANY($43) AND coalesce(process_instance_id = $1, false)
        RETURNING 1
    )")),
            only_if!($jobs, ", new_jobs AS (
        INSERT INTO job
            (id, kind, process_instance_id, element_instance_id, definition_id, compiled_format,
             retries, retry_policy, priority, created_at, planned_at, due_at, repeat, repeat_from)
        SELECT n.id, n.kind, $1, n.id, $3, ",
    format_of_instance!(),
    ", n.retries, n.retry_policy, n.priority, $10, n.planned_at,
            greatest(n.planned_at, now() + n.pause * interval '1 millisecond'), n.repeat,
            n.repeat_from
        FROM UNNEST($66::uuid[], $67::integer[], $68::text[], $71::integer[], $72::text[],
                    $73::timestamptz[], $74::bigint[], $77::text[], $78::timestamptz[])
            AS n (id, retries, retry_policy, priority, kind, planned_at, pause, repeat,
                  repeat_from)
    ), new_subscriptions AS (
        INSERT INTO event_subscription
            (id, kind, name, process_instance_id, element_instance_id, element_id, definition_id,
             created_at)
        SELECT n.id, 'message', n.name, $1, n.id, n.element_id, $3, $10
        FROM UNNEST($79::uuid[], $80::text[], $81::text[]) AS n (id, element_id, name)
    )"),
            only_if!($jobs, only_if_not!($new, ", deleted_jobs AS (
        DELETE FROM job WHERE id = ANY($69) AND coalesce(process_instance_id = $1, false)
        RETURNING 1
    ), deleted_subscriptions AS (
        DELETE FROM event_subscription
        WHERE id = ANY($82) AND coalesce(process_instance_id = $1, false)
        RETURNING 1
    )")),
            only_if!($variables, ", new_variables AS (
        INSERT INTO variable
            (id, process_instance_id, scope_id, name, type, value, size, json_size, updated_at)
        SELECT n.id, $1, n.scope_id, n.name, n.type, n.value::jsonb, n.size, n.json_size, $10
        FROM UNNEST($44::uuid[], $45::uuid[], $46::text[], $47::text[], $48::text[],
                    $49::bigint[], $50::bigint[])
            AS n (id, scope_id, name, type, value, size, json_size)
    )"),
            only_if!($variables, only_if_not!($new, ", changed_variables AS (
        UPDATE variable v
        SET type = n.type, value = n.value::jsonb, size = n.size, json_size = n.json_size,
            revision = v.revision + 1, updated_at = $10
        FROM UNNEST($51::uuid[], $52::text[], $53::text[], $54::text[], $55::bigint[],
                    $56::bigint[])
            AS n (scope_id, name, type, value, size, json_size)
        WHERE v.scope_id = n.scope_id AND v.name = n.name
            AND coalesce(v.process_instance_id = $1, false)
        RETURNING 1
    ), deleted_variables AS (
        DELETE FROM variable v
        USING UNNEST($57::uuid[], $58::text[]) AS n (scope_id, name)
        WHERE v.scope_id = n.scope_id AND v.name = n.name
            AND coalesce(v.process_instance_id = $1, false)
        RETURNING 1
    )")),
            only_if!($new, ", hist_instance AS (
        INSERT INTO hist_process_instance
            (id, definition_id, definition_key, definition_version, business_key,
             root_instance_id, state, start_user, started_at)
        SELECT $1, $3, $4, version, $5, $1, 'active', $6, $10
        FROM process_definition WHERE id = $3
        RETURNING 1
    )"),
            history_of_started!("$59", "$60", "$61", "$62", "$63", "$10"),
            only_if_not!($new, ", hist_ended AS (
        UPDATE hist_element_instance
        SET state = CASE WHEN id IN (SELECT unnest($65::uuid[])) THEN 'canceled'
                ELSE 'completed' END,
            ended_at = $10
        WHERE id = ANY($64) AND coalesce(process_instance_id = $1, false)
            AND ended_at IS NULL AND removal_time IS NULL
        RETURNING 1
    )"),
            "
    SELECT (SELECT count(*) FROM instance)",
            only_if_not!($new, "
         + (SELECT count(*) FROM changed_elements) + (SELECT count(*) FROM deleted_elements)"),
            only_if!($external_tasks, only_if_not!($new, "
         + (SELECT count(*) FROM deleted_external_tasks)")),
            only_if!($user_tasks, only_if_not!($new, "
         + (SELECT count(*) FROM deleted_user_tasks)")),
            only_if!($jobs, only_if_not!($new, "
         + (SELECT count(*) FROM deleted_jobs) + (SELECT count(*) FROM deleted_subscriptions)")),
            only_if!($variables, only_if_not!($new, "
         + (SELECT count(*) FROM changed_variables) + (SELECT count(*) FROM deleted_variables)")),
            only_if!($new, "
         + (SELECT count(*) FROM hist_instance), 0::bigint"),
            only_if_not!($new, ", (SELECT count(*) FROM hist_ended)"),
        )
    };
}

/// Which parts the statement of a command has.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub is_new: bool,
    pub external_tasks: bool,
    pub user_tasks: bool,
    /// Also subscriptions.
    pub jobs: bool,
    pub variables: bool,
}

impl Shape {
    /// The smallest shape with every part that has rows. A new instance with rows
    /// to change or delete has no part for them; [`write`] reports them as missing.
    #[must_use]
    pub fn of(write: &Write<'_>) -> Self {
        // Every field, so that none can be forgotten.
        let Write {
            instance: _,
            is_new,
            definition: _,
            definition_key: _,
            business_key: _,
            start_user: _,
            stuck: _,
            variables_size: _,
            variables_json_size: _,
            at: _,
            // Every shape has the elements and their history.
            new_elements: _,
            changed_elements: _,
            deleted_elements: _,
            new_external_tasks,
            deleted_external_tasks,
            new_user_tasks,
            deleted_user_tasks,
            new_jobs,
            deleted_jobs,
            new_subscriptions,
            deleted_subscriptions,
            new_variables,
            changed_variables,
            deleted_variables,
            history: _,
        } = write;
        Self {
            is_new: *is_new,
            external_tasks: !new_external_tasks.is_empty() || !deleted_external_tasks.is_empty(),
            user_tasks: !new_user_tasks.is_empty() || !deleted_user_tasks.is_empty(),
            jobs: !new_jobs.is_empty()
                || !deleted_jobs.is_empty()
                || !new_subscriptions.is_empty()
                || !deleted_subscriptions.is_empty(),
            variables: !new_variables.is_empty()
                || !changed_variables.is_empty()
                || !deleted_variables.is_empty(),
        }
    }

    /// Its statement. The flags of each line are the pattern and also choose the
    /// SQL, so they cannot disagree.
    #[must_use]
    pub fn statement(self) -> &'static str {
        macro_rules! statements {
            ($(($new:tt, $external_tasks:tt, $user_tasks:tt, $jobs:tt, $variables:tt))+) => {
                match (self.is_new, self.external_tasks, self.user_tasks, self.jobs, self.variables) {
                    $(($new, $external_tasks, $user_tasks, $jobs, $variables) => {
                        write_statement!($new, $external_tasks, $user_tasks, $jobs, $variables)
                    })+
                }
            };
        }
        statements! {
            (true, true, true, true, true)
            (true, true, true, true, false)
            (true, true, true, false, true)
            (true, true, true, false, false)
            (true, true, false, true, true)
            (true, true, false, true, false)
            (true, true, false, false, true)
            (true, true, false, false, false)
            (true, false, true, true, true)
            (true, false, true, true, false)
            (true, false, true, false, true)
            (true, false, true, false, false)
            (true, false, false, true, true)
            (true, false, false, true, false)
            (true, false, false, false, true)
            (true, false, false, false, false)
            (false, true, true, true, true)
            (false, true, true, true, false)
            (false, true, true, false, true)
            (false, true, true, false, false)
            (false, true, false, true, true)
            (false, true, false, true, false)
            (false, true, false, false, true)
            (false, true, false, false, false)
            (false, false, true, true, true)
            (false, false, true, true, false)
            (false, false, true, false, true)
            (false, false, true, false, false)
            (false, false, false, true, true)
            (false, false, false, true, false)
            (false, false, false, false, true)
            (false, false, false, false, false)
        }
    }
}

/// Writes all changes of a command with one statement, in the [`Shape`] that has
/// the parts it needs. Returns how many rows of the history are missing that it
/// should have changed.
///
/// # Errors
///
/// Besides those of the database, [`StoreError::RowsMissing`] if a row to change
/// or delete does not exist, or the definition of a new instance. The caller must
/// roll back then.
pub async fn write(connection: &mut PgConnection, write: &Write<'_>) -> Result<usize, StoreError> {
    write_as(connection, write, Shape::of(write)).await
}

/// As [`write`], with the parts for every kind of row; public only for tests.
///
/// # Errors
///
/// As for [`write`].
#[doc(hidden)]
pub async fn write_all_parts(
    connection: &mut PgConnection,
    write: &Write<'_>,
) -> Result<usize, StoreError> {
    let shape = Shape {
        is_new: write.is_new,
        external_tasks: true,
        user_tasks: true,
        jobs: true,
        variables: true,
    };
    write_as(connection, write, shape).await
}

/// One column of all rows.
fn column<'r, R, T>(rows: &'r [R], value: impl Fn(&'r R) -> T) -> Vec<T> {
    rows.iter().map(value).collect()
}

/// `shape` must have every part for which `write` has rows.
async fn write_as(
    connection: &mut PgConnection,
    write: &Write<'_>,
    shape: Shape,
) -> Result<usize, StoreError> {
    let time = |at: Option<Timestamp>| at.map(timestamptz);
    // A new instance has a second row, in the history.
    let expected = 1
        + usize::from(write.is_new)
        + write.changed_elements.len()
        + write.deleted_elements.len()
        + write.deleted_external_tasks.len()
        + write.deleted_user_tasks.len()
        + write.deleted_jobs.len()
        + write.deleted_subscriptions.len()
        + write.changed_variables.len()
        + write.deleted_variables.len();
    let history = &write.history;
    let ended = [history.completed.as_slice(), history.canceled.as_slice()].concat();
    let (changed, found): (i64, i64) = sqlx::query_as(shape.statement())
        .bind(write.instance)
        .bind(write.is_new)
        .bind(write.definition)
        .bind(write.definition_key)
        .bind(write.business_key)
        .bind(write.start_user)
        .bind(write.stuck)
        .bind(write.variables_size)
        .bind(write.variables_json_size)
        .bind(timestamptz(write.at))
        // $11
        .bind(column(&write.new_elements, |e| e.id))
        .bind(column(&write.new_elements, |e| e.parent))
        .bind(column(&write.new_elements, |e| e.element))
        .bind(column(&write.new_elements, |e| e.element_type))
        .bind(column(&write.new_elements, |e| e.kind))
        .bind(column(&write.new_elements, |e| e.flow))
        .bind(column(&write.new_elements, |e| {
            e.arrivals.as_ref().map(Json)
        }))
        // $18
        .bind(column(&write.changed_elements, |e| e.id))
        .bind(column(&write.changed_elements, |e| e.kind))
        .bind(column(&write.changed_elements, |e| e.flow))
        .bind(column(&write.changed_elements, |e| {
            e.arrivals.as_ref().map(Json)
        }))
        .bind(&write.deleted_elements)
        // $23
        .bind(column(&write.new_external_tasks, |t| t.id))
        .bind(column(&write.new_external_tasks, |t| t.element))
        .bind(column(&write.new_external_tasks, |t| t.topic))
        .bind(column(&write.new_external_tasks, |t| t.priority))
        .bind(column(&write.new_external_tasks, |t| Json(&t.not_set)))
        .bind(&write.deleted_external_tasks)
        // $29
        .bind(column(&write.new_user_tasks, |t| t.id))
        .bind(column(&write.new_user_tasks, |t| t.element))
        .bind(column(&write.new_user_tasks, |t| t.assignee))
        .bind(column(&write.new_user_tasks, |t| Json(t.candidate_users)))
        .bind(column(&write.new_user_tasks, |t| Json(t.candidate_groups)))
        .bind(column(&write.new_user_tasks, |t| time(t.due_at)))
        .bind(column(&write.new_user_tasks, |t| time(t.follow_up_at)))
        .bind(column(&write.new_user_tasks, |t| t.priority))
        .bind(column(&write.new_user_tasks, |t| t.form_key))
        .bind(column(&write.new_user_tasks, |t| t.form_ref))
        .bind(column(&write.new_user_tasks, |t| t.form_binding))
        .bind(column(&write.new_user_tasks, |t| t.form_version))
        .bind(column(&write.new_user_tasks, |t| t.form_version_tag))
        .bind(column(&write.new_user_tasks, |t| Json(&t.not_set)))
        .bind(&write.deleted_user_tasks)
        // $44
        .bind(column(&write.new_variables, |(id, _)| *id))
        .bind(column(&write.new_variables, |(_, v)| v.scope))
        .bind(column(&write.new_variables, |(_, v)| v.name))
        .bind(column(&write.new_variables, |(_, v)| v.kind))
        .bind(column(&write.new_variables, |(_, v)| v.value.as_str()))
        .bind(column(&write.new_variables, |(_, v)| v.size))
        .bind(column(&write.new_variables, |(_, v)| v.json_size))
        // $51
        .bind(column(&write.changed_variables, |v| v.scope))
        .bind(column(&write.changed_variables, |v| v.name))
        .bind(column(&write.changed_variables, |v| v.kind))
        .bind(column(&write.changed_variables, |v| v.value.as_str()))
        .bind(column(&write.changed_variables, |v| v.size))
        .bind(column(&write.changed_variables, |v| v.json_size))
        // $57
        .bind(column(&write.deleted_variables, |(scope, _)| *scope))
        .bind(column(&write.deleted_variables, |(_, name)| *name))
        // $59
        .bind(column(&history.started, |s| s.id))
        .bind(column(&history.started, |s| s.parent))
        .bind(column(&history.started, |s| s.element))
        .bind(column(&history.started, |s| s.element_type))
        .bind(column(&history.started, |s| s.state))
        // $64
        .bind(&ended)
        .bind(&history.canceled)
        // $66
        .bind(column(&write.new_jobs, |j| j.id))
        .bind(column(&write.new_jobs, |j| j.retries))
        .bind(column(&write.new_jobs, |j| j.retry_policy))
        .bind(&write.deleted_jobs)
        // $70
        .bind(column(&write.new_user_tasks, |t| t.name))
        .bind(column(&write.new_jobs, |j| j.priority))
        .bind(column(&write.new_jobs, |j| j.kind))
        .bind(column(&write.new_jobs, |j| time(j.planned_at)))
        .bind(column(&write.new_jobs, |j| {
            i64::try_from(j.pause.as_millis()).unwrap_or(i64::MAX)
        }))
        // $75
        .bind(column(&write.new_elements, |e| e.attached_to))
        .bind(column(&write.new_elements, |e| e.is_outer))
        // $77
        .bind(column(&write.new_jobs, |j| {
            j.repeat.map(|(cycle, _)| cycle)
        }))
        .bind(column(&write.new_jobs, |j| {
            time(j.repeat.map(|(_, from)| from))
        }))
        // $79
        .bind(column(&write.new_subscriptions, |s| s.id))
        .bind(column(&write.new_subscriptions, |s| s.element))
        .bind(column(&write.new_subscriptions, |s| s.name))
        .bind(&write.deleted_subscriptions)
        .fetch_one(connection)
        .await?;
    if usize::try_from(changed) == Ok(expected) {
        Ok(missing(ended.len(), found))
    } else {
        Err(StoreError::RowsMissing(write.instance))
    }
}

/// How many of the `expected` rows were not found.
fn missing(expected: usize, found: i64) -> usize {
    expected.saturating_sub(usize::try_from(found).unwrap_or(0))
}

/// An instance that has ended. Nothing of it runs any more; the history keeps its
/// elements, and the variables of the instance scope as they are at the end.
pub struct End<'a> {
    pub instance: Uuid,
    /// Set if it has no rows, because it has started in the same command.
    pub start: Option<Started<'a>>,
    /// [`COMPLETED`] or [`TERMINATED`].
    pub state: &'static str,
    /// The last element that it has reached.
    pub element: Option<&'a str>,
    /// The time of the command.
    pub at: Timestamp,
    pub steps: Steps<'a>,
    /// Those that the command has set, each with the ID of its row. All others are
    /// copied from the rows of the instance, without loading them.
    pub variables: Vec<(Uuid, Variable<'a>)>,
}

/// What the history says about the start of an instance.
pub struct Started<'a> {
    pub definition: Uuid,
    pub definition_key: &'a str,
    pub business_key: Option<&'a str>,
    pub start_user: Option<&'a str>,
}

/// The statement of [`end`], for an instance without or with rows. Its own rows go
/// by their foreign keys, except for its jobs. The history is written as in
/// [`write_statement`], and every part still sees the rows that go.
///
/// Lists that are compared with many rows are subqueries, because PostgreSQL hashes
/// those. In a generic plan, it compares each row with all of `ANY($5)`.
macro_rules! end_statement {
    ($new:tt) => {
        concat!(
            "WITH ",
            only_if!(
                $new,
                "instance AS (
        INSERT INTO hist_process_instance
            (id, definition_id, definition_key, definition_version, business_key,
             root_instance_id, state, start_user, started_at, ended_at, end_element_id)
        SELECT $1, $17, $18, version, $19, $1, $2, $20, $4, $4, $3
        FROM process_definition WHERE id = $17
        RETURNING 1
    )"
            ),
            only_if_not!(
                $new,
                "jobs AS (
        DELETE FROM job WHERE process_instance_id = $1
    ), instance AS (
        DELETE FROM process_instance WHERE id = $1
        RETURNING 1
    ), hist_instance AS (
        UPDATE hist_process_instance SET state = $2, end_element_id = $3, ended_at = $4
        WHERE id = $1 AND removal_time IS NULL
        RETURNING 1
    ), hist_ended AS (
        UPDATE hist_element_instance
        SET state = CASE WHEN id IN (SELECT unnest($5::uuid[])) THEN 'completed'
                ELSE 'canceled' END,
            ended_at = $4
        WHERE id = ANY(ARRAY(SELECT id FROM element_instance WHERE process_instance_id = $1))
            AND coalesce(process_instance_id = $1, false)
            AND ended_at IS NULL AND removal_time IS NULL
    ), kept_variables AS (
        INSERT INTO hist_variable
            (id, process_instance_id, root_instance_id, name, type, value, size, json_size,
             created_at)
        SELECT id, $1, $1, name, type, value, size, json_size, $4
        FROM variable
        WHERE scope_id = $1 AND name NOT IN (SELECT unnest($12::text[]))
            AND coalesce(process_instance_id = $1, false)
    )"
            ),
            history_of_started!("$6", "$7", "$8", "$9", "$10", "$4"),
            ", set_variables AS (
        INSERT INTO hist_variable
            (id, process_instance_id, root_instance_id, name, type, value, size, json_size,
             created_at)
        SELECT n.id, $1, $1, n.name, n.type, n.value::jsonb, n.size, n.json_size, $4
        FROM UNNEST($11::uuid[], $12::text[], $13::text[], $14::text[], $15::bigint[],
                    $16::bigint[])
            AS n (id, name, type, value, size, json_size)
    )
    SELECT (SELECT count(*) FROM instance)",
            only_if!($new, ", 1::bigint"),
            only_if_not!($new, ", (SELECT count(*) FROM hist_instance)"),
        )
    };
}

/// The statement of [`end`] for an instance with rows; public only for tests.
#[doc(hidden)]
pub const END: &str = end_statement!(false);

/// Ends an instance: deletes its rows, if it has any, and completes its history.
/// Returns whether the history knows the instance.
///
/// This does not fail because of the rows of its own elements and variables, whatever is
/// wrong with them, and needs no memory for those that it does not get. Only a damaged row
/// of another instance that refers to an element of this one is an error.
///
/// # Errors
///
/// As for [`write`].
pub async fn end(connection: &mut PgConnection, end: &End<'_>) -> Result<bool, StoreError> {
    let steps = &end.steps;
    let start = end.start.as_ref();
    let statement = if start.is_some() {
        end_statement!(true)
    } else {
        END
    };
    let (ended, known): (i64, i64) = sqlx::query_as(statement)
        .bind(end.instance)
        .bind(end.state)
        .bind(end.element)
        .bind(timestamptz(end.at))
        // $5
        .bind(&steps.completed)
        .bind(column(&steps.started, |s| s.id))
        .bind(column(&steps.started, |s| s.parent))
        .bind(column(&steps.started, |s| s.element))
        .bind(column(&steps.started, |s| s.element_type))
        .bind(column(&steps.started, |s| s.state))
        // $11
        .bind(column(&end.variables, |(id, _)| *id))
        .bind(column(&end.variables, |(_, v)| v.name))
        .bind(column(&end.variables, |(_, v)| v.kind))
        .bind(column(&end.variables, |(_, v)| v.value.as_str()))
        .bind(column(&end.variables, |(_, v)| v.size))
        .bind(column(&end.variables, |(_, v)| v.json_size))
        // $17
        .bind(start.map(|s| s.definition))
        .bind(start.map(|s| s.definition_key))
        .bind(start.and_then(|s| s.business_key))
        .bind(start.and_then(|s| s.start_user))
        .fetch_one(connection)
        .await?;
    if ended == 1 {
        Ok(known > 0)
    } else {
        Err(StoreError::RowsMissing(end.instance))
    }
}

/// A warning of an expression, or a field of a task or job without a value.
pub struct Warning<'a> {
    pub id: Uuid,
    pub element_instance: Uuid,
    pub element: &'a str,
    /// `condition`, `input`, `output`, `field`, `field_not_set`, or `more` for the
    /// last row of a command that had more warnings than are kept.
    pub source: &'static str,
    /// Of the flow, the parameter or the field.
    pub name: &'a str,
    pub expression: Option<&'a str>,
    /// `None` for a field without a value.
    pub message: Option<&'a str>,
}

/// Adds warnings to the history. They are rare, so they are no part of [`write`]
/// and [`end`]: every connection would keep more plans for them.
///
/// # Errors
///
/// Only those of the database.
pub async fn write_warnings(
    connection: &mut PgConnection,
    instance: Uuid,
    at: Timestamp,
    warnings: &[Warning<'_>],
) -> Result<(), StoreError> {
    if warnings.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO hist_warning
            (id, process_instance_id, root_instance_id, element_instance_id, element_id, source,
             name, expression, message, created_at)
         SELECT n.id, $1, $1, n.element_instance_id, n.element_id, n.source, n.name, n.expression,
                n.message, $2
         FROM UNNEST($3::uuid[], $4::uuid[], $5::text[], $6::text[], $7::text[], $8::text[],
                     $9::text[])
             AS n (id, element_instance_id, element_id, source, name, expression, message)",
    )
    .bind(instance)
    .bind(timestamptz(at))
    .bind(column(warnings, |w| w.id))
    .bind(column(warnings, |w| w.element_instance))
    .bind(column(warnings, |w| w.element))
    .bind(column(warnings, |w| w.source))
    .bind(column(warnings, |w| w.name))
    .bind(column(warnings, |w| w.expression))
    .bind(column(warnings, |w| w.message))
    .execute(connection)
    .await?;
    Ok(())
}
