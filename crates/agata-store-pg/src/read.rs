//! Reads for the API. They lock nothing, and what they return can be old as soon as
//! it is there.
//!
//! An instance that has ended has only its history. Whether it runs is up to its
//! row in `process_instance`: the history can have gaps (ADR-0070).

use jiff::Timestamp;
use sqlx::postgres::{PgConnection, PgRow};
use sqlx::types::Uuid;
use sqlx::{Connection, FromRow, PgTransaction, Row};

/// No `Debug`: the business key can be personal data.
pub struct Instance {
    pub definition: Uuid,
    pub definition_key: String,
    pub definition_version: i32,
    pub business_key: Option<String>,
    /// As in the row of the instance or of its history.
    pub state: String,
    pub started_at: Timestamp,
    /// `None` if it runs.
    pub ended_at: Option<Timestamp>,
    pub stuck: bool,
    /// The oldest ones.
    pub waiting: Vec<Waiting>,
}

/// An element that waits.
#[derive(FromRow)]
pub struct Waiting {
    pub id: Uuid,
    pub element_id: String,
    pub element_type: String,
    pub kind: String,
    /// Of a boundary event that has not fired: the activity where it waits.
    pub attached_to: Option<Uuid>,
    /// Only of an external task.
    pub topic: Option<String>,
    /// The name of the message that it waits for.
    pub message: Option<String>,
    /// The flows that have arrived at a join. `None` if there are too many or if the
    /// list is damaged, and for everything else.
    #[sqlx(skip)]
    pub arrivals: Option<Vec<String>>,
    /// Only of an async boundary or a timer.
    #[sqlx(skip)]
    pub job: Option<Job>,
}

/// A job of an instance.
pub struct Job {
    /// Such as [`ASYNC_JOB`](crate::instance::ASYNC_JOB); later versions have more.
    pub kind: String,
    /// When a timer fires.
    pub planned_at: Option<Timestamp>,
    pub retries: i32,
    pub priority: i32,
    pub due_at: Timestamp,
    pub is_leased: bool,
    /// Of the last attempt that has failed.
    pub error_code: Option<String>,
    pub error: Option<String>,
}

/// `None` if there is none.
pub(crate) fn job(row: &PgRow) -> Result<Option<Job>, sqlx::Error> {
    let Some(retries) = row.try_get("retries")? else {
        return Ok(None);
    };
    Ok(Some(Job {
        kind: row.try_get("job_kind")?,
        planned_at: optional_time(row, "planned_at")?,
        retries,
        priority: row.try_get("priority")?,
        due_at: time(row.try_get("due_at")?),
        is_leased: row.try_get("is_leased")?,
        error_code: row.try_get("error_code")?,
        error: row.try_get("last_error")?,
    }))
}

/// A transaction in which every statement sees the same moment.
pub async fn snapshot(connection: &mut PgConnection) -> Result<PgTransaction<'_>, sqlx::Error> {
    connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await
}

/// The row of an instance in [`instance`]; public only for tests of its plan. The instance
/// comes first, and then its definition, so no plan can go through all instances of one.
#[doc(hidden)]
pub const INSTANCE: &str =
    "SELECT p.definition_id, d.key, d.version, p.business_key, p.state, p.started_at,
            NULL::timestamptz AS ended_at, p.stuck
     FROM (SELECT * FROM process_instance WHERE id = $1 LIMIT 1) p
     CROSS JOIN LATERAL (SELECT d.key, d.version FROM process_definition d
         WHERE d.id = p.definition_id LIMIT 1) d
     UNION ALL
     SELECT definition_id, definition_key, definition_version, business_key, state,
            started_at, ended_at, false
     FROM hist_process_instance
     WHERE id = $1 AND NOT EXISTS (SELECT FROM process_instance WHERE id = $1)
     LIMIT 1";

/// One instance, running or not, with at most `max_waiting` of the elements that
/// wait in it, all of the same moment. The flows that have arrived at joins take at
/// most `max_arrivals` bytes of memory together; the joins after that have none.
pub async fn instance(
    connection: &mut PgConnection,
    id: Uuid,
    max_waiting: i64,
    max_arrivals: i64,
) -> Result<Option<Instance>, sqlx::Error> {
    let mut transaction = snapshot(connection).await?;
    let row = sqlx::query(INSTANCE)
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?;
    let Some(row) = row else {
        transaction.rollback().await?;
        return Ok(None);
    };
    // Each entry of a list takes about 64 bytes besides its text.
    let rows = sqlx::query(
        "SELECT e.id, e.element_id, e.element_type, e.kind, e.attached_to, t.topic,
                m.name AS message,
                CASE WHEN sum(octet_length(array_to_string(e.join_arrivals, ''))
                              + 64 * cardinality(e.join_arrivals)) OVER (ORDER BY e.id) <= $3
                     THEN e.join_arrivals END AS join_arrivals,
                j.kind AS job_kind, j.planned_at, j.retries, j.priority, j.due_at,
                j.lock_expires_at IS NOT NULL AS is_leased, j.error_code, j.last_error
         FROM (SELECT * FROM element_instance WHERE process_instance_id = $1
               ORDER BY id LIMIT $2) e
         LEFT JOIN external_task t ON t.id = e.id
         LEFT JOIN job j ON j.id = e.id AND e.kind IN ('async_before', 'async_after', 'timer')
         LEFT JOIN event_subscription m ON m.id = e.id AND e.kind = 'message'
         ORDER BY e.id",
    )
    .bind(id)
    .bind(max_waiting)
    .bind(max_arrivals)
    .fetch_all(&mut *transaction)
    .await?;
    let mut waiting = Vec::with_capacity(rows.len());
    for row in rows {
        waiting.push(Waiting {
            // A list that is damaged cannot be read as one of texts.
            arrivals: row.try_get("join_arrivals").unwrap_or_default(),
            job: job(&row)?,
            ..Waiting::from_row(&row)?
        });
    }
    transaction.rollback().await?;
    Ok(Some(Instance {
        definition: row.try_get("definition_id")?,
        definition_key: row.try_get("key")?,
        definition_version: row.try_get("version")?,
        business_key: row.try_get("business_key")?,
        state: row.try_get("state")?,
        started_at: time(row.try_get("started_at")?),
        ended_at: optional_time(&row, "ended_at")?,
        stuck: row.try_get("stuck")?,
        waiting,
    }))
}

pub(crate) fn time(at: jiff_sqlx::Timestamp) -> Timestamp {
    at.to_jiff()
}

pub(crate) fn optional_time(row: &PgRow, column: &str) -> Result<Option<Timestamp>, sqlx::Error> {
    let at: Option<jiff_sqlx::Timestamp> = row.try_get(column)?;
    Ok(at.map(time))
}

/// Where the variables of an instance are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Running,
    History,
}

/// A variable without its value.
#[derive(Debug, Clone, FromRow)]
pub struct VariableInfo {
    pub name: String,
    #[sqlx(rename = "type")]
    pub kind: String,
    pub size: i64,
    pub json_size: i64,
}

/// The variables of the instance scope by name, after the name `after`. `None` if
/// there is no such instance. The values are of the same moment in the same
/// [`snapshot`].
pub async fn variables(
    snapshot: &mut PgTransaction<'_>,
    instance: Uuid,
    after: Option<&str>,
    limit: i64,
) -> Result<Option<(Place, Vec<VariableInfo>)>, sqlx::Error> {
    let (runs, has_run): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM process_instance WHERE id = $1),
                EXISTS (SELECT FROM hist_process_instance WHERE id = $1)",
    )
    .bind(instance)
    .fetch_one(&mut **snapshot)
    .await?;
    let (place, statement) = if runs {
        (
            Place::Running,
            "SELECT name, type, size, json_size FROM variable
             WHERE scope_id = $1 AND ($2::text IS NULL OR name > $2)
             ORDER BY name LIMIT $3",
        )
    } else if has_run {
        (
            Place::History,
            "SELECT name, type, size, json_size FROM hist_variable
             WHERE process_instance_id = $1 AND ($2::text IS NULL OR name > $2)
             ORDER BY name LIMIT $3",
        )
    } else {
        return Ok(None);
    };
    let variables = sqlx::query_as(statement)
        .bind(instance)
        .bind(after)
        .bind(limit)
        .fetch_all(&mut **snapshot)
        .await?;
    Ok(Some((place, variables)))
}

/// A variable with the text of its `jsonb`.
///
/// No `Debug`: it is a value of a process.
#[derive(FromRow)]
pub struct VariableText {
    pub name: String,
    #[sqlx(rename = "type")]
    pub kind: String,
    pub size: i64,
    /// `None` if the row is damaged: it has no value, or a longer one than its
    /// `json_size` says.
    pub value: Option<String>,
}

/// The values of these variables, in any order. `wanted` comes from [`variables`] in
/// the same [`snapshot`].
pub async fn values(
    snapshot: &mut PgTransaction<'_>,
    instance: Uuid,
    place: Place,
    wanted: &[&VariableInfo],
) -> Result<Vec<VariableText>, sqlx::Error> {
    let statement = match place {
        Place::Running => {
            "SELECT v.name, v.type, v.size,
                    CASE WHEN octet_length(v.value::text) <= n.json_size THEN v.value::text END
                        AS value
             FROM unnest($2::text[], $3::bigint[]) AS n (name, json_size)
             JOIN variable v ON v.scope_id = $1 AND v.name = n.name"
        }
        Place::History => {
            "SELECT v.name, v.type, v.size,
                    CASE WHEN octet_length(v.value::text) <= n.json_size THEN v.value::text END
                        AS value
             FROM unnest($2::text[], $3::bigint[]) AS n (name, json_size)
             JOIN hist_variable v ON v.process_instance_id = $1 AND v.name = n.name"
        }
    };
    let names: Vec<_> = wanted.iter().map(|v| v.name.as_str()).collect();
    let sizes: Vec<_> = wanted.iter().map(|v| v.json_size).collect();
    sqlx::query_as(statement)
        .bind(instance)
        .bind(names)
        .bind(sizes)
        .fetch_all(&mut **snapshot)
        .await
}

/// A user task that waits.
///
/// No `Debug`: users and groups can be personal data.
pub struct UserTask {
    pub instance: Uuid,
    pub element: String,
    /// The value of a name with an expression (ADR-0073). `None` for all other tasks: the
    /// name is that of the model, or there is none if `not_set` has `name`.
    pub name: Option<String>,
    pub definition: Uuid,
    pub definition_key: String,
    pub definition_version: i32,
    pub deployment: Uuid,
    pub assignee: Option<String>,
    pub candidate_users: Vec<String>,
    pub candidate_groups: Vec<String>,
    pub priority: i32,
    pub due_at: Option<Timestamp>,
    pub follow_up_at: Option<Timestamp>,
    pub form_key: Option<String>,
    pub form_ref: Option<String>,
    pub form_binding: Option<String>,
    pub form_version: Option<i32>,
    pub form_version_tag: Option<String>,
    pub not_set: Vec<String>,
    pub created_at: Timestamp,
}

pub async fn user_task(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<Option<UserTask>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT t.process_instance_id, t.element_id, t.name, t.definition_id, d.key, d.version,
                d.deployment_id, t.assignee, t.candidate_users, t.candidate_groups, t.priority,
                t.due_at, t.follow_up_at, t.form_key, t.form_ref, t.form_binding, t.form_version,
                t.form_version_tag, t.not_set, t.created_at
         FROM user_task t JOIN process_definition d ON d.id = t.definition_id
         WHERE t.id = $1",
    )
    .bind(id)
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(UserTask::read).transpose()
}

impl UserTask {
    pub(crate) fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            instance: row.try_get("process_instance_id")?,
            element: row.try_get("element_id")?,
            name: row.try_get("name")?,
            definition: row.try_get("definition_id")?,
            definition_key: row.try_get("key")?,
            definition_version: row.try_get("version")?,
            deployment: row.try_get("deployment_id")?,
            assignee: row.try_get("assignee")?,
            candidate_users: row.try_get("candidate_users")?,
            candidate_groups: row.try_get("candidate_groups")?,
            priority: row.try_get("priority")?,
            due_at: optional_time(row, "due_at")?,
            follow_up_at: optional_time(row, "follow_up_at")?,
            form_key: row.try_get("form_key")?,
            form_ref: row.try_get("form_ref")?,
            form_binding: row.try_get("form_binding")?,
            form_version: row.try_get("form_version")?,
            form_version_tag: row.try_get("form_version_tag")?,
            not_set: row.try_get("not_set")?,
            created_at: time(row.try_get("created_at")?),
        })
    }
}
