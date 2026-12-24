//! Process instances: starting, reading and canceling one.

use std::collections::BTreeMap;

use agata_engine::core::Start;
use agata_engine::services::{
    InstanceView, NewInstance, VariableQuery, WaitingElement, WaitsFor, Which,
};
use agata_engine::variable::Numbers;
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::types::{ChangedInstance, Definition, NewVariableSchema, Nothing, Reader};
use super::{Answer, Api, Id, Parameters};
use crate::http::body::{Parsed, from_json};
use crate::http::limits::{Client, Share};
use crate::http::problem::{Details, Problem};
use crate::http::{held_answer, room};

/// The most variables of one answer, as in every list.
const MAX_VARIABLES: usize = 100;

/// A new process instance. Either `definitionId` or `definitionKey` is needed.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)] // Only for the description of `Body`.
pub struct InstanceRequest {
    /// Exactly this definition.
    definition_id: Option<Uuid>,
    /// The ID of the process in the model.
    definition_key: Option<String>,
    /// With `definitionKey`; otherwise the latest version.
    definition_version: Option<i32>,
    /// A name from your application, such as the number of an order.
    business_key: Option<String>,
    variables: Option<BTreeMap<String, NewVariableSchema>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Body<'a> {
    definition_id: Option<Uuid>,
    definition_key: Option<String>,
    definition_version: Option<i32>,
    business_key: Option<String>,
    #[serde(borrow, default)]
    variables: Option<&'a RawValue>,
}

fn parse(text: &str, share: &mut Share, reader: &Reader) -> Result<NewInstance, Problem> {
    let body: Body<'_> = from_json(text)?;
    let definition = match (
        body.definition_id,
        body.definition_key,
        body.definition_version,
    ) {
        (Some(id), None, None) => Which::Id(id),
        (None, Some(key), None) => Which::Latest(key),
        (None, Some(key), Some(version)) => Which::Version(key, version),
        _ => {
            return Err(Problem::malformed(
                "Either 'definitionId' is needed, or 'definitionKey', which can have a 'definitionVersion'.",
            ));
        }
    };
    let start = Start {
        business_key: body.business_key,
        variables: reader.read(body.variables, share)?,
        // Nobody could check one before there is a sign-in (M7).
        start_user: None,
    };
    Ok(NewInstance { definition, start })
}

/// A process instance that has started.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct StartedInstance {
    id: Uuid,
    definition_id: Uuid,
    /// `active`, or `completed` if nothing in it waits.
    #[schema(value_type = String)]
    state: &'static str,
    /// Whether it can never go on, because only joins wait that nothing can reach.
    stuck: bool,
}

/// Starts a process instance.
///
/// It runs until everything in it waits. If the answer is lost, look before you
/// repeat the request: it would start another instance.
#[utoipa::path(
    post, path = "/api/v1/process-instances", operation_id = "startProcessInstance", tag = "process instances",
    request_body = InstanceRequest,
    responses(
        (status = 201, description = "It has started", body = StartedInstance),
        (status = 404, description = "`no-such-definition`", body = Details, content_type = "application/problem+json"),
        (status = 422, description = "`execution-failed`: nothing has started", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn start(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    request: Request,
) -> Answer {
    let reader = api.reader();
    let parse = move |text: &str, share: &mut Share| parse(text, share, &reader);
    let Parsed { value, share } = api.bodies.read(client, request, parse).await?;
    let started = api.services().start(api.caller(), value).await?;
    // The variables were in memory until now, also while the command waited.
    drop(share);
    let completed = started.completed;
    let answer = StartedInstance {
        id: completed.instance,
        definition_id: started.definition,
        state: if completed.ended {
            "completed"
        } else {
            "active"
        },
        stuck: completed.stuck,
    };
    api.answer(client, StatusCode::CREATED, &answer).await
}

/// Cancels a process instance: it ends at once, and nothing in it goes on.
#[utoipa::path(
    post, path = "/api/v1/process-instances/{id}/cancel", operation_id = "cancelProcessInstance", tag = "process instances",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "It has ended", body = ChangedInstance),
        (status = 404, description = "`no-such-instance`: it never existed, or it has ended", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn cancel(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    request: Request,
) -> Answer {
    let parse = |text: &str, _: &mut Share| {
        // Somebody who sends more expects something of it.
        if !text.is_empty() {
            from_json::<Nothing>(text)?;
        }
        Ok(())
    };
    api.bodies.read(client, request, parse).await?;
    let canceled = api.services().cancel(api.caller(), id).await?;
    let answer = ChangedInstance::new(canceled, "terminated");
    api.answer(client, StatusCode::OK, &answer).await
}

/// A process instance.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct Instance {
    id: Uuid,
    definition: Definition,
    business_key: Option<String>,
    /// `active`, `completed` or `terminated`. There can be more in later versions.
    state: String,
    #[schema(value_type = String, format = DateTime)]
    started_at: Timestamp,
    #[schema(value_type = Option<String>, format = DateTime)]
    ended_at: Option<Timestamp>,
    /// Whether it can never go on, because only joins wait that nothing can reach.
    stuck: bool,
    /// The elements that wait, the oldest first, at most 100.
    waiting: Vec<Waiting>,
    /// Whether more elements wait than those in `waiting`.
    more_waiting: bool,
}

/// An element that waits.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    /// If it waits for a `worker` or `user`, also the ID of the task.
    id: Uuid,
    element_id: String,
    /// As in BPMN, such as `userTask`.
    element_type: String,
    /// `worker`, `user`, `job`, or `paths` that have not arrived yet at a parallel join.
    /// There can be more in later versions.
    #[schema(value_type = String)]
    waits_for: &'static str,
    /// Of an external task.
    #[serde(skip_serializing_if = "Option::is_none")]
    topic: Option<String>,
    /// Of a join: the sequence flows that are still missing, at most 20. Not there if
    /// they are not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    missing_flows: Option<Vec<String>>,
    /// Whether more flows are missing than those in `missingFlows`.
    #[serde(skip_serializing_if = "Option::is_none")]
    more_missing_flows: Option<bool>,
}

impl From<WaitingElement> for Waiting {
    fn from(waiting: WaitingElement) -> Self {
        let (waits_for, topic, missing) = match waiting.waits_for {
            WaitsFor::Worker { topic } => ("worker", topic, None),
            WaitsFor::User => ("user", None, None),
            WaitsFor::Job => ("job", None, None),
            WaitsFor::Paths { missing } => ("paths", None, missing),
            _ => ("unknown", None, None),
        };
        Self {
            id: waiting.id,
            element_id: waiting.element,
            element_type: waiting.element_type,
            waits_for,
            topic,
            more_missing_flows: missing.as_ref().map(|missing| missing.more),
            missing_flows: missing.map(|missing| missing.flows),
        }
    }
}

impl From<InstanceView> for Instance {
    fn from(view: InstanceView) -> Self {
        Self {
            id: view.id,
            definition: view.definition.into(),
            business_key: view.business_key,
            state: view.state,
            started_at: view.started_at,
            ended_at: view.ended_at,
            stuck: view.stuck,
            waiting: view.waiting.into_iter().map(Waiting::from).collect(),
            more_waiting: view.more_waiting,
        }
    }
}

/// Reads a process instance, also after its end, with what it waits for.
#[utoipa::path(
    get, path = "/api/v1/process-instances/{id}", operation_id = "getProcessInstance", tag = "process instances",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The instance", body = Instance),
        (status = 404, description = "`no-such-instance`", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn read(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
) -> Answer {
    let instance = api.services().instance(api.caller(), id).await?;
    let instance = Instance::from(instance);
    api.answer(client, StatusCode::OK, &instance).await
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct Wanted {
    /// Also return the values. Otherwise only types and sizes.
    #[serde(default)]
    values: bool,
    /// `text` returns every number as text, also those inside of a `json` value.
    /// Otherwise JavaScript rounds whole numbers above 2^53.
    #[serde(default)]
    #[param(value_type = Option<String>, example = "text")]
    numbers: NumbersAs,
    /// The `next` of the page before.
    after: Option<String>,
    /// From 1 to 100, which is the default.
    limit: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum NumbersAs {
    #[default]
    Json,
    Text,
}

/// The variables of a process instance.
#[derive(ToSchema)]
#[allow(dead_code)] // Only for the description: the answer is written directly.
struct Variables {
    /// By name.
    variables: BTreeMap<String, VariableSchema>,
    /// If there are more: the value for `after`.
    #[schema(nullable = false)]
    next: Option<String>,
}

/// A variable of an answer.
#[derive(ToSchema)]
#[schema(as = Variable)]
#[allow(dead_code)] // Only for the description.
struct VariableSchema {
    /// `null`, `bool`, `string`, `number`, `decimal`, `date`, `datetime` or `json`. Whether a
    /// result is a `number` or a `decimal` depends on its value.
    #[schema(rename = "type")]
    kind: String,
    /// Only with `values=true`. Plain JSON; a `decimal`, `date` and `datetime` is a text.
    #[schema(value_type = Option<serde_json::Value>)]
    value: (),
    /// Set if a decimal or a date inside of a `json` value has become a text.
    #[schema(nullable = false)]
    converted: Option<bool>,
    /// In bytes, as the limits count it. Only without the value.
    #[schema(nullable = false)]
    size: Option<i64>,
    /// Why the value is missing with `values=true`: `too-large` for an answer, or
    /// `unreadable`.
    #[schema(nullable = false)]
    omitted: Option<String>,
}

/// Reads the variables of a process instance, sorted by name. After its end, these are
/// the final ones.
///
/// Variables that belong to a single task are not listed. One answer has at most 16 MiB
/// of variables, so with values it can have fewer than `limit`.
#[utoipa::path(
    get, path = "/api/v1/process-instances/{id}/variables", operation_id = "getProcessInstanceVariables", tag = "process instances",
    params(("id" = Uuid, Path), Wanted),
    responses(
        (status = 200, description = "The variables", body = Variables),
        (status = 404, description = "`no-such-instance`", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn variables(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    Parameters(wanted): Parameters<Wanted>,
) -> Answer {
    let limit = wanted.limit.unwrap_or(MAX_VARIABLES);
    if !(1..=MAX_VARIABLES).contains(&limit) {
        return Err(Problem::malformed("'limit' must be from 1 to 100."));
    }
    let after = wanted.after.as_deref().map(from_cursor).transpose()?;
    let query = VariableQuery {
        with_values: wanted.values,
        numbers: match wanted.numbers {
            NumbersAs::Json => Numbers::Json,
            NumbersAs::Text => Numbers::Text,
        },
        after,
        limit,
        max_len: api.limits.max_variables,
    };
    let services = api.services();
    let plan = services.variables(api.caller(), id, query).await?;
    // Before the values are read.
    let mut share = room(&api.answers, client, plan.memory(), &api.limits).await?;
    let page = services.variable_page(api.caller(), plan).await?;
    let mut json = page.json;
    json.splice(0..0, *br#"{"variables":"#);
    if let Some(next) = page.next {
        // Only letters and digits.
        json.extend_from_slice(format!(r#","next":"{}""#, to_cursor(&next)).as_bytes());
    }
    json.push(b'}');
    json.shrink_to_fit();
    // It never needs more room than before, except for a few bytes.
    share.try_resize(json.len());
    Ok(held_answer(StatusCode::OK, json, share))
}

/// A cursor means nothing to clients (ADR-0068 point 3).
fn to_cursor(name: &str) -> String {
    name.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn from_cursor(cursor: &str) -> Result<String, Problem> {
    let name = || {
        let bytes = cursor.as_bytes().chunks(2).map(|pair| {
            let digit = |at| char::from(*pair.get(at)?).to_digit(16);
            u8::try_from(digit(0)? * 16 + digit(1)?).ok()
        });
        let name = String::from_utf8(bytes.collect::<Option<_>>()?).ok()?;
        // PostgreSQL refuses this character in every text.
        (!name.contains('\0')).then_some(name)
    };
    name().ok_or_else(|| Problem::malformed("'after' is not a 'next' of an earlier answer."))
}

#[cfg(test)]
mod tests {
    use super::{from_cursor, to_cursor};

    #[test]
    fn a_cursor_returns_the_name() {
        for name in ["", "a", "größe \"x\""] {
            assert_eq!(from_cursor(&to_cursor(name)).expect("a name"), name);
        }
        for wrong in ["a", "xy", "ff", "00", "ä", "+1"] {
            assert!(from_cursor(wrong).is_err(), "{wrong}");
        }
    }
}
