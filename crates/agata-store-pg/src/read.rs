//! Reads for the API. They lock nothing, and what they return can be old as soon as
//! it is there.
//!
//! An instance that has ended has only its history. Whether it runs is up to its
//! row in `process_instance`: the history can have gaps (ADR-0070).

use jiff::Timestamp;
use sqlx::postgres::PgConnection;
use sqlx::types::Uuid;
use sqlx::{Connection, FromRow, Row};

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
    /// Only of an external task.
    pub topic: Option<String>,
    /// The length of the IDs of the flows that have arrived, together.
    pub arrivals_size: i64,
}

/// One instance, running or not, with at most `max_waiting` of the elements that
/// wait in it. Both are of the same moment.
pub async fn instance(
    connection: &mut PgConnection,
    id: Uuid,
    max_waiting: i64,
) -> Result<Option<Instance>, sqlx::Error> {
    let mut transaction = connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let row = sqlx::query(
        "SELECT p.definition_id, d.key, d.version, p.business_key, p.state, p.started_at,
                NULL::timestamptz AS ended_at, p.stuck
         FROM process_instance p JOIN process_definition d ON d.id = p.definition_id
         WHERE p.id = $1
         UNION ALL
         SELECT definition_id, definition_key, definition_version, business_key, state,
                started_at, ended_at, false
         FROM hist_process_instance
         WHERE id = $1 AND NOT EXISTS (SELECT FROM process_instance WHERE id = $1)
         LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(row) = row else {
        transaction.rollback().await?;
        return Ok(None);
    };
    let waiting = sqlx::query_as(
        "SELECT e.id, e.element_id, e.element_type, e.kind, t.topic,
                coalesce(octet_length(array_to_string(e.join_arrivals, '')), 0)::bigint
                    AS arrivals_size
         FROM (SELECT * FROM element_instance WHERE process_instance_id = $1
               ORDER BY id LIMIT $2) e
         LEFT JOIN external_task t ON t.id = e.id
         ORDER BY e.id",
    )
    .bind(id)
    .bind(max_waiting)
    .fetch_all(&mut *transaction)
    .await?;
    transaction.rollback().await?;
    Ok(Some(Instance {
        definition: row.try_get("definition_id")?,
        definition_key: row.try_get("key")?,
        definition_version: row.try_get("version")?,
        business_key: row.try_get("business_key")?,
        state: row.try_get("state")?,
        started_at: time(row.try_get("started_at")?),
        ended_at: row
            .try_get::<Option<jiff_sqlx::Timestamp>, _>("ended_at")?
            .map(time),
        stuck: row.try_get("stuck")?,
        waiting,
    }))
}

fn time(at: jiff_sqlx::Timestamp) -> Timestamp {
    at.to_jiff()
}

/// The flows that have arrived at joins. A join is missing if it does not wait any
/// more or if its row is damaged.
pub async fn arrivals(
    connection: &mut PgConnection,
    joins: &[Uuid],
) -> Result<Vec<(Uuid, Vec<String>)>, sqlx::Error> {
    let rows = sqlx::query("SELECT id, join_arrivals FROM element_instance WHERE id = ANY($1)")
        .bind(joins)
        .fetch_all(connection)
        .await?;
    let mut arrivals = Vec::with_capacity(rows.len());
    for row in rows {
        // A list that is damaged cannot be read as one of texts.
        if let Ok(flows) = row.try_get::<Vec<String>, _>("join_arrivals") {
            arrivals.push((row.try_get("id")?, flows));
        }
    }
    Ok(arrivals)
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
/// there is no such instance.
pub async fn variables(
    connection: &mut PgConnection,
    instance: Uuid,
    after: Option<&str>,
    limit: i64,
) -> Result<Option<(Place, Vec<VariableInfo>)>, sqlx::Error> {
    let mut transaction = connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let (runs, has_run): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM process_instance WHERE id = $1),
                EXISTS (SELECT FROM hist_process_instance WHERE id = $1)",
    )
    .bind(instance)
    .fetch_one(&mut *transaction)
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
        transaction.rollback().await?;
        return Ok(None);
    };
    let variables = sqlx::query_as(statement)
        .bind(instance)
        .bind(after)
        .bind(limit)
        .fetch_all(&mut *transaction)
        .await?;
    transaction.rollback().await?;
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
    /// `None` if it is longer than `json_size` of the wanted one, or if the row has
    /// no value.
    pub value: Option<String>,
}

/// The values of these variables, in any order. One that is not there any more is
/// missing, and so is the value of one that has grown: the caller has made room only
/// for what it knows.
pub async fn values(
    connection: &mut PgConnection,
    instance: Uuid,
    place: Place,
    wanted: &[VariableInfo],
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
        .fetch_all(connection)
        .await
}

/// A user task that waits.
///
/// No `Debug`: users and groups can be personal data.
pub struct UserTask {
    pub instance: Uuid,
    pub element: String,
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
        "SELECT t.process_instance_id, t.element_id, t.definition_id, d.key, d.version,
                d.deployment_id, t.assignee, t.candidate_users, t.candidate_groups, t.priority,
                t.due_at, t.follow_up_at, t.form_key, t.form_ref, t.form_binding, t.form_version,
                t.form_version_tag, t.not_set, t.created_at
         FROM user_task t JOIN process_definition d ON d.id = t.definition_id
         WHERE t.id = $1",
    )
    .bind(id)
    .fetch_optional(connection)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let date = |column| {
        let at: Option<jiff_sqlx::Timestamp> = row.try_get(column)?;
        Ok::<_, sqlx::Error>(at.map(time))
    };
    Ok(Some(UserTask {
        instance: row.try_get("process_instance_id")?,
        element: row.try_get("element_id")?,
        definition: row.try_get("definition_id")?,
        definition_key: row.try_get("key")?,
        definition_version: row.try_get("version")?,
        deployment: row.try_get("deployment_id")?,
        assignee: row.try_get("assignee")?,
        candidate_users: row.try_get("candidate_users")?,
        candidate_groups: row.try_get("candidate_groups")?,
        priority: row.try_get("priority")?,
        due_at: date("due_at")?,
        follow_up_at: date("follow_up_at")?,
        form_key: row.try_get("form_key")?,
        form_ref: row.try_get("form_ref")?,
        form_binding: row.try_get("form_binding")?,
        form_version: row.try_get("form_version")?,
        form_version_tag: row.try_get("form_version_tag")?,
        not_set: row.try_get("not_set")?,
        created_at: time(row.try_get("created_at")?),
    }))
}
