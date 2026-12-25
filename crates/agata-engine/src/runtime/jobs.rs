//! The job executor of a node (JOB-1 to JOB-5, JOB-7, ADR-0066).
//!
//! It leases only as many jobs as it can run right now, at most one of each instance,
//! and runs each one as a command ([`Commands::run_job`]). The command deletes the job
//! in its own transaction. If it does not succeed, a second transaction ends the lease:
//! the job loses an attempt and pauses, or goes back without losing one if it was not to
//! blame ([`Verdict`]).
//!
//! If a node dies, its leases expire. Whoever finds an expired one counts it, and from
//! then on the job is a suspect: it may be the reason. A suspect runs alone. So a job
//! that kills its nodes is found, and those that were running next to it are not
//! punished.
//!
//! No job holds a connection while it waits for anything but the database.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use agata_store_pg::external_task::limit_statements;
use agata_store_pg::job::{self as rows, Acquired, Cursor, Failure, Found, Reclaimed, Terms};
use agata_store_pg::{Pool, StoreError, begin, is_away, sqlstate, tested};
use sqlx::PgConnection;
use tokio::sync::{Semaphore, watch};
use tokio::task::{AbortHandle, Id, JoinSet};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use uuid::Uuid;

use super::definitions::LoadError;
use super::logged::Logged;
use super::shell::{CommandError, CommandOptionsError, Commands, random_between};
use super::wakes::Wakes;
use crate::core::STORED_FORMAT;
use crate::id::new_id;
use crate::retry::RetryCycle;

/// The kinds of jobs that this version runs. It leaves all others alone.
const KINDS: &[&str] = &[agata_store_pg::instance::ASYNC_JOB];

/// How long the database can take to lease jobs, or to end one lease.
const LIMIT: Duration = Duration::from_secs(10);

/// The pause of a job whose instance was busy.
const BUSY: (Duration, Duration) = (Duration::from_millis(50), Duration::from_millis(250));

/// The pause of a job, and before the next try to end its lease, if the database was the
/// problem.
const NO_DATABASE: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(3));

/// The pause between two looks that have found only jobs that cannot run now.
const LOOK_ON: Duration = Duration::from_millis(20);

/// The longest text of an error that a job keeps, in bytes.
const MAX_MESSAGE: usize = 1024;

/// How often the log repeats the same problem.
const LOG_AGAIN: Duration = Duration::from_secs(60 * 60);

/// How a node runs jobs. How often a job is tried is
/// [`CommandLimits::default_retry_cycle`](crate::core::CommandLimits) or up to the
/// model.
#[derive(Debug, Clone)]
pub struct JobOptions {
    /// Jobs that run at once, at most as many as there are database slots for commands;
    /// two thirds of those by default, so 8 of 12. With 0, this node only creates jobs
    /// for others.
    pub max_running: Option<u32>,
    /// After this time without a sign, a node counts as dead, and another one can have
    /// its jobs; 60 s by default. A shorter one than
    /// [`CommandOptions::max_wait`](super::CommandOptions) makes nodes lose jobs that
    /// they still wait for.
    pub lease: Duration,
}

impl Default for JobOptions {
    fn default() -> Self {
        Self {
            max_running: None,
            lease: Duration::from_secs(60),
        }
    }
}

impl JobOptions {
    fn max_running(&self, slots: u32) -> Result<u32, CommandOptionsError> {
        match self.max_running {
            None => Ok((slots * 2 / 3).max(1)),
            Some(jobs) if jobs > slots => Err(CommandOptionsError::Jobs { jobs, slots }),
            Some(jobs) => Ok(jobs),
        }
    }
}

/// The task that runs jobs, until this is dropped or the commands are closed.
pub(crate) struct Executor {
    task: AbortHandle,
    stopped: watch::Receiver<bool>,
}

impl Drop for Executor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Executor {
    /// `places` are for leasing jobs. `node` is the name of this node.
    ///
    /// # Errors
    ///
    /// If the options do not fit to the commands.
    pub fn start(
        commands: &Commands,
        places: Arc<Semaphore>,
        node: String,
        poll: Duration,
        options: &JobOptions,
    ) -> Result<Self, CommandOptionsError> {
        let max_running = options.max_running(commands.database_slots())?;
        let (stop, stopped) = watch::channel(false);
        let runner = Arc::new(Runner {
            commands: commands.clone(),
            logged: Logged::again_after(LOG_AGAIN),
        });
        let looking = Looking {
            wakes: commands.wakes().clone(),
            runner,
            places,
            node,
            poll: poll.max(Duration::from_millis(1)),
            lease: options.lease,
            max_running: max_running as usize,
            running: Running::default(),
            cursor: Cursor::default(),
            suspects: Suspects::None,
            owes_poll: true,
            is_failing: false,
        };
        let task = tokio::spawn(async move {
            if max_running == 0 {
                looking.only_tell().await;
            } else {
                looking.run().await;
            }
            stop.send_replace(true);
        });
        Ok(Self {
            task: task.abort_handle(),
            stopped,
        })
    }

    /// Waits until no job runs any more, after the commands were closed.
    pub async fn stopped(&self) {
        // An error says that the task is gone.
        let _ = self.stopped.clone().wait_for(|stopped| *stopped).await;
    }
}

/// The jobs that run, with their instances.
#[derive(Default)]
struct Running {
    tasks: JoinSet<()>,
    instances: HashMap<Id, Uuid>,
}

impl Running {
    /// Waits until one has ended. Never ends if there is none.
    async fn next(&mut self) {
        match self.tasks.join_next_with_id().await {
            Some(ended) => self.ended(ended),
            None => std::future::pending().await,
        }
        // Those that have ended at the same time need only one look.
        while let Some(ended) = self.tasks.try_join_next_with_id() {
            self.ended(ended);
        }
    }

    fn ended(&mut self, ended: Result<(Id, ()), tokio::task::JoinError>) {
        // Of a task that has panicked, the lease expires.
        let id = ended.map_or_else(|error| error.id(), |(id, ())| id);
        self.instances.remove(&id);
    }
}

/// Whether a suspect waits, which has to run alone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Suspects {
    None,
    /// The node takes no other jobs until it has run one.
    Waiting,
    /// One runs. The next one has to wait until other jobs had their turn.
    Runs,
}

/// Leases jobs whenever there can be some.
struct Looking {
    runner: Arc<Runner>,
    wakes: Wakes,
    places: Arc<Semaphore>,
    node: String,
    poll: Duration,
    lease: Duration,
    max_running: usize,
    running: Running,
    cursor: Cursor,
    suspects: Suspects,
    /// It is time to look for leases that have expired.
    owes_poll: bool,
    /// The last look has failed, and the log has said so.
    is_failing: bool,
}

/// What one look at the database has brought.
struct Look {
    /// Of the new leases.
    token: String,
    reclaimed: Vec<Reclaimed>,
    leased: Leased,
}

enum Leased {
    Suspect(Option<Acquired>),
    Jobs(Found),
}

impl Looking {
    /// A node without an executor tells the others about its jobs.
    async fn only_tell(self) {
        loop {
            tokio::select! {
                () = self.runner.commands.closed() => return,
                () = self.wakes.next_jobs() => self.wakes.looked_for_jobs(true),
            }
        }
    }

    async fn run(mut self) {
        let mut next_look = Instant::now();
        let mut next_poll = Instant::now();
        let commands = self.runner.commands.clone();
        let closed = commands.closed();
        tokio::pin!(closed);
        loop {
            tokio::select! {
                biased;
                () = &mut closed => break,
                () = self.running.next() => {}
                () = self.wakes.next_jobs() => {}
                () = sleep_until(next_look.min(next_poll)) => {}
            }
            if Instant::now() >= next_poll {
                next_poll = Instant::now() + self.poll;
                self.owes_poll = true;
            }
            if self.suspects == Suspects::Runs && self.running.tasks.is_empty() {
                self.suspects = Suspects::None;
            }
            let has_room = match self.suspects {
                Suspects::None => self.running.tasks.len() < self.max_running,
                Suspects::Waiting => self.running.tasks.is_empty(),
                Suspects::Runs => false,
            };
            if !has_room {
                // Whoever ends makes room, and then it looks again.
                next_look = next_poll;
                self.wakes.looked_for_jobs(true);
                continue;
            }
            next_look = match self.look().await {
                Ok(look) => {
                    self.is_failing = false;
                    self.owes_poll = false;
                    self.begin(look)
                        .map_or(next_poll, |pause| Instant::now() + pause)
                }
                Err(error) => {
                    self.failed(&error);
                    self.wakes.looked_for_jobs(true);
                    next_poll
                }
            };
        }
        while !self.running.tasks.is_empty() {
            self.running.next().await;
        }
    }

    /// Leases what this node can run now.
    async fn look(&self) -> Result<Look, StoreError> {
        let _place = self.places.acquire().await;
        let token = format!("{}/{}", self.node, new_id().simple());
        let lease_ms = i64::try_from(self.lease.as_millis()).unwrap_or(i64::MAX);
        let limit = self.max_running - self.running.tasks.len();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let busy: Vec<_> = self.running.instances.values().copied().collect();
        let (cursor, owes_poll) = (self.cursor, self.owes_poll);
        let is_suspect = self.suspects == Suspects::Waiting;
        let of_lease = token.clone();
        let work: Work<(Vec<Reclaimed>, Leased)> = Box::new(move |connection| {
            Box::pin(async move {
                let terms = Terms {
                    token: &of_lease,
                    lease_ms,
                    kinds: KINDS,
                    format: STORED_FORMAT,
                };
                let reclaimed = if owes_poll {
                    rows::reclaim(connection, KINDS, STORED_FORMAT, LEASE_LOST).await?
                } else {
                    Vec::new()
                };
                let leased = if is_suspect {
                    Leased::Suspect(rows::acquire_suspect(connection, terms).await?)
                } else {
                    Leased::Jobs(rows::acquire(connection, terms, limit, &busy, cursor).await?)
                };
                Ok((reclaimed, leased))
            })
        });
        let (reclaimed, leased) = transaction(self.runner.commands.pool(), work).await?;
        Ok(Look {
            token,
            reclaimed,
            leased,
        })
    }

    /// Runs what a look has brought. Returns when the next one is due, if that is not
    /// when the node looks anyway.
    fn begin(&mut self, look: Look) -> Option<Duration> {
        for Reclaimed { id, stopped } in look.reclaimed {
            if stopped {
                tracing::error!(job = %id, "a job is stopped, because the nodes that have run it are gone or were too slow");
            } else {
                tracing::warn!(job = %id, "the node that has run a job is gone or was too slow, so the job runs again, without others next to it");
            }
        }
        let found = match look.leased {
            Leased::Suspect(job) => {
                self.wakes.looked_for_jobs(true);
                self.suspects = Suspects::None;
                let Some(job) = job else {
                    // Another node has it.
                    return Some(LOOK_ON);
                };
                self.suspects = Suspects::Runs;
                self.spawn(job, look.token);
                return None;
            }
            Leased::Jobs(found) => found,
        };
        self.cursor = found.cursor;
        let is_empty = found.jobs.is_empty();
        for job in found.jobs {
            self.spawn(job, look.token.clone());
        }
        self.wakes.looked_for_jobs(found.is_more);
        if found.suspects {
            self.suspects = Suspects::Waiting;
            return self.running.tasks.is_empty().then_some(Duration::ZERO);
        }
        if found.is_more && self.running.tasks.len() < self.max_running {
            return Some(if is_empty { LOOK_ON } else { Duration::ZERO });
        }
        let next = found.next_ms.and_then(|ms| u64::try_from(ms).ok());
        // Rounded up, so that the job is due then.
        next.map(|ms| Duration::from_millis(ms.saturating_add(1)))
            .filter(|next| *next < self.poll)
    }

    fn spawn(&mut self, job: Acquired, token: String) {
        let instance = job.instance;
        let run = self.runner.clone().run(job, token, self.lease);
        let task = self.running.tasks.spawn(run);
        self.running.instances.insert(task.id(), instance);
    }

    fn failed(&mut self, error: &StoreError) {
        if self.is_failing {
            tracing::debug!(%error, "looking for jobs has failed again");
        } else {
            tracing::warn!(%error, "looking for jobs has failed, so this node starts none until it works again");
        }
        self.is_failing = true;
    }
}

/// The error of a job that is stopped because of its lost leases.
const LEASE_LOST: &str = "The nodes that have run this job were gone or too slow before it ended, four times in a row. It may be the reason.";

/// Statements of one transaction.
type Work<T> = Box<
    dyn for<'c> FnOnce(
            &'c mut PgConnection,
        ) -> Pin<Box<dyn Future<Output = Result<T, sqlx::Error>> + Send + 'c>>
        + Send,
>;

/// Runs `work` in a transaction, within [`LIMIT`].
async fn transaction<T>(pool: &Pool, work: Work<T>) -> Result<T, StoreError> {
    let mut connection = match timeout(LIMIT, tested(pool)).await {
        Ok(connection) => connection?,
        Err(_) => return Err(sqlx::Error::PoolTimedOut.into()),
    };
    let done = timeout(LIMIT, async {
        let mut transaction = begin(&mut connection).await?;
        // After that, nobody waits for the answer.
        limit_statements(&mut transaction, LIMIT).await?;
        match work(&mut transaction).await {
            Ok(result) => {
                transaction.commit().await?;
                Ok(result)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error.into())
            }
        }
    });
    let done = done.await;
    done.unwrap_or_else(|_| {
        // Nobody knows its state, so it is closed.
        drop(connection.detach());
        Err(sqlx::Error::PoolTimedOut.into())
    })
}

/// Runs single jobs.
struct Runner {
    commands: Commands,
    logged: Logged<Problem>,
}

/// What the log names once: a definition with the code of the error, and whether the job
/// was stopped.
type Problem = (Option<Uuid>, &'static str, bool);

/// What happens to a job whose command has not succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The attempt was one.
    Failed,
    /// The job was not to blame. It comes back after a pause between these two.
    NotNow(Duration, Duration),
    /// Another node may be able to run it.
    NotHere,
    /// It is not the job of this node any more.
    Gone,
}

impl Verdict {
    fn of(error: &CommandError) -> Self {
        let busy = Self::NotNow(BUSY.0, BUSY.1);
        let no_database = Self::NotNow(NO_DATABASE.0, NO_DATABASE.1);
        if let Some(error) = error.database() {
            // `40`: another transaction was in the way.
            let is_conflict = sqlstate(error).is_some_and(|code| code.starts_with("40"));
            // The server has ended a statement that took too long, which can be up to the
            // instance.
            let is_slow = sqlstate(error).as_deref() == Some("57014");
            return if (is_away(error) && !is_slow) || is_conflict {
                no_database
            } else {
                Self::Failed
            };
        }
        match error {
            CommandError::LeaseLost(_) => Self::Gone,
            CommandError::Busy
            | CommandError::ShuttingDown
            | CommandError::Definition(LoadError::Busy) => busy,
            // If it is stored, there is no job any more.
            CommandError::Timeout
            | CommandError::UnknownResult
            | CommandError::Definition(LoadError::Timeout | LoadError::Db(_)) => no_database,
            CommandError::NotCompiled(_)
            | CommandError::TooLargeForNode { .. }
            | CommandError::Definition(LoadError::Unusable { .. } | LoadError::Tenant(_)) => {
                Self::NotHere
            }
            // Also if there is no such job: usually it is gone, so nothing happens. If it
            // is there, its instance is not.
            _ => Self::Failed,
        }
    }
}

/// The error that a job keeps: a stable code and a text. The texts have no values of
/// variables, and what only the log may say is not in them.
fn failure(error: &CommandError) -> (&'static str, String) {
    let (code, mut text) = match error {
        CommandError::Execution(error) => ("execution-failed", error.to_string()),
        CommandError::TooLarge { .. } => ("instance-too-large", error.to_string()),
        CommandError::NotCompiled(_)
        | CommandError::TooLargeForNode { .. }
        | CommandError::Definition(_) => (
            "node-cannot-run",
            "No node could run the process yet, because of its version or its limits.".into(),
        ),
        _ => (
            "internal-error",
            "The process instance could not go on. The log of the server has the details.".into(),
        ),
    };
    if text.len() > MAX_MESSAGE {
        const MARK: char = '…';
        text.truncate(text.floor_char_boundary(MAX_MESSAGE - MARK.len_utf8()));
        text.push(MARK);
    }
    (code, text)
}

impl Runner {
    async fn run(self: Arc<Self>, job: Acquired, token: String, lease: Duration) {
        let deadline = Instant::now() + lease;
        let Err(error) = self.commands.run_job(job.id, token.clone()).await else {
            return;
        };
        let verdict = Verdict::of(&error);
        tracing::debug!(job = %job.id, %error, ?verdict, "a job has not succeeded");
        if verdict == Verdict::Gone {
            return;
        }
        let (code, text) = failure(&error);
        // Without the database, it tries again as long as nobody else can have the job.
        loop {
            match self.end_lease(&job, &token, verdict, code, &text).await {
                Ok(Some(left)) => return self.log(&job, verdict, code, &error, left),
                Ok(None) => return,
                Err(error) => {
                    tracing::debug!(job = %job.id, %error, "a job was not given back");
                    if self.commands.is_closed() || Instant::now() >= deadline {
                        return;
                    }
                }
            }
            sleep(random_between(NO_DATABASE.0, NO_DATABASE.1)).await;
        }
    }

    /// Returns how many attempts are left, or `None` if the lease is lost or the job is
    /// gone.
    async fn end_lease(
        &self,
        job: &Acquired,
        token: &str,
        verdict: Verdict,
        code: &'static str,
        text: &str,
    ) -> Result<Option<i32>, StoreError> {
        let (id, retries) = (job.id, job.retries);
        let (token, text) = (token.to_owned(), text.to_owned());
        let millis = |pause: Duration| i64::try_from(pause.as_millis()).unwrap_or(i64::MAX);
        let pause = match verdict {
            Verdict::NotNow(least, most) => millis(random_between(least, most)),
            _ => {
                let cycle = job
                    .retry_policy
                    .as_deref()
                    .and_then(|text| text.parse().ok());
                let cycle: RetryCycle = cycle.unwrap_or_default();
                millis(cycle.pause(u32::try_from(retries - 1).unwrap_or(0)))
            }
        };
        let work: Work<Option<i32>> = Box::new(move |connection| {
            Box::pin(async move {
                let failure = Failure {
                    code,
                    message: &text,
                };
                match verdict {
                    Verdict::Failed => rows::fail(connection, id, &token, failure, pause).await,
                    Verdict::NotHere => {
                        rows::put_back_unusable(connection, id, &token, failure).await
                    }
                    Verdict::NotNow(..) | Verdict::Gone => {
                        let is_back = rows::put_back(connection, id, &token, pause).await?;
                        Ok(is_back.then_some(retries))
                    }
                }
            })
        });
        let _place = self.commands.place().await;
        transaction(self.commands.pool(), work).await
    }

    /// Once for each definition and kind of error, and once more when the first job stops.
    /// Nothing here has values.
    fn log(
        &self,
        job: &Acquired,
        verdict: Verdict,
        code: &'static str,
        error: &CommandError,
        left: i32,
    ) {
        let is_stopped = left <= 0;
        if matches!(verdict, Verdict::NotNow(..))
            || !self.logged.is_new((job.definition, code, is_stopped))
        {
            return;
        }
        let definition = job.definition.map(tracing::field::display);
        let (id, instance) = (job.id, job.instance);
        if is_stopped {
            tracing::error!(job = %id, %instance, definition, code, %error, "a job has no attempts left. It runs again when somebody sets its retries");
        } else {
            tracing::warn!(job = %id, %instance, definition, code, %error, left, "a job has failed and is tried again");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use uuid::Uuid;

    use super::{JobOptions, LoadError, MAX_MESSAGE, Verdict, failure};
    use crate::core::{Cause, DecodeError, ExecutionError};
    use crate::expr::ExprError;
    use crate::runtime::{CommandError, CommandOptionsError, RuntimeError};

    fn execution(cause: Cause) -> CommandError {
        ExecutionError {
            element: Some("A".into()),
            cause,
        }
        .into()
    }

    #[test]
    fn only_the_job_itself_can_use_up_an_attempt() {
        let id = Uuid::nil();
        let unusable = LoadError::Unusable {
            id,
            cause: Arc::new(DecodeError::Format { format: 9 }),
        };
        let not_compiled = Cause::Field {
            field: crate::core::Field::Topic,
            error: ExprError::NotCompiled,
        };
        let db = |error| CommandError::Runtime(RuntimeError::Db(error));
        for (error, expected, code) in [
            (
                execution(Cause::NoMatchingFlow),
                "Failed",
                "execution-failed",
            ),
            (
                CommandError::TooLarge { max: 1 },
                "Failed",
                "instance-too-large",
            ),
            (CommandError::Lost, "Failed", "internal-error"),
            (CommandError::NoSuchJob(id), "Failed", "internal-error"),
            (db(sqlx::Error::RowNotFound), "Failed", "internal-error"),
            (db(sqlx::Error::PoolTimedOut), "NotNow", "internal-error"),
            (CommandError::Busy, "NotNow", "internal-error"),
            (CommandError::ShuttingDown, "NotNow", "internal-error"),
            (CommandError::Timeout, "NotNow", "internal-error"),
            (CommandError::UnknownResult, "NotNow", "internal-error"),
            (LoadError::Busy.into(), "NotNow", "node-cannot-run"),
            (LoadError::Timeout.into(), "NotNow", "node-cannot-run"),
            (unusable.into(), "NotHere", "node-cannot-run"),
            (LoadError::Tenant(id).into(), "NotHere", "node-cannot-run"),
            (execution(not_compiled), "NotHere", "node-cannot-run"),
            (
                CommandError::TooLargeForNode { max: 1 },
                "NotHere",
                "node-cannot-run",
            ),
            (CommandError::LeaseLost(id), "Gone", "internal-error"),
        ] {
            let verdict = format!("{:?}", Verdict::of(&error));
            assert!(verdict.starts_with(expected), "{error}: {verdict}");
            assert_eq!(failure(&error).0, code, "{error}");
        }
    }

    #[test]
    fn a_long_error_is_cut_between_two_characters() {
        let mut error = execution(Cause::NoMatchingFlow);
        if let CommandError::Execution(error) = &mut error {
            error.element = Some("é".repeat(MAX_MESSAGE));
        }
        let (_, text) = failure(&error);
        assert!(text.len() <= MAX_MESSAGE && text.len() > MAX_MESSAGE - 6);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn jobs_leave_database_slots_to_other_commands() {
        let running = |max_running, slots| {
            let options = JobOptions {
                max_running,
                ..JobOptions::default()
            };
            options.max_running(slots)
        };
        assert_eq!(running(None, 12), Ok(8));
        assert_eq!(running(None, 1), Ok(1));
        assert_eq!(running(Some(0), 1), Ok(0));
        assert_eq!(running(Some(3), 3), Ok(3));
        let error = CommandOptionsError::Jobs { jobs: 4, slots: 3 };
        assert_eq!(running(Some(4), 3), Err(error));
    }
}
