//! Process instances: starting, reading and canceling one.

use std::collections::BTreeMap;

use agata_engine::core::Start;
use agata_engine::model::identifier::IdentifierError;
use agata_engine::runtime::DeploymentOptions;
use agata_engine::services::{
    DefinitionRef, InstanceFilter, InstanceView, JobState, ListedInstance, NewInstance,
    READ_MEMORY, Started, States, VariableQuery, WaitingElement, WaitsFor, Which,
};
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
use super::types::{Definition, NewVariableSchema, NumbersAs, Reader, VariableSchema, state};
use super::{Answer, Api, Id, Parameters, changed};
use crate::http::body::{Parsed, from_json};
use crate::http::held_answer;
use crate::http::limits::{Client, Share};
use crate::http::problem::{Details, Problem};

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

/// The longest texts of a start, as for deployments and for the engine.
#[derive(Clone, Copy)]
struct MaxLen {
    definition_key: usize,
    business_key: usize,
}

impl MaxLen {
    fn new(options: &DeploymentOptions) -> Self {
        Self {
            definition_key: options.parse.limits.max_id_len,
            business_key: options.expressions.max_identifier_len,
        }
    }
}

fn parse(
    text: &str,
    share: &mut Share,
    reader: &Reader,
    max_len: MaxLen,
) -> Result<NewInstance, Problem> {
    let body: Body<'_> = from_json(text)?;
    let len = |text: &Option<String>| text.as_ref().map_or(0, String::len);
    if len(&body.definition_key) > max_len.definition_key {
        return Err(Problem::malformed(format!(
            "'definitionKey' is longer than {} bytes.",
            max_len.definition_key
        )));
    }
    if len(&body.business_key) > max_len.business_key {
        let max = max_len.business_key;
        return Err(Problem::business_key(&IdentifierError::TooLong { max }));
    }
    let kept = len(&body.definition_key) + len(&body.business_key);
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
        variables: reader.read(body.variables, kept, share)?,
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
/// It runs until everything in it waits. If the answer is lost, repeat the request with
/// the same `Idempotency-Key`. Without a key, look before you repeat it: it would start
/// another instance.
#[utoipa::path(
    post, path = "/api/v1/process-instances", operation_id = "startProcessInstance", tag = "process instances",
    params(("Idempotency-Key" = Option<String>, Header, description = "Makes it safe to repeat the request: the same one with the same key within 24 hours gets the same answer, and nothing happens twice. 1 to 255 visible ASCII characters", min_length = 1, max_length = 255)),
    request_body = InstanceRequest,
    responses(
        (status = 201, description = "It has started", body = StartedInstance),
        (status = 404, description = "`no-such-definition`", body = Details, content_type = "application/problem+json"),
        (status = 422, description = "`execution-failed`: nothing has started. `idempotency-key-reused`: the key was used for another request", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn start(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    request: Request,
) -> Answer {
    let reader = api.reader();
    let max_len = MaxLen::new(api.services().deployment_options());
    let key = KeyOfHead::of(&request)?;
    let parse = move |text: &str, share: &mut Share| {
        let new = parse(text, share, &reader, max_len)?;
        Ok((new, key.map(|key| key.with_body(text))))
    };
    let Parsed {
        value: (new, key),
        share,
    } = api.bodies.read(client, request, parse).await?;
    let answer = |started: &Started| {
        let completed = started.completed;
        let answer = StartedInstance {
            id: completed.instance,
            definition_id: started.definition,
            state: state(completed),
            stuck: completed.stuck,
        };
        to_answer(StatusCode::CREATED, &answer)
    };
    let services = api.services();
    let start = |once| services.start(api.caller(), new, once, share);
    api.once(client, key, answer, start).await
}

/// How to cancel a process instance. There is nothing to say yet.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Cancellation {}

/// A process instance that was canceled.
#[derive(Serialize, ToSchema)]
struct CanceledInstance {
    id: Uuid,
    /// Always `terminated`.
    #[schema(value_type = String)]
    state: &'static str,
}

/// Cancels a process instance: it ends at once, and nothing in it goes on.
///
/// The body can be left out.
#[utoipa::path(
    post, path = "/api/v1/process-instances/{id}/cancel", operation_id = "cancelProcessInstance", tag = "process instances",
    params(("id" = Uuid, Path)),
    request_body = Option<Cancellation>,
    responses(
        (status = 200, description = "It has ended", body = CanceledInstance),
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
            from_json::<Cancellation>(text)?;
        }
        Ok(())
    };
    api.bodies.read(client, request, parse).await?;
    let canceled = api.services().cancel(api.caller(), id).await?;
    let answer = CanceledInstance {
        id: canceled.instance,
        state: "terminated",
    };
    changed(StatusCode::OK, &answer)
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

/// The job that goes on behind an async boundary, or when a timer fires. In the list of jobs,
/// also one that starts a process at a time.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// `async`, `timer` or `timer_start`. There can be more in later versions.
    kind: String,
    /// Of a timer: when it fires. This time stays, also if the attempt fails and is
    /// repeated later. It can be in the past.
    #[schema(value_type = Option<String>, format = DateTime, nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    due_at: Option<Timestamp>,
    /// The attempts that are left. With 0, nobody runs the job until its retries are set.
    retries: i32,
    /// Jobs with a higher number run first: `camunda:jobPriority` of the element, else of the
    /// process, else 0. About every tenth job is the one that has waited longest instead.
    priority: i32,
    /// When it runs, or has run, at the earliest. `null` if it runs right now or has no
    /// attempts left.
    #[schema(value_type = Option<String>, format = DateTime)]
    next_attempt_at: Option<Timestamp>,
    /// Why the last attempt has failed, or why the job could not run for some time.
    error: Option<JobError>,
}

/// The error of a job. It has no values of variables.
#[derive(Serialize, ToSchema)]
pub struct JobError {
    /// `execution-failed`, `instance-too-large`, `instance-too-slow`, `node-cannot-run`,
    /// `lease-lost`, `schedule-damaged` or `internal-error`. With `busy` or `database`, no attempt has failed,
    /// but the job could not run several times in a row. There can be more in later
    /// versions.
    code: String,
    message: String,
}

impl From<JobState> for Job {
    fn from(job: JobState) -> Self {
        Self {
            kind: job.kind,
            due_at: job.planned_at,
            retries: job.retries,
            priority: job.priority,
            next_attempt_at: job.next_attempt_at,
            error: job.error.map(|error| JobError {
                code: error.code,
                message: error.message,
            }),
        }
    }
}

/// An element that waits.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    /// If it waits for a `worker`, `user`, `job` or `timer`, also the ID of the task or job.
    id: Uuid,
    element_id: String,
    /// As in BPMN, such as `userTask`.
    element_type: String,
    /// `worker`, `user`, `job`, `timer`, `message`, or `paths` that have not arrived yet at a parallel join.
    /// There can be more in later versions.
    #[schema(value_type = String)]
    waits_for: &'static str,
    /// Of a boundary event: the `id` of the activity where it waits, until the activity ends.
    #[serde(skip_serializing_if = "Option::is_none")]
    attached_to: Option<Uuid>,
    /// Of an external task.
    #[serde(skip_serializing_if = "Option::is_none")]
    topic: Option<String>,
    /// If it waits for a `message`: the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    message_name: Option<String>,
    /// If it waits for a `job` or a `timer`.
    #[serde(skip_serializing_if = "Option::is_none")]
    job: Option<Job>,
    /// Of a join: the sequence flows that are still missing, at most 20. Not there if
    /// they are not known, for example because this server cannot use the definition.
    #[serde(skip_serializing_if = "Option::is_none")]
    missing_flows: Option<Vec<String>>,
    /// Whether more flows are missing than those in `missingFlows`.
    #[serde(skip_serializing_if = "Option::is_none")]
    more_missing_flows: Option<bool>,
}

impl From<WaitingElement> for Waiting {
    fn from(waiting: WaitingElement) -> Self {
        let (mut topic, mut message_name, mut job, mut missing) = (None, None, None, None);
        let waits_for = match waiting.waits_for {
            WaitsFor::Worker { topic: of_task } => {
                topic = of_task;
                "worker"
            }
            WaitsFor::User => "user",
            WaitsFor::Job(state) => {
                job = state.map(Job::from);
                "job"
            }
            WaitsFor::Timer(state) => {
                job = state.map(Job::from);
                "timer"
            }
            WaitsFor::Message { name } => {
                message_name = name;
                "message"
            }
            WaitsFor::Paths { missing: flows } => {
                missing = flows;
                "paths"
            }
            _ => "unknown",
        };
        Self {
            id: waiting.id,
            element_id: waiting.element,
            element_type: waiting.element_type,
            waits_for,
            attached_to: waiting.attached_to,
            topic,
            message_name,
            job,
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
    let room = api.room(client, READ_MEMORY).await?;
    let (instance, room) = api.services().instance(api.caller(), id, room).await?;
    api.answer(StatusCode::OK, &Instance::from(instance), room)
}

/// The states of an instance that a list can be filtered by.
#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum WantedState {
    Active,
    Completed,
    Terminated,
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct WantedInstances {
    /// `active`, `completed` or `terminated`. Alone, or with one of the next three.
    #[param(inline)]
    state: Option<WantedState>,
    /// All versions of a process: its ID in the model.
    definition_key: Option<String>,
    /// One version of a process.
    definition_id: Option<Uuid>,
    /// Exactly this one.
    business_key: Option<String>,
    /// Only `true`: those with a job or an external task that has no retries left. Not with
    /// other filters.
    #[param(value_type = Option<bool>)]
    failed: Option<Yes>,
    /// Only `true`: those that can never go on, because only joins wait that nothing can
    /// reach. Not with other filters.
    #[param(value_type = Option<bool>)]
    stuck: Option<Yes>,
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

/// A process instance in a list. What it waits for is in the instance itself.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct InstanceItem {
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
}

impl From<ListedInstance> for InstanceItem {
    fn from(row: ListedInstance) -> Self {
        let definition = DefinitionRef {
            id: row.definition,
            key: row.definition_key,
            version: row.definition_version,
        };
        Self {
            id: row.id,
            definition: definition.into(),
            business_key: row.business_key,
            state: row.state,
            started_at: row.started_at,
            ended_at: row.ended_at,
            stuck: row.stuck,
        }
    }
}

/// A part of the list of process instances.
#[derive(Serialize, ToSchema)]
struct InstancePage {
    items: Vec<InstanceItem>,
    /// If there can be more: the value for `after`. The last page has none.
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// Lists process instances, also those that have ended, in the order in which they were
/// created.
///
/// `state` can be combined with `definitionKey`, `definitionId` or `businessKey`. No other
/// filters go together.
#[utoipa::path(
    get, path = "/api/v1/process-instances", operation_id = "listProcessInstances", tag = "process instances",
    params(WantedInstances),
    responses(
        (status = 200, description = "A page", body = InstancePage),
        (status = 400, description = "`malformed-request`, `invalid-cursor`: `after` belongs to other filters, another order or another version, so begin again. `filters-not-supported`: these filters do not go together", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Parameters(wanted): Parameters<WantedInstances>,
) -> Answer {
    let definition_id = wanted.definition_id.map(|id| id.to_string());
    let filters = [
        ("definitionKey", wanted.definition_key.as_deref()),
        ("definitionId", definition_id.as_deref()),
        ("businessKey", wanted.business_key.as_deref()),
        (
            "state",
            wanted.state.map(|state| match state {
                WantedState::Active => "active",
                WantedState::Completed => "completed",
                WantedState::Terminated => "terminated",
            }),
        ),
        ("failed", yes(wanted.failed)),
        ("stuck", yes(wanted.stuck)),
    ];
    check_filters(
        &filters,
        &[
            &["state"],
            &["definitionKey"],
            &["definitionKey", "state"],
            &["definitionId"],
            &["definitionId", "state"],
            &["businessKey"],
            &["businessKey", "state"],
            &["failed"],
            &["stuck"],
        ],
    )?;
    let max_len = MaxLen::new(api.services().deployment_options());
    let WantedInstances {
        definition_key,
        business_key,
        ..
    } = &wanted;
    check_text(
        "definitionKey",
        definition_key.as_deref(),
        max_len.definition_key,
    )?;
    check_text("businessKey", business_key.as_deref(), max_len.business_key)?;
    let after = wanted.after.as_deref();
    let list = "process-instances";
    let paging = Paging::new(list, &filters, wanted.order, wanted.limit, after)?;
    let states = match wanted.state {
        None => States::All,
        Some(WantedState::Active) => States::Active,
        Some(WantedState::Completed) => States::Completed,
        Some(WantedState::Terminated) => States::Terminated,
    };
    // At most one of these is there.
    let filter = if wanted.failed.is_some() {
        InstanceFilter::Failed
    } else if wanted.stuck.is_some() {
        InstanceFilter::Stuck
    } else if let Some(key) = wanted.definition_key {
        InstanceFilter::Key(key, states)
    } else if let Some(id) = wanted.definition_id {
        InstanceFilter::Definition(id, states)
    } else if let Some(key) = wanted.business_key {
        InstanceFilter::BusinessKey(key, states)
    } else {
        InstanceFilter::State(states)
    };
    let (turn, room) = api.turn_for_list(client).await?;
    let page = api
        .services()
        .instances(api.caller(), filter, paging.range, (turn, room));
    let (page, (turn, room)) = page.await?;
    drop(turn);
    let (items, next) = paging.answer(page);
    api.answer(StatusCode::OK, &InstancePage { items, next }, room)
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

/// Reads the variables of a process instance, sorted by name. After its end, these are
/// the final ones.
///
/// Variables that belong to a single task are not listed. One answer has at most 16 MiB
/// of variables, so with values it can have fewer than `limit`. All of it is of the same
/// moment.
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
        numbers: wanted.numbers.into(),
        after,
        limit,
        max_len: api.limits.max_variables,
        max_memory: api.answers.max_each(),
    };
    let room = async |memory| api.room(client, memory).await.ok();
    let page = api.services().variables(api.caller(), id, query, room);
    let (page, mut share) = page.await?;
    let mut json = page.json;
    json.splice(0..0, *br#"{"variables":"#);
    if let Some(next) = page.next {
        // Only letters and digits.
        json.extend_from_slice(format!(r#","next":"{}""#, to_cursor(&next)).as_bytes());
    }
    json.push(b'}');
    json.shrink_to_fit();
    // It never needs more room than before, except for a few bytes.
    share.set(json.len());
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
    use std::net::SocketAddr;

    use agata_engine::runtime::DeploymentOptions;
    use agata_engine::variable::reading_memory;
    use serde_json::json;

    use super::{MaxLen, Reader, from_cursor, parse, to_cursor};
    use crate::http::limits::Shares;

    /// Everything that is kept of a request counts, not only its variables.
    #[test]
    fn the_keys_count_with_the_variables() {
        let options = DeploymentOptions::default();
        let max_len = MaxLen::new(&options);
        let reader = Reader {
            options: options.expressions,
            max_memory: 100_000,
        };
        let shares = Shares::new((100_000, 100_000));
        let client = SocketAddr::from(([127, 0, 0, 1], 1)).into();
        let (definition, business) = ("d".repeat(200), "b".repeat(1_000));
        let variables = json!({"a": {"value": 1}});
        for (variables, memory) in [
            (Some(&variables), reading_memory(&variables.to_string())),
            (None, 0),
        ] {
            let mut body = json!({"definitionKey": definition, "businessKey": business});
            if let Some(variables) = variables {
                body["variables"] = variables.clone();
            }
            let mut share = shares.try_take(client, 50_000).expect("room");
            let new = parse(&body.to_string(), &mut share, &reader, max_len);
            new.expect("a start");
            assert_eq!(share.amount(), 1_200 + memory);
        }
        assert!(shares.is_unused());
    }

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
