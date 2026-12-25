//! Jobs, which go on behind async boundaries (ADR-0066).

use agata_engine::services::MAX_JOB_RETRIES;
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{Answer, Api, Id, changed};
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
    process_instance_id: Option<Uuid>,
    retries: i32,
}

/// Sets how often a job is tried from now on, and makes it due at once.
///
/// This starts a job again that has no attempts left. Its last error stays until the next
/// one. The ID of a job is that of the waiting element in the process instance.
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
