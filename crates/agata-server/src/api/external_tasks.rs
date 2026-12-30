//! External tasks: what a worker does with them (ADR-0067).
//!
//! A request that waits for a task keeps nothing but its [`FetchQuery`]: its share of
//! the memory for requests is given back as soon as it is read. So the texts in it have
//! a limit of their own.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use agata_engine::model::identifier::{self, IdentifierError};
use agata_engine::runtime::Completed;
use agata_engine::services::{
    ChangedLock, Completion, DefinitionRef, ExternalTaskFilter, FetchQuery, ListedExternalTask,
    LockChange, LockedTask, MAX_TASK_RETRIES, TopicQuery,
};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use tokio::time::Instant;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::idempotency::{KeyOfHead, to_answer};
use super::lists::{Direction, Paging, Yes, check_filters, check_text, yes};
use super::types::{
    ChangedInstance, Definition, NewVariableSchema, NumbersAs, VariableSchema, camel_case,
};
use super::{Answer, Api, Id, Parameters, changed};
use crate::http::body::{Bodies, Parsed, at_most, from_json, reserve};
use crate::http::held_answer;
use crate::http::limits::{Client, Share};
use crate::http::problem::{Details, Problem};

/// The most tasks of one answer, as in every list.
const MAX_TASKS: usize = 100;
const MAX_TOPICS: usize = 100;
/// For each topic.
const MAX_NAMES: usize = 100;

/// The longest ID of a worker in bytes, as in Camunda 7.
const MAX_WORKER: usize = 255;

/// All topics and names of variables of one request in bytes. It keeps them while it
/// waits, and there can be many.
const MAX_TEXTS: usize = 32 * 1024;

/// What a name takes besides its text.
const NAME: usize = 32;

/// The longest body of a request that has only names and numbers. All names together can
/// have [`MAX_TEXTS`], and JSON can write each of their bytes as six.
const MAX_SMALL_BODY: usize = 256 * 1024;

/// The longest body for setting retries: it has one number.
const MAX_RETRIES_BODY: usize = 1024;

/// What a text takes in memory besides its bytes, while the list with it grows.
const TEXT_MEMORY: usize = 3 * size_of::<String>();

const MAX_WAIT: u64 = 60_000;

/// The longest lock and pause: a year of 365 days, in milliseconds.
const MAX_LOCK: u64 = 365 * 24 * 60 * 60 * 1_000;

/// What a worker wants to do.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchRequest {
    /// Who asks. Only the same worker can change the tasks that it gets, so every program
    /// needs its own ID. At most 255 bytes.
    worker_id: String,
    /// From 1, which is the default, to 100.
    #[schema(value_type = Option<usize>, nullable = false)]
    #[serde(default = "one")]
    max_tasks: usize,
    /// How many milliseconds to wait if there is no task, at most 60,000. By default the
    /// answer comes at once.
    #[schema(value_type = Option<u64>, nullable = false)]
    #[serde(default)]
    wait_timeout: u64,
    /// `text` returns every number as text, also those inside of a `json` value.
    /// Otherwise JavaScript rounds whole numbers above 2^53.
    #[schema(value_type = Option<String>, nullable = false, example = "text")]
    #[serde(default)]
    numbers: NumbersAs,
    /// From 1 to 100 topics, each one once.
    #[serde(deserialize_with = "at_most::<_, _, { MAX_TOPICS + 1 }>")]
    topics: Vec<WantedTopic>,
}

fn one() -> usize {
    1
}

/// Tasks that a worker can do.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WantedTopic {
    topic: String,
    /// For how many milliseconds nobody else gets the task, at most 365 days.
    lock_duration: u64,
    /// The names of the variables that the worker needs, at most 100. Without it, all that
    /// the task sees.
    #[schema(nullable = false)]
    #[serde(default, deserialize_with = "names")]
    variables: Option<Vec<String>>,
}

fn names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
    #[derive(Deserialize)]
    struct Names(#[serde(deserialize_with = "at_most::<_, _, { MAX_NAMES + 1 }>")] Vec<String>);

    let names = Option::<Names>::deserialize(deserializer)?;
    Ok(names.map(|names| names.0))
}

/// The tasks that a worker has now.
#[derive(ToSchema)]
#[allow(dead_code)] // Only for the description: the answer is written directly.
struct FetchedTasks {
    /// The highest priority first, then the oldest. Empty if there are none.
    tasks: Vec<ExternalTaskSchema>,
}

/// An external task that a worker has locked.
#[derive(ToSchema)]
#[schema(as = ExternalTask)]
#[allow(dead_code)] // Only for the description.
struct ExternalTaskSchema {
    #[schema(inline)]
    #[serde(flatten)]
    task: ExternalTask<'static>,
    /// What the task sees, by name. Its own variables, such as those of its input
    /// parameters, hide those of the process instance.
    variables: BTreeMap<String, VariableSchema>,
}

/// The task itself.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ExternalTask<'a> {
    id: Uuid,
    topic: &'a str,
    worker_id: &'a str,
    /// Until then, nobody else gets the task.
    #[schema(value_type = String, format = DateTime)]
    lock_expires_at: Timestamp,
    process_instance_id: Uuid,
    definition: Definition,
    element_id: &'a str,
    business_key: Option<&'a str>,
    priority: i32,
    /// What is left after the last failure. `null` if there was none.
    retries: Option<i32>,
    /// Of the last failure.
    error_message: Option<&'a str>,
    /// Fields of this object whose expression in the model gave no value: `priority`.
    not_set: Vec<String>,
    #[schema(value_type = String, format = DateTime)]
    created_at: Timestamp,
    /// Set if there are so many variables that some are not even named here.
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    more_variables: bool,
}

impl<'a> From<&'a LockedTask> for ExternalTask<'a> {
    fn from(task: &'a LockedTask) -> Self {
        Self {
            id: task.id,
            topic: &task.topic,
            worker_id: &task.worker,
            lock_expires_at: task.lock_expires_at,
            process_instance_id: task.instance,
            definition: task.definition.clone().into(),
            element_id: &task.element,
            business_key: task.business_key.as_deref(),
            priority: task.priority,
            retries: task.retries,
            error_message: task.error_message.as_deref(),
            not_set: task.not_set.iter().map(|name| camel_case(name)).collect(),
            created_at: task.created_at,
            more_variables: task.more_variables,
        }
    }
}

const BEGIN: &[u8] = br#"{"tasks":["#;
const VARIABLES: &[u8] = br#","variables":"#;
const END: &[u8] = b"]}";

/// The task as JSON, without the end of the object. This never fails: all keys are texts.
fn head(task: &LockedTask) -> Vec<u8> {
    let mut json = serde_json::to_vec(&ExternalTask::from(task)).unwrap_or_default();
    json.pop();
    json
}

/// The bytes of a task in the answer without its variables and without the comma
/// after it. `moreVariables` is only known later.
fn task_len(task: &LockedTask) -> usize {
    const MORE: usize = r#","moreVariables":true"#.len();
    head(task).len() + MORE + VARIABLES.len() + 1
}

/// Checks a name from outside.
fn name(field: &str, name: &str, max: usize) -> Result<(), Problem> {
    let wrong = |error: IdentifierError| {
        Problem::malformed(format!("A text in '{field}' cannot be used: {error}."))
    };
    identifier::check_exact(name, max).map_err(wrong)
}

/// A number of milliseconds.
fn time(field: &str, millis: u64, least: u64, most: u64) -> Result<Duration, Problem> {
    if (least..=most).contains(&millis) {
        Ok(Duration::from_millis(millis))
    } else {
        Err(Problem::malformed(format!(
            "'{field}' must be from {least} to {most} milliseconds."
        )))
    }
}

/// The most memory for reading a request: its texts, once more while one is read, and the
/// lists with them, which end after [`MAX_TOPICS`] and [`MAX_NAMES`].
fn fetch_memory(text: &str) -> usize {
    // With the names of the fields.
    let kept = (MAX_TOPICS + 1) * (MAX_NAMES + 6);
    let texts = text.bytes().filter(|byte| *byte == b'"').count() / 2;
    2 * text.len() + TEXT_MEMORY * texts.min(kept)
}

fn parse_fetch(
    text: &str,
    share: &mut Share,
    api: &Api,
    max_name: usize,
) -> Result<FetchQuery, Problem> {
    reserve(share, fetch_memory(text), api.bodies.max_memory())?;
    let request: FetchRequest = from_json(text)?;
    name("workerId", &request.worker_id, MAX_WORKER)?;
    if !(1..=MAX_TASKS).contains(&request.max_tasks) {
        return Err(Problem::malformed("'maxTasks' must be from 1 to 100."));
    }
    let wait = time("waitTimeout", request.wait_timeout, 0, MAX_WAIT)?;
    if !(1..=MAX_TOPICS).contains(&request.topics.len()) {
        return Err(Problem::malformed(
            "'topics' must have from 1 to 100 entries.",
        ));
    }
    let mut texts = 0;
    let mut different = HashSet::new();
    for topic in &request.topics {
        name("topic", &topic.topic, max_name)?;
        if !different.insert(&topic.topic) {
            return Err(Problem::malformed("'topics' has a topic twice."));
        }
        texts += topic.topic.len() + NAME;
        let variables = topic.variables.as_deref().unwrap_or_default();
        if variables.len() > MAX_NAMES {
            return Err(Problem::malformed(
                "'variables' of a topic can have at most 100 names.",
            ));
        }
        for variable in variables {
            name("variables", variable, max_name)?;
            texts += variable.len() + NAME;
        }
    }
    if texts > MAX_TEXTS {
        return Err(Problem::malformed(format!(
            "All 'topics' with the names of their 'variables' are longer than {MAX_TEXTS} bytes, with {NAME} more for each name.",
        )));
    }
    let topics = request.topics.into_iter().map(|topic| {
        Ok(TopicQuery {
            lock: time("lockDuration", topic.lock_duration, 1, MAX_LOCK)?,
            topic: topic.topic,
            variables: topic.variables,
        })
    });
    Ok(FetchQuery {
        topics: topics.collect::<Result<_, Problem>>()?,
        worker: request.worker_id,
        max_tasks: request.max_tasks,
        numbers: request.numbers.into(),
        wait,
        max_len: api.limits.max_variables - BEGIN.len() - END.len(),
        max_memory: api.answers.max_each(),
        task_len,
    })
}

/// Locks tasks for a worker.
///
/// Without a task, the request waits for one as long as `waitTimeout` says. The answer can
/// come some seconds later, so the time limit of the HTTP client should be at least 20 s
/// longer. It has at most 16 MiB. What does not fit into it is not locked, but there is
/// always one task. A value that does not fit even then is left out, with `omitted`.
#[utoipa::path(
    post, path = "/api/v1/external-tasks/fetch-and-lock", operation_id = "fetchAndLockExternalTasks", tag = "external tasks",
    request_body = FetchRequest,
    responses(
        (status = 200, description = "The tasks, or an empty list if there is none in time", body = FetchedTasks),
        (status = 503, description = "`too-many-long-polls`: too many requests wait already. Other codes as for every request", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn fetch_and_lock(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    request: Request,
) -> Answer {
    let max_name = api
        .services()
        .deployment_options()
        .expressions
        .max_identifier_len;
    let own = api.clone();
    let parse = move |text: &str, share: &mut _| parse_fetch(text, share, &own, max_name);
    // The share ends here: whoever waits holds no memory that others need.
    let bodies = api.bodies.up_to(MAX_SMALL_BODY);
    let Parsed { value: query, .. } = bodies.read(client, request, parse).await?;
    let room = async |memory, end: Instant| {
        let left = || {
            let left = end.saturating_duration_since(Instant::now());
            left.min(api.limits.wait)
        };
        let turn = api.fetches.take(client, 1, left()).await?;
        let room = api.answers.take(client, memory, left()).await?;
        Some((turn, room))
    };
    let place = || api.long_polls.try_take(client, 1);
    let fetched = api
        .services()
        .fetch_and_lock(api.caller(), query, room, place);
    let (tasks, shares) = fetched.await?;
    let Some((turn, mut room)) = shares else {
        return changed(StatusCode::OK, &serde_json::json!({"tasks": []}));
    };
    drop(turn);
    let mut json = BEGIN.to_vec();
    for (place, task) in tasks.into_iter().enumerate() {
        if place > 0 {
            json.push(b',');
        }
        json.append(&mut head(&task));
        json.extend_from_slice(VARIABLES);
        json.extend_from_slice(&task.variables);
        json.push(b'}');
    }
    json.extend_from_slice(END);
    json.shrink_to_fit();
    // It never needs more room than before.
    room.set(json.len());
    Ok(held_answer(StatusCode::OK, json, room))
}

/// The result of a worker.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)] // Only for the description of `CompletionBody`.
pub struct ExternalCompletion {
    worker_id: String,
    /// Each one changes the variable of its name, or creates one in the process
    /// instance.
    variables: Option<BTreeMap<String, NewVariableSchema>>,
    /// Only the conditions and output parameters of the task see them. Then they are
    /// gone.
    local_variables: Option<BTreeMap<String, NewVariableSchema>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompletionBody<'a> {
    worker_id: String,
    #[serde(borrow, default)]
    variables: Option<&'a RawValue>,
    #[serde(borrow, default)]
    local_variables: Option<&'a RawValue>,
}

/// Completes a task, and the process goes on.
///
/// This also works after the lock has expired, as long as no other worker has got the
/// task.
#[utoipa::path(
    post, path = "/api/v1/external-tasks/{id}/complete", operation_id = "completeExternalTask", tag = "external tasks",
    params(("id" = Uuid, Path), ("Idempotency-Key" = Option<String>, Header, description = "Makes it safe to repeat the request: the same one with the same key within 24 hours gets the same answer, and nothing happens twice. 1 to 255 visible ASCII characters", min_length = 1, max_length = 255)),
    request_body = ExternalCompletion,
    responses(
        (status = 200, description = "The task is done", body = ChangedInstance),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = 409, description = "`task-not-locked`: another worker has the lock, or nobody", body = Details, content_type = "application/problem+json"),
        (status = 422, description = "`execution-failed`: the process cannot go on. The task still waits, with its lock. `idempotency-key-reused`: the key was used for another request", body = Details, content_type = "application/problem+json"),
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
        let body: CompletionBody<'_> = from_json(text)?;
        name("workerId", &body.worker_id, MAX_WORKER)?;
        let objects = [body.variables, body.local_variables];
        let [variables, local_variables] = reader.read_all(objects, body.worker_id.len(), share)?;
        let completion = Completion {
            worker: body.worker_id,
            variables,
            local_variables,
        };
        Ok((completion, key.map(|key| key.with_body(text))))
    };
    let Parsed {
        value: (completion, key),
        share,
    } = api.bodies.read(client, request, parse).await?;
    let answer =
        |completed: &Completed| to_answer(StatusCode::OK, &ChangedInstance::from(*completed));
    let services = api.services();
    let complete =
        |once| services.complete_external_task(api.caller(), id, completion, once, share);
    api.once(client, key, answer, complete).await
}

/// The task after a change of its lock.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ChangedTask {
    process_instance_id: Uuid,
    /// Until then, nobody else gets the task. `null` if everybody can have it.
    #[schema(value_type = Option<String>, format = DateTime)]
    lock_expires_at: Option<Timestamp>,
    /// `null` until the task has failed. With 0, no worker gets it.
    retries: Option<i32>,
}

impl From<ChangedLock> for ChangedTask {
    fn from(lock: ChangedLock) -> Self {
        Self {
            process_instance_id: lock.instance,
            lock_expires_at: lock.expires_at,
            retries: lock.retries,
        }
    }
}

/// What has gone wrong.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Failure {
    worker_id: String,
    /// How often the task can be tried again. With 0, no worker gets it any more.
    #[schema(minimum = 0)]
    retries: i32,
    /// After how many milliseconds a worker can get the task again; at once by default.
    #[schema(value_type = Option<u64>, nullable = false)]
    #[serde(default)]
    retry_timeout: u64,
    /// For people. More than 1 KiB is cut.
    error_message: Option<String>,
    /// Such as a stack trace. More than 64 KiB are cut.
    error_details: Option<String>,
}

/// Reports that a worker could not do a task.
///
/// The worker says how often it can be tried again. The process does not go on, and
/// nothing in it changes.
#[utoipa::path(
    post, path = "/api/v1/external-tasks/{id}/failure", operation_id = "failExternalTask", tag = "external tasks",
    params(("id" = Uuid, Path)),
    request_body = Failure,
    responses(
        (status = 200, description = "The failure is stored", body = ChangedTask),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = 409, description = "`task-not-locked`: another worker has the lock, or nobody", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn fail(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    request: Request,
) -> Answer {
    let parse = |text: &str, _: &mut _| {
        let failure: Failure = from_json(text)?;
        name("workerId", &failure.worker_id, MAX_WORKER)?;
        if failure.retries < 0 {
            return Err(Problem::malformed("'retries' must not be negative."));
        }
        for (field, text) in [
            ("errorMessage", &failure.error_message),
            ("errorDetails", &failure.error_details),
        ] {
            // PostgreSQL refuses this character in every text.
            if text.as_ref().is_some_and(|text| text.contains('\0')) {
                let detail = format!("'{field}' has the character U+0000.");
                return Err(Problem::malformed(detail));
            }
        }
        Ok(LockChange::Fail {
            pause: time("retryTimeout", failure.retry_timeout, 0, MAX_LOCK)?,
            worker: failure.worker_id,
            retries: failure.retries,
            message: failure.error_message,
            details: failure.error_details,
        })
    };
    change(&api, &api.bodies, client, id, request, parse).await
}

/// More time for a worker.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockExtension {
    worker_id: String,
    /// The lock ends so many milliseconds from now, at most 365 days.
    lock_duration: u64,
}

/// Gives a worker more time for a task.
///
/// The lock must not have expired.
#[utoipa::path(
    post, path = "/api/v1/external-tasks/{id}/extend-lock", operation_id = "extendExternalTaskLock", tag = "external tasks",
    params(("id" = Uuid, Path)),
    request_body = LockExtension,
    responses(
        (status = 200, description = "The lock ends later", body = ChangedTask),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = 409, description = "`task-not-locked`: another worker has the lock, or nobody. `lock-expired`: the worker had it, but its time is over", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn extend_lock(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    request: Request,
) -> Answer {
    let parse = |text: &str, _: &mut _| {
        let extension: LockExtension = from_json(text)?;
        name("workerId", &extension.worker_id, MAX_WORKER)?;
        Ok(LockChange::Extend {
            lock: time("lockDuration", extension.lock_duration, 1, MAX_LOCK)?,
            worker: extension.worker_id,
        })
    };
    let bodies = api.bodies.up_to(MAX_SMALL_BODY);
    change(&api, &bodies, client, id, request, parse).await
}

/// Takes a task away from its worker, so that everybody can get it at once.
///
/// This needs no worker, because it helps with one that is gone. The number of retries
/// stays as it is, so a task with 0 retries still waits. If nobody has the lock, nothing
/// changes.
#[utoipa::path(
    post, path = "/api/v1/external-tasks/{id}/unlock", operation_id = "unlockExternalTask", tag = "external tasks",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Nobody has the lock", body = ChangedTask),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn unlock(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
) -> Answer {
    change_lock(&api, client, id, LockChange::Unlock, ()).await
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct WantedExternalTasks {
    /// The tasks of one process instance. Alone or with `failed`.
    process_instance_id: Option<Uuid>,
    /// Only `true`: tasks with 0 retries, which no worker gets any more. Alone, or with one
    /// of the other two.
    #[param(value_type = Option<bool>)]
    failed: Option<Yes>,
    /// The tasks of this topic. Only with `failed`.
    topic: Option<String>,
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

/// An external task in a list.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ExternalTaskItem {
    id: Uuid,
    topic: String,
    /// The worker that has the task or had it last.
    worker_id: Option<String>,
    /// Until then, nobody else gets the task. After a failure, this is the end of its pause.
    #[schema(value_type = Option<String>, format = DateTime)]
    lock_expires_at: Option<Timestamp>,
    process_instance_id: Uuid,
    definition: Definition,
    element_id: String,
    business_key: Option<String>,
    priority: i32,
    /// `null` until the task has failed. With 0, no worker gets it until its retries are set.
    retries: Option<i32>,
    /// Of the last failure.
    error_message: Option<String>,
    /// Fields of this object whose expression in the model gave no value: `priority`.
    not_set: Vec<String>,
    #[schema(value_type = String, format = DateTime)]
    created_at: Timestamp,
}

impl From<ListedExternalTask> for ExternalTaskItem {
    fn from(row: ListedExternalTask) -> Self {
        let definition = DefinitionRef {
            id: row.definition,
            key: row.definition_key,
            version: row.definition_version,
        };
        Self {
            id: row.id,
            topic: row.topic,
            worker_id: row.worker,
            lock_expires_at: row.lock_expires_at,
            process_instance_id: row.instance,
            definition: definition.into(),
            element_id: row.element,
            business_key: row.business_key,
            priority: row.priority,
            retries: row.retries,
            error_message: row.error_message,
            not_set: row.not_set.iter().map(|name| camel_case(name)).collect(),
            created_at: row.created_at,
        }
    }
}

/// A part of the list of external tasks.
#[derive(Serialize, ToSchema)]
struct ExternalTaskPage {
    items: Vec<ExternalTaskItem>,
    /// If there can be more: the value for `after`. The last page has none.
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// Lists the external tasks that wait, are locked or have failed, in the order in which
/// they were created.
///
/// It locks nothing: workers get their tasks with `fetch-and-lock`.
#[utoipa::path(
    get, path = "/api/v1/external-tasks", operation_id = "listExternalTasks", tag = "external tasks",
    params(WantedExternalTasks),
    responses(
        (status = 200, description = "A page", body = ExternalTaskPage),
        (status = 400, description = "`malformed-request`, `invalid-cursor`: `after` belongs to other filters, another order or another version, so begin again. `filters-not-supported`: these filters do not go together", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Parameters(wanted): Parameters<WantedExternalTasks>,
) -> Answer {
    let instance = wanted.process_instance_id.map(|id| id.to_string());
    let filters = [
        ("failed", yes(wanted.failed)),
        ("processInstanceId", instance.as_deref()),
        ("topic", wanted.topic.as_deref()),
    ];
    check_filters(
        &filters,
        &[
            &["failed"],
            &["failed", "processInstanceId"],
            &["failed", "topic"],
            &["processInstanceId"],
        ],
    )?;
    let max_len = api
        .services()
        .deployment_options()
        .expressions
        .max_identifier_len;
    check_text("topic", wanted.topic.as_deref(), max_len)?;
    let after = wanted.after.as_deref();
    let list = "external-tasks";
    let paging = Paging::new(list, &filters, wanted.order, wanted.limit, after)?;
    let filter = match (wanted.failed, wanted.process_instance_id, wanted.topic) {
        (None, None, _) => ExternalTaskFilter::All,
        (None, Some(id), _) => ExternalTaskFilter::Instance(id),
        (Some(_), Some(id), _) => ExternalTaskFilter::FailedOfInstance(id),
        (Some(_), None, Some(topic)) => ExternalTaskFilter::FailedOfTopic(topic),
        (Some(_), None, None) => ExternalTaskFilter::Failed,
    };
    let (turn, room) = api.turn_for_list(client).await?;
    let page = api
        .services()
        .external_tasks(api.caller(), filter, paging.range, (turn, room));
    let (page, (turn, room)) = page.await?;
    drop(turn);
    let (items, next) = paging.answer(page);
    api.answer(StatusCode::OK, &ExternalTaskPage { items, next }, room)
}

/// How often a task can be tried from now on.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskRetries {
    /// With 0, no worker gets the task until this is set again.
    #[schema(minimum = 0, maximum = 10_000)]
    retries: i32,
}

/// Sets how often a task can be tried from now on.
///
/// This gives a task that has failed back to the workers. It needs no worker ID. A lock or a
/// pause that has not expired goes on; `unlock` ends it. The last error stays until the next
/// one.
#[utoipa::path(
    put, path = "/api/v1/external-tasks/{id}/retries", operation_id = "setExternalTaskRetries", tag = "external tasks",
    params(("id" = Uuid, Path)),
    request_body = TaskRetries,
    responses(
        (status = 200, description = "The task has these retries", body = ChangedTask),
        (status = 404, description = "`no-such-task`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn set_retries(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    request: Request,
) -> Answer {
    let parse = |text: &str, _: &mut _| {
        let TaskRetries { retries } = from_json(text)?;
        if !(0..=MAX_TASK_RETRIES).contains(&retries) {
            return Err(Problem::malformed(format!(
                "'retries' must be from 0 to {MAX_TASK_RETRIES}."
            )));
        }
        Ok(LockChange::SetRetries(retries))
    };
    let bodies = api.bodies.up_to(MAX_RETRIES_BODY);
    change(&api, &bodies, client, id, request, parse).await
}

async fn change(
    api: &Api,
    bodies: &Bodies,
    client: Client,
    id: Uuid,
    request: Request,
    parse: impl FnOnce(&str, &mut Share) -> Result<LockChange, Problem> + Send + 'static,
) -> Answer {
    let Parsed { value, share } = bodies.read(client, request, parse).await?;
    change_lock(api, client, id, value, share).await
}

/// Waits for the turn of the client first, so that nobody waits behind many changes of
/// another client.
async fn change_lock(
    api: &Api,
    client: Client,
    id: Uuid,
    change: LockChange,
    guard: impl Send + 'static,
) -> Answer {
    let turn = api.lock_changes.take(client, 1, api.limits.wait).await;
    let guard = (turn.ok_or_else(Problem::busy)?, guard);
    let changed_lock = api.services().change_lock(api.caller(), id, change, guard);
    changed(StatusCode::OK, &ChangedTask::from(changed_lock.await?))
}
