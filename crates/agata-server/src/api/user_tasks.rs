//! User tasks: reading and completing one.

use std::collections::BTreeMap;

use agata_engine::services::{READ_MEMORY, UserTaskView};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;
use uuid::Uuid;

use super::types::{ChangedInstance, Definition, NewVariableSchema};
use super::{Answer, Api, Id, changed};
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
    /// As in the model. `null` also if this server cannot use the definition, for example
    /// because a newer version has stored it.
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

/// The names of the database are not those of the API.
fn camel_case(name: &str) -> String {
    let mut words = name.split('_');
    let mut text = words.next().unwrap_or_default().to_owned();
    for word in words {
        let mut letters = word.chars();
        text.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        text.push_str(letters.as_str());
    }
    text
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
    params(("id" = Uuid, Path)),
    request_body = Option<Completion>,
    responses(
        (status = 200, description = "The task is done", body = ChangedInstance),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = 422, description = "`execution-failed`: the process cannot go on, and the task still waits", body = Details, content_type = "application/problem+json"),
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
    let parse = move |text: &str, share: &mut _| {
        if text.is_empty() {
            return Ok(BTreeMap::new());
        }
        reader.read(from_json::<Body<'_>>(text)?.variables, 0, share)
    };
    let Parsed { value, share } = api.bodies.read(client, request, parse).await?;
    let completed = api
        .services()
        .complete_user_task(api.caller(), id, value, share)
        .await?;
    changed(StatusCode::OK, &ChangedInstance::from(completed))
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
