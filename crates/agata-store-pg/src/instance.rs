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
}

/// How a command names its instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Instance(Uuid),
    /// The instance that an external task belongs to.
    ExternalTask(Uuid),
    /// The instance that a user task belongs to.
    UserTask(Uuid),
}

/// The columns of [`LockedRow`]. A task never moves to another instance, so it
/// does not matter that the inner `SELECT` runs before the lock is there.
macro_rules! lock_where {
    ($id:literal) => {
        concat!(
            "SELECT id, definition_id, business_key, variables_size, variables_json_size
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
                kind, flow_id, join_arrivals, NULL AS value
         FROM element_instance WHERE process_instance_id = $1
         UNION ALL
         SELECT true, scope_id, NULL, name, type, NULL, NULL, NULL, value::text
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
    /// Each with the ID of its row.
    pub new_variables: Vec<(Uuid, Variable<'a>)>,
    pub changed_variables: Vec<Variable<'a>>,
    /// By scope and name.
    pub deleted_variables: Vec<(Uuid, &'a str)>,
}

pub struct Element<'a> {
    pub id: Uuid,
    pub parent: Option<Uuid>,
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
/// the instance is new, and whether external tasks, user tasks and variables
/// change. PostgreSQL sets up every part of a statement, also one without rows,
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
/// all parts are done.
///
/// Rows are found by their own key, and the instance is only a check. In
/// `coalesce`, no index can serve it, and PostgreSQL does not estimate that one
/// row passes. Otherwise a plan for instances of usual size compares each row of
/// a large one with the whole list of changes.
macro_rules! write_statement {
    ($new:tt, $external_tasks:tt, $user_tasks:tt, $variables:tt) => {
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
            (id, process_instance_id, parent_id, element_id, element_type, kind, flow_id,
             join_arrivals, started_at)
        SELECT n.id, $1, n.parent_id, n.element_id, n.element_type, n.kind, n.flow_id,
               CASE WHEN n.arrivals IS NOT NULL THEN ",
    texts!("n.arrivals"),
    " END, $10
        FROM UNNEST($11::uuid[], $12::uuid[], $13::text[], $14::text[], $15::text[], $16::text[],
                    $17::jsonb[])
            AS n (id, parent_id, element_id, element_type, kind, flow_id, arrivals)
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
             business_key, priority, not_set, created_at)
        SELECT n.id, n.topic, $1, n.element_id, $3, $4, $5, n.priority, ",
    texts!("n.not_set"),
    ", $10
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
             form_version, form_version_tag, not_set, created_at)
        SELECT n.id, $1, n.element_id, $3, n.assignee, ",
    texts!("n.users"),
    ", ",
    texts!("n.groups"),
    ", n.due_at, n.follow_up_at, n.priority, n.form_key, n.form_ref, n.form_binding,
               n.form_version, n.form_version_tag, ",
    texts!("n.not_set"),
    ", $10
        FROM UNNEST($29::uuid[], $30::text[], $31::text[], $32::jsonb[], $33::jsonb[],
                    $34::timestamptz[], $35::timestamptz[], $36::integer[], $37::text[],
                    $38::text[], $39::text[], $40::integer[], $41::text[], $42::jsonb[])
            AS n (id, element_id, assignee, users, groups, due_at, follow_up_at, priority,
                  form_key, form_ref, form_binding, form_version, form_version_tag, not_set)
    )"),
            only_if!($user_tasks, only_if_not!($new, ", deleted_user_tasks AS (
        DELETE FROM user_task WHERE id = ANY($43) AND coalesce(process_instance_id = $1, false)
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
            // The history (#113) will be one more part here.
            "
    SELECT (SELECT count(*) FROM instance)",
            only_if_not!($new, "
         + (SELECT count(*) FROM changed_elements) + (SELECT count(*) FROM deleted_elements)"),
            only_if!($external_tasks, only_if_not!($new, "
         + (SELECT count(*) FROM deleted_external_tasks)")),
            only_if!($user_tasks, only_if_not!($new, "
         + (SELECT count(*) FROM deleted_user_tasks)")),
            only_if!($variables, only_if_not!($new, "
         + (SELECT count(*) FROM changed_variables) + (SELECT count(*) FROM deleted_variables)")),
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
            // Every shape has the elements.
            new_elements: _,
            changed_elements: _,
            deleted_elements: _,
            new_external_tasks,
            deleted_external_tasks,
            new_user_tasks,
            deleted_user_tasks,
            new_variables,
            changed_variables,
            deleted_variables,
        } = write;
        Self {
            is_new: *is_new,
            external_tasks: !new_external_tasks.is_empty() || !deleted_external_tasks.is_empty(),
            user_tasks: !new_user_tasks.is_empty() || !deleted_user_tasks.is_empty(),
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
            ($(($new:tt, $external_tasks:tt, $user_tasks:tt, $variables:tt))+) => {
                match (self.is_new, self.external_tasks, self.user_tasks, self.variables) {
                    $(($new, $external_tasks, $user_tasks, $variables) => {
                        write_statement!($new, $external_tasks, $user_tasks, $variables)
                    })+
                }
            };
        }
        statements! {
            (true, true, true, true)
            (true, true, true, false)
            (true, true, false, true)
            (true, true, false, false)
            (true, false, true, true)
            (true, false, true, false)
            (true, false, false, true)
            (true, false, false, false)
            (false, true, true, true)
            (false, true, true, false)
            (false, true, false, true)
            (false, true, false, false)
            (false, false, true, true)
            (false, false, true, false)
            (false, false, false, true)
            (false, false, false, false)
        }
    }
}

/// Writes all changes of a command with one statement, in the [`Shape`] that has
/// the parts it needs.
///
/// # Errors
///
/// Besides those of the database, [`StoreError::RowsMissing`] if a row to change
/// or delete does not exist. The caller must roll back then.
pub async fn write(connection: &mut PgConnection, write: &Write<'_>) -> Result<(), StoreError> {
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
) -> Result<(), StoreError> {
    let shape = Shape {
        is_new: write.is_new,
        external_tasks: true,
        user_tasks: true,
        variables: true,
    };
    write_as(connection, write, shape).await
}

/// `shape` must have every part for which `write` has rows.
async fn write_as(
    connection: &mut PgConnection,
    write: &Write<'_>,
    shape: Shape,
) -> Result<(), StoreError> {
    /// One column of all rows.
    fn column<'r, R, T>(rows: &'r [R], value: impl Fn(&'r R) -> T) -> Vec<T> {
        rows.iter().map(value).collect()
    }
    let time = |at: Option<Timestamp>| at.map(timestamptz);
    let expected = 1
        + write.changed_elements.len()
        + write.deleted_elements.len()
        + write.deleted_external_tasks.len()
        + write.deleted_user_tasks.len()
        + write.changed_variables.len()
        + write.deleted_variables.len();
    let changed: i64 = sqlx::query_scalar(shape.statement())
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
        .fetch_one(connection)
        .await?;
    if usize::try_from(changed) == Ok(expected) {
        Ok(())
    } else {
        Err(StoreError::RowsMissing(write.instance))
    }
}

/// The statement of [`delete`]; public only for tests.
#[doc(hidden)]
pub const DELETE: &str = "WITH jobs AS (DELETE FROM job WHERE process_instance_id = $1)
     DELETE FROM process_instance WHERE id = $1";

/// Deletes an instance that has ended, with everything that belongs to it. Only
/// its jobs have no foreign key.
///
/// # Errors
///
/// As for [`write`].
pub async fn delete(connection: &mut PgConnection, instance: Uuid) -> Result<(), StoreError> {
    let deleted = sqlx::query(DELETE)
        .bind(instance)
        .execute(connection)
        .await?;
    match deleted.rows_affected() {
        1 => Ok(()),
        _ => Err(StoreError::RowsMissing(instance)),
    }
}
