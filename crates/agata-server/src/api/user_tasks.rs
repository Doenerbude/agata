//! User tasks: listing them, reading and completing one.

use std::collections::BTreeMap;

use agata_engine::runtime::Completed;
use agata_engine::services::{READ_MEMORY, UserTaskFilter, UserTaskView};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::idempotency::{KeyOfHead, to_answer};
use super::lists::{Direction, Paging, Yes, check_filters, check_text, yes};
use super::types::{ChangedInstance, Definition, NewVariableSchema, camel_case};
use super::{Answer, Api, Id, Parameters};
use crate::http::body::{Parsed, from_json};
use crate::http::limits::Client;
use crate::http::problem::Details;

/// A user task that waits.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct UserTask {
    id: Uuid,
    process_instance_id: Uuid,
    definition: Definition,
    /// The deployment of the definition, to find its forms.
    deployment_id: Uuid,
    element_id: String,
    /// As in the model, with the values that its expressions had when the task was created.
    /// `null` also if this server cannot use the definition, for example because a newer
    /// version has stored it.
    name: Option<String>,
    assignee: Option<String>,
    candidate_users: Vec<String>,
    candidate_groups: Vec<String>,
    priority: i32,
    #[schema(value_type = Option<String>, format = DateTime)]
    due_at: Option<Timestamp>,
    #[schema(value_type = Option<String>, format = DateTime)]
    follow_up_at: Option<Timestamp>,
    form_key: Option<String>,
    form_ref: Option<FormRef>,
    /// Fields of this object whose expression in the model gave no value, such as `dueAt`
    /// or `formRef.version`.
    not_set: Vec<String>,
    #[schema(value_type = String, format = DateTime)]
    created_at: Timestamp,
}

/// A form, as the model names it.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct FormRef {
    id: String,
    /// `latest`, `deployment`, `version` or `versionTag`.
    binding: String,
    version: Option<i32>,
    version_tag: Option<String>,
}

/// The field of the API for a field of the model without a value.
fn field_name(name: &str) -> String {
    match name {
        "due_date" => "dueAt".into(),
        "follow_up_date" => "followUpAt".into(),
        "form_version" => "formRef.version".into(),
        name => camel_case(name),
    }
}

impl From<UserTaskView> for UserTask {
    fn from(view: UserTaskView) -> Self {
        let UserTaskView {
            id,
            name,
            definition,
            row,
        } = view;
        Self {
            id,
            process_instance_id: row.instance,
            definition: definition.into(),
            deployment_id: row.deployment,
            element_id: row.element,
            name,
            assignee: row.assignee,
            candidate_users: row.candidate_users,
            candidate_groups: row.candidate_groups,
            priority: row.priority,
            due_at: row.due_at,
            follow_up_at: row.follow_up_at,
            form_key: row.form_key,
            form_ref: row.form_ref.map(|id| FormRef {
                id,
                binding: camel_case(row.form_binding.as_deref().unwrap_or("latest")),
                version: row.form_version,
                version_tag: row.form_version_tag,
            }),
            not_set: row.not_set.iter().map(|name| field_name(name)).collect(),
            created_at: row.created_at,
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct WantedTasks {
    /// The tasks of one process instance. Not with other filters.
    process_instance_id: Option<Uuid>,
    /// The tasks of this user, without those that the user could take. Not with other
    /// filters.
    assignee: Option<String>,
    /// Only `true`: tasks with neither an assignee nor candidates, which nobody will find
    /// in a list of their own. Not with other filters.
    #[param(value_type = Option<bool>)]
    unassigned: Option<Yes>,
    /// From 1 to 100; 50 by default. A page can have fewer entries, although there are more:
    /// `next` tells.
    limit: Option<usize>,
    /// The `next` of the page before, with the same filters and `order`.
    after: Option<String>,
    /// `desc` for the newest first, which is the default, or `asc`.
    #[serde(default)]
    #[param(inline)]
    order: Direction,
}

/// A part of the list of user tasks.
#[derive(Serialize, ToSchema)]
struct UserTaskPage {
    items: Vec<UserTask>,
    /// If there can be more: the value for `after`. The last page has none.
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// Lists the user tasks that wait, in the order in which they were created.
///
/// Only one filter can be used at a time. A `name` of more than 1 KiB is cut here and ends
/// with `…`. It is `null` if the model was not read in time; the task itself has it.
#[utoipa::path(
    get, path = "/api/v1/user-tasks", operation_id = "listUserTasks", tag = "user tasks",
    params(WantedTasks),
    responses(
        (status = 200, description = "A page", body = UserTaskPage),
        (status = 400, description = "`malformed-request`, `invalid-cursor`: `after` belongs to other filters, another order or another version, so begin again. `filters-not-supported`: these filters do not go together", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Parameters(wanted): Parameters<WantedTasks>,
) -> Answer {
    let instance = wanted.process_instance_id.map(|id| id.to_string());
    let filters = [
        ("processInstanceId", instance.as_deref()),
        ("assignee", wanted.assignee.as_deref()),
        ("unassigned", yes(wanted.unassigned)),
    ];
    check_filters(
        &filters,
        &[&["processInstanceId"], &["assignee"], &["unassigned"]],
    )?;
    let max_len = api
        .services()
        .deployment_options()
        .expressions
        .max_identifier_len;
    check_text("assignee", wanted.assignee.as_deref(), max_len)?;
    let after = wanted.after.as_deref();
    let paging = Paging::new("user-tasks", &filters, wanted.order, wanted.limit, after)?;
    // At most one of these is there.
    let filter = if wanted.unassigned.is_some() {
        UserTaskFilter::Unassigned
    } else if let Some(id) = wanted.process_instance_id {
        UserTaskFilter::Instance(id)
    } else if let Some(user) = wanted.assignee {
        UserTaskFilter::Assignee(user)
    } else {
        UserTaskFilter::All
    };
    let (turn, room) = api.turn_for_list(client).await?;
    let page = api
        .services()
        .user_tasks(api.caller(), filter, paging.range, (turn, room));
    let (page, (turn, room)) = page.await?;
    drop(turn);
    let (items, next) = paging.answer(page);
    api.answer(StatusCode::OK, &UserTaskPage { items, next }, room)
}

/// The result of a task.
#[derive(ToSchema)]
#[allow(dead_code)] // Only for the description of `Body`.
pub struct Completion {
    /// Each one changes the variable of its name, or creates one in the process
    /// instance.
    variables: Option<BTreeMap<String, NewVariableSchema>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body<'a> {
    #[serde(borrow, default)]
    variables: Option<&'a RawValue>,
}

/// Reads a user task that waits.
#[utoipa::path(
    get, path = "/api/v1/user-tasks/{id}", operation_id = "getUserTask", tag = "user tasks",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The task", body = UserTask),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn read(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
) -> Answer {
    let room = api.room(client, READ_MEMORY).await?;
    let (task, room) = api.services().user_task(api.caller(), id, room).await?;
    api.answer(StatusCode::OK, &UserTask::from(task), room)
}

/// Completes a user task, and the process goes on.
///
/// The body can be left out.
#[utoipa::path(
    post, path = "/api/v1/user-tasks/{id}/complete", operation_id = "completeUserTask", tag = "user tasks",
    params(("id" = Uuid, Path), ("Idempotency-Key" = Option<String>, Header, description = "Makes it safe to repeat the request: the same one with the same key within 24 hours gets the same answer, and nothing happens twice. 1 to 255 visible ASCII characters", min_length = 1, max_length = 255)),
    request_body = Option<Completion>,
    responses(
        (status = 200, description = "The task is done", body = ChangedInstance),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = 422, description = "`execution-failed`: the process cannot go on, and the task still waits. `idempotency-key-reused`: the key was used for another request", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn complete(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    request: Request,
) -> Answer {
    let reader = api.reader();
    let key = KeyOfHead::of(&request)?;
    let parse = move |text: &str, share: &mut _| {
        let variables = if text.is_empty() {
            BTreeMap::new()
        } else {
            reader.read(from_json::<Body<'_>>(text)?.variables, 0, share)?
        };
        Ok((variables, key.map(|key| key.with_body(text))))
    };
    let Parsed {
        value: (variables, key),
        share,
    } = api.bodies.read(client, request, parse).await?;
    let answer =
        |completed: &Completed| to_answer(StatusCode::OK, &ChangedInstance::from(*completed));
    let services = api.services();
    let complete = |once| services.complete_user_task(api.caller(), id, variables, once, share);
    api.once(client, key, answer, complete).await
}

#[cfg(test)]
mod tests {
    use super::{camel_case, field_name};

    #[test]
    fn names_of_the_database_become_those_of_the_api() {
        assert_eq!(camel_case("follow_up_date"), "followUpDate");
        assert_eq!(camel_case("topic"), "topic");
        assert_eq!(camel_case(""), "");
        for (stored, field) in [
            ("due_date", "dueAt"),
            ("follow_up_date", "followUpAt"),
            ("assignee", "assignee"),
            ("candidate_users", "candidateUsers"),
            ("candidate_groups", "candidateGroups"),
            ("priority", "priority"),
            ("form_key", "formKey"),
            ("form_ref", "formRef"),
            ("form_version", "formRef.version"),
        ] {
            assert_eq!(field_name(stored), field);
        }
    }
}
