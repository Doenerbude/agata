//! Jobs: what somebody can do with one that has failed (JOB-5, ADR-0066 point 6).

use std::time::Duration;

use agata_store_pg::job::{self as rows, SetRetries};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use super::external_tasks::{End, PAUSE};
use super::{Caller, READ_LIMIT, ServiceError, Services};
use crate::core::STORED_FORMAT;
use crate::runtime::KINDS;

/// The most attempts that a job can get.
pub const MAX_JOB_RETRIES: i32 = 10_000;

/// A job after a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangedJob {
    pub instance: Option<Uuid>,
    /// The attempts that it has now.
    pub retries: i32,
}

impl Services {
    /// Gives a job so many attempts, from 0 to [`MAX_JOB_RETRIES`], and makes it due now, but a
    /// timer not before its time.
    /// An attempt that runs goes on. It keeps its last error until the next one.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NoSuchJob`], or [`ServiceError::Busy`] if the job is running for
    /// longer than somebody waits.
    pub async fn set_job_retries(
        &self,
        _caller: Caller,
        job: Uuid,
        retries: i32,
        mut guard: impl Send + 'static,
    ) -> Result<ChangedJob, ServiceError> {
        let retries = retries.clamp(0, MAX_JOB_RETRIES);
        let deadline = Instant::now() + READ_LIMIT;
        loop {
            let wakes = self.commands.wakes().clone();
            let set = self.transaction(
                &self.lock_changes,
                guard,
                deadline,
                false,
                move |connection, _| {
                    Box::pin(async move {
                        let set = rows::set_retries(connection, job, retries, KINDS, STORED_FORMAT);
                        let set = set.await?;
                        Ok(End::Commit(set))
                    })
                },
                move |set: Option<&SetRetries>| {
                    if retries > 0 && matches!(set, Some(SetRetries::Done(_))) {
                        wakes.jobs_created(Duration::ZERO);
                    }
                },
            );
            let (set, own) = set.await?;
            guard = own;
            return match set {
                SetRetries::Done(instance) => Ok(ChangedJob { instance, retries }),
                SetRetries::NoSuchJob => Err(ServiceError::NoSuchJob(job)),
                SetRetries::TooNew => Err(ServiceError::NotOnThisNode),
                SetRetries::Busy if Instant::now() + PAUSE < deadline => {
                    sleep(PAUSE).await;
                    continue;
                }
                SetRetries::Busy => Err(ServiceError::Busy),
            };
        }
    }
}
