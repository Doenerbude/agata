//! Jobs, which go on behind async boundaries (ADR-0066).

use agata_engine::services::{JobFilter, ListedJob, MAX_JOB_RETRIES};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::instances::Job;
use super::lists::{Direction, Paging, Yes, check_filters, yes};
use super::types::Definition;
use super::{Answer, Api, Id, Parameters, changed};
use crate::http::body::{Parsed, from_json};
use crate::http::limits::{Client, Share};
use crate::http::problem::{Details, Problem};

/// The longest body: it has one number.
const MAX_BODY: usize = 1024;

/// How often a job is tried from now on.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct JobRetries {
    /// With the next attempt. With 0, nobody runs the job until this is set again.
    #[schema(minimum = 0, maximum = 10_000)]
    retries: i32,
}

/// A job after a change.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ChangedJob {
    id: Uuid,
    /// `null` for a job that will start an instance.
    process_instance_id: Option<Uuid>,
    retries: i32,
}

/// Sets how often a job is tried from now on, and makes it due at once.
///
/// This starts a job again that has no attempts left. Its last error stays until the next
/// one. The ID of a job is that of the waiting element in the process instance. Of a timer
/// that starts a process, only this one start is tried again; the next ones have jobs of
/// their own.
#[utoipa::path(
    put, path = "/api/v1/jobs/{id}/retries", operation_id = "setJobRetries", tag = "jobs",
    params(("id" = Uuid, Path)),
    request_body = JobRetries,
    responses(
        (status = 200, description = "The job has these retries", body = ChangedJob),
        (status = 404, description = "`no-such-job`: it never existed, or it is done", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn set_retries(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
    request: Request,
) -> Answer {
    let parse = |text: &str, _: &mut Share| {
        let JobRetries { retries } = from_json(text)?;
        if !(0..=MAX_JOB_RETRIES).contains(&retries) {
            return Err(Problem::malformed(format!(
                "'retries' must be from 0 to {MAX_JOB_RETRIES}."
            )));
        }
        Ok(retries)
    };
    let bodies = api.bodies.up_to(MAX_BODY);
    let Parsed { value, share } = bodies.read(client, request, parse).await?;
    // Changes of locks and of jobs share their turns, because they share a connection.
    let turn = api.lock_changes.take(client, 1, api.limits.wait).await;
    let guard = (turn.ok_or_else(Problem::busy)?, share);
    let services = api.services();
    let job = services.set_job_retries(api.caller(), id, value, guard);
    let job = job.await?;
    let answer = ChangedJob {
        id,
        process_instance_id: job.instance,
        retries: job.retries,
    };
    changed(StatusCode::OK, &answer)
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct WantedJobs {
    /// The jobs of one process instance. Alone or with `failed`.
    process_instance_id: Option<Uuid>,
    /// Only `true`: jobs with 0 retries, which nobody runs until their retries are set.
    /// Alone or with `processInstanceId`.
    #[param(value_type = Option<bool>)]
    failed: Option<Yes>,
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

/// A job in a list.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct JobItem {
    /// Also the ID of the waiting element in the process instance, if there is one.
    id: Uuid,
    /// `null` for a job that will start an instance: `timer_start`.
    process_instance_id: Option<Uuid>,
    definition: Option<Definition>,
    /// The element that waits, or the start event of a `timer_start`.
    element_id: Option<String>,
    #[schema(inline)]
    #[serde(flatten)]
    job: Job,
    #[schema(value_type = String, format = DateTime)]
    created_at: Timestamp,
}

impl From<ListedJob> for JobItem {
    fn from(job: ListedJob) -> Self {
        Self {
            id: job.id,
            process_instance_id: job.instance,
            definition: job.definition.map(Definition::from),
            element_id: job.element,
            job: job.state.into(),
            created_at: job.created_at,
        }
    }
}

/// A part of the list of jobs.
#[derive(Serialize, ToSchema)]
struct JobPage {
    items: Vec<JobItem>,
    /// If there can be more: the value for `after`. The last page has none.
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// Lists the jobs that wait, run or have failed, in the order in which they were created.
///
/// A job that is done is gone.
#[utoipa::path(
    get, path = "/api/v1/jobs", operation_id = "listJobs", tag = "jobs",
    params(WantedJobs),
    responses(
        (status = 200, description = "A page", body = JobPage),
        (status = 400, description = "`malformed-request`, `invalid-cursor`: `after` belongs to other filters, another order or another version, so begin again. `filters-not-supported`: these filters do not go together", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Parameters(wanted): Parameters<WantedJobs>,
) -> Answer {
    let instance = wanted.process_instance_id.map(|id| id.to_string());
    let filters = [
        ("failed", yes(wanted.failed)),
        ("processInstanceId", instance.as_deref()),
    ];
    check_filters(
        &filters,
        &[
            &["failed"],
            &["failed", "processInstanceId"],
            &["processInstanceId"],
        ],
    )?;
    let after = wanted.after.as_deref();
    let paging = Paging::new("jobs", &filters, wanted.order, wanted.limit, after)?;
    let filter = match (wanted.failed, wanted.process_instance_id) {
        (None, None) => JobFilter::All,
        (None, Some(id)) => JobFilter::Instance(id),
        (Some(_), None) => JobFilter::Failed,
        (Some(_), Some(id)) => JobFilter::FailedOfInstance(id),
    };
    let (turn, room) = api.turn_for_list(client).await?;
    let page = api
        .services()
        .jobs(api.caller(), filter, paging.range, (turn, room));
    let (page, (turn, room)) = page.await?;
    drop(turn);
    let (items, next) = paging.answer(page);
    api.answer(StatusCode::OK, &JobPage { items, next }, room)
}
