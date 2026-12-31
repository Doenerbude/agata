//! The job executor of a node (JOB-1 to JOB-5, JOB-7, ADR-0066).
//!
//! It leases only as many jobs as it can run right now, at most one of each instance,
//! and runs each one as a command ([`Commands::run_job`]). The command deletes the job
//! in its own transaction. If it does not succeed, a second transaction ends the lease:
//! the job loses an attempt and pauses, or goes back without losing one if it was not to
//! blame ([`Verdict`]). If that happens often in a row, it pauses longer each time and
//! keeps the reason.
//!
//! If a node dies, its leases expire. Whoever finds an expired one counts it, and from
//! then on the job is a suspect: it may be the reason. A suspect runs alone. So a job
//! that kills its nodes is found, and those that were running next to it are not
//! punished.
//!
//! The job of a start works in two transactions (ADR-0077 point 8). The first one hands the
//! cycle on to a new job, so the schedule goes on whatever happens to this start.
//!
//! No job holds a connection while it waits for anything but the database.

use std::collections::{BTreeMap, HashMap};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use agata_store_pg::external_task::limit_statements;
use agata_store_pg::instance::{ASYNC_JOB, TIMER_JOB, TIMER_START_JOB};
use agata_store_pg::job::{
    self as rows, Acquired, Cursor, Failure, Found, Reclaimed, Taken, Terms, Turns,
};
use agata_store_pg::schedule as schedules;
use agata_store_pg::{Pool, StoreError, begin, is_away, sqlstate, tested};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use tokio::sync::{Semaphore, watch};
use tokio::task::{AbortHandle, Id, JoinSet};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use uuid::Uuid;

use super::definitions::LoadError;
use super::logged::Logged;
use super::schedule::next_time;
use super::shell::{CommandError, CommandOptionsError, Commands, StartJob, random_between};
use super::wakes::Wakes;
use crate::core::STORED_FORMAT;
use crate::id::new_id;
use crate::retry::RetryCycle;

/// The kinds of jobs that this version runs. It leaves all others alone.
pub(crate) const KINDS: &[&str] = &[ASYNC_JOB, TIMER_JOB, TIMER_START_JOB];

/// How long the database can take to lease jobs, or to end one lease.
const LIMIT: Duration = Duration::from_secs(10);

/// The pause of a job whose instance was busy, at first. So long, the node also takes no
/// other jobs of this instance.
const BUSY: (Duration, Duration) = (Duration::from_millis(50), Duration::from_millis(250));

/// The pause of a job if the database was the problem, at first, and the one before the
/// next try to end its lease.
const NO_DATABASE: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(3));

/// The pause between two looks that have found only jobs that cannot run now: the first
/// one, and the longest. It doubles each time that the node has seen all jobs in vain.
const LOOK_ON: (Duration, Duration) = (Duration::from_millis(20), Duration::from_millis(250));

/// The longest lease. After that, another node would find a job that a dead one had.
const MAX_LEASE: Duration = Duration::from_secs(60 * 60);

/// The longest time between two polls. It only keeps the clock from overflowing.
const MAX_POLL: Duration = Duration::from_secs(24 * 60 * 60);

/// How many definitions a node remembers with their last turns: more than one look can
/// find jobs of.
const MAX_REMEMBERED: usize = 1_000;

/// How many leases that it has not heard of a node remembers.
const MAX_UNHEARD: usize = 100;

/// How long the end of a lease waits for the row of a job after its instance was too
/// slow. The server does not notice at once that nobody waits for the instance any more,
/// and keeps both locked until its statement has ended.
const LOCKED: Duration = Duration::from_secs(1);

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
    /// its jobs; 60 s by default and at most an hour. It must be longer than
    /// [`CommandOptions::max_wait`](super::CommandOptions): otherwise nodes would lose
    /// jobs that they still wait for.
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
    /// How many jobs run at once, if the options fit to so many database slots and to
    /// the time that a command waits.
    fn check(&self, slots: u32, max_wait: Duration) -> Result<u32, CommandOptionsError> {
        let max_running = match self.max_running {
            None => slots.saturating_mul(2).div_euclid(3).max(1),
            Some(jobs) if jobs > slots => return Err(CommandOptionsError::Jobs { jobs, slots }),
            Some(jobs) => jobs,
        };
        // A node that runs no jobs has no leases.
        if max_running > 0 && (self.lease <= max_wait || self.lease > MAX_LEASE) {
            return Err(CommandOptionsError::Lease {
                least: max_wait,
                most: MAX_LEASE,
            });
        }
        Ok(max_running)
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
        let max_running = options.check(commands.database_slots(), commands.max_wait())?;
        let (stop, stopped) = watch::channel(false);
        let poll = poll.clamp(Duration::from_millis(1), MAX_POLL);
        commands.wakes().set_poll(poll);
        let runner = Arc::new(Runner {
            commands: commands.clone(),
            logged: Logged::again_after(LOG_AGAIN),
        });
        let looking = Looking {
            wakes: commands.wakes().clone(),
            runner,
            places,
            node,
            poll,
            lease: options.lease,
            max_running: max_running as usize,
            running: Running::default(),
            cursor: Cursor::default(),
            since_oldest: 0,
            suspects_since_oldest: 0,
            missed: Missed::default(),
            suspects: Suspects::None,
            owes_poll: true,
            unheard: Unheard::default(),
            look_on: LookOn::default(),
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

/// The jobs that run.
#[derive(Default)]
struct Running {
    tasks: JoinSet<After>,
    /// Their instances and definitions.
    of: HashMap<Id, (Uuid, Option<Uuid>)>,
    /// Instances that were busy, and until when the node takes no jobs of them.
    busy: HashMap<Uuid, Instant>,
    /// The number of the last turn of each definition, at most [`MAX_REMEMBERED`].
    last_turns: HashMap<Uuid, i64>,
    /// The number of the last turn of all.
    turn: i64,
}

/// How long the node leaves the instance of a job alone after it.
type After = Option<Duration>;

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

    fn ended(&mut self, ended: Result<(Id, After), tokio::task::JoinError>) {
        // Of a task that has panicked, the lease expires.
        let (id, after) = ended.unwrap_or_else(|error| (error.id(), None));
        if let (Some((instance, _)), Some(pause)) = (self.of.remove(&id), after) {
            self.busy.insert(instance, Instant::now() + pause);
        }
    }

    /// The instances of which the node takes no jobs now.
    fn instances(&mut self) -> Vec<Uuid> {
        let now = Instant::now();
        self.busy.retain(|_, until| *until > now);
        let running = self.of.values().map(|(instance, _)| instance);
        running.chain(self.busy.keys()).copied().collect()
    }

    /// The job of this task has begun, which is a turn of its definition.
    fn began(&mut self, task: Id, job: &Acquired) {
        self.of.insert(task, (job.instance, job.definition));
        let Some(definition) = job.definition else {
            return;
        };
        self.turn += 1;
        self.last_turns.insert(definition, self.turn);
        if self.last_turns.len() > MAX_REMEMBERED {
            let oldest = self.last_turns.iter().min_by_key(|(_, turn)| **turn);
            if let Some(oldest) = oldest.map(|(definition, _)| *definition) {
                self.last_turns.remove(&oldest);
            }
        }
    }

    /// The turns that definitions had.
    fn turns(&self) -> Vec<Turns> {
        let turns = |(definition, last): (&Uuid, &i64)| Turns {
            definition: *definition,
            running: 0,
            last: *last,
        };
        let known = self.last_turns.iter().map(turns);
        let mut all: BTreeMap<_, _> = known.map(|turns| (turns.definition, turns)).collect();
        for definition in self.of.values().filter_map(|(_, definition)| *definition) {
            let turns = all.entry(definition).or_insert(Turns {
                definition,
                running: 0,
                last: 0,
            });
            turns.running += 1;
        }
        all.into_values().collect()
    }
}

/// The tokens of looks that have failed. If only the answer was lost, nobody runs their
/// jobs, so the next looks end the leases.
#[derive(Default)]
struct Unheard(Vec<(String, Instant)>);

impl Unheard {
    /// The leases of this token can last until then.
    fn add(&mut self, token: String, until: Instant) {
        if self.0.len() >= MAX_UNHEARD {
            self.0.remove(0);
        }
        self.0.push((token, until));
    }

    fn tokens(&self) -> Vec<String> {
        self.0.iter().map(|(token, _)| token.clone()).collect()
    }

    /// A look that began then has ended the leases of all tokens. The server may still
    /// have been busy with the failed ones, so it forgets only those that were over.
    fn ended(&mut self, begin: Instant) {
        self.0.retain(|(_, until)| *until > begin);
    }
}

/// The pause after a look that has found only jobs that cannot run.
struct LookOn(Duration);

impl Default for LookOn {
    fn default() -> Self {
        Self(LOOK_ON.0)
    }
}

impl LookOn {
    /// `is_inside`: there are jobs behind those that the look has read, so it may have
    /// missed one that can run.
    fn pause(&mut self, is_inside: bool) -> Duration {
        if is_inside {
            return LOOK_ON.0;
        }
        let pause = self.0;
        self.0 = (pause * 2).min(LOOK_ON.1);
        pause
    }
}

/// Whether a job can have appeared in front of the cursor, which the looks have passed
/// already. Then they go through all jobs once more when they are at the end.
#[derive(Default)]
struct Missed {
    /// When the next job is due.
    next_due: Option<Instant>,
    is_possible: bool,
}

impl Missed {
    /// Something has happened: there are new jobs, or an instance is free again.
    fn news(&mut self) {
        self.is_possible = true;
    }

    /// A look begins. If it begins with the first job, it misses nothing that was before.
    fn look(&mut self, is_inside: bool) {
        if !is_inside {
            *self = Self::default();
        }
    }

    /// A look that began at `begin` has ended. `next`: how long after its beginning the
    /// next job is due, at the earliest. `is_over`: there is nothing behind it; and
    /// `is_all`: nor in front. Returns whether the looks have to begin again.
    fn looked(
        &mut self,
        begin: Instant,
        next: Option<Duration>,
        is_over: bool,
        is_all: bool,
    ) -> bool {
        // The database may have looked when that job was due already.
        self.is_possible |= self.next_due.is_some_and(|due| due <= Instant::now());
        // `next` is rounded.
        let next = next.map(|next| next.saturating_sub(Duration::from_millis(1)));
        self.next_due = next.and_then(|next| begin.checked_add(next));
        is_over && std::mem::take(&mut self.is_possible) && !is_all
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
    /// Jobs since the last one that ran because it had waited longest (ADR-0075).
    since_oldest: i64,
    /// The same among suspects, which take turns with the others.
    suspects_since_oldest: i64,
    missed: Missed,
    suspects: Suspects,
    /// It is time to look for leases that have expired.
    owes_poll: bool,
    unheard: Unheard,
    look_on: LookOn,
    /// The last look has failed, and the log has said so.
    is_failing: bool,
}

/// What one look at the database has brought.
struct Look {
    begin: Instant,
    /// Of the new leases.
    token: String,
    reclaimed: Vec<Reclaimed>,
    leased: Leased,
}

enum Leased {
    Suspect(Option<Acquired>),
    Jobs(Box<Found>),
}

impl Looking {
    /// A node without an executor tells the others about its jobs.
    async fn only_tell(self) {
        loop {
            tokio::select! {
                () = self.runner.commands.closed() => return,
                () = self.wakes.next_jobs() => self.pass_on(),
            }
        }
    }

    /// The others hear of the jobs that this node has created and does not look for now.
    fn pass_on(&self) {
        if self.wakes.take_own_jobs() {
            self.wakes.tell_of_jobs();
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
                () = self.running.next() => self.missed.news(),
                () = self.wakes.next_jobs() => self.missed.news(),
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
                self.pass_on();
                continue;
            }
            // Before the look: it may not see jobs that come later.
            let has_created = self.wakes.take_own_jobs();
            if has_created {
                self.missed.news();
            }
            next_look = match self.look().await {
                Ok(look) => {
                    self.is_failing = false;
                    self.owes_poll = look.reclaimed.len() >= rows::RECLAIMED_AT_ONCE;
                    let pause = self.begin(look, has_created);
                    let next = pause.map_or(next_poll, |pause| Instant::now() + pause);
                    if self.owes_poll {
                        Instant::now()
                    } else {
                        // Then there can be other jobs of an instance that was busy.
                        self.running.busy.values().copied().fold(next, Instant::min)
                    }
                }
                Err(error) => {
                    self.failed(&error);
                    if has_created {
                        self.wakes.tell_of_jobs();
                        self.wakes.owe_own_jobs();
                    }
                    next_poll
                }
            };
        }
        while !self.running.tasks.is_empty() {
            self.running.next().await;
        }
    }

    /// Leases what this node can run now.
    async fn look(&mut self) -> Result<Look, StoreError> {
        let places = self.places.clone();
        let _place = places.acquire().await;
        let token = format!("{}/{}", self.node, new_id().simple());
        let lease_ms = i64::try_from(self.lease.as_millis()).unwrap_or(i64::MAX);
        let limit = self.max_running - self.running.tasks.len();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let busy = self.running.busy.len();
        let instances = self.running.instances();
        if self.running.busy.len() < busy {
            self.missed.news();
        }
        let is_suspect = self.suspects == Suspects::Waiting;
        if !is_suspect {
            self.missed.look(self.cursor.is_inside());
        }
        let turns = self.running.turns();
        let unheard = self.unheard.tokens();
        let (cursor, owes_poll) = (self.cursor, self.owes_poll);
        let since_oldest = self.since_oldest;
        let suspects_since_oldest = self.suspects_since_oldest;
        let of_lease = token.clone();
        let work: Work<(Vec<Reclaimed>, Leased)> = Box::new(move |connection| {
            Box::pin(async move {
                let terms = Terms {
                    token: &of_lease,
                    lease_ms,
                    kinds: KINDS,
                    format: STORED_FORMAT,
                };
                if !unheard.is_empty() {
                    rows::release(connection, &unheard).await?;
                }
                let reclaimed = if owes_poll {
                    rows::reclaim(connection, KINDS, STORED_FORMAT, LEASE_LOST).await?
                } else {
                    Vec::new()
                };
                let leased = if is_suspect {
                    let is_time = suspects_since_oldest >= rows::EVERY - 1;
                    Leased::Suspect(rows::acquire_suspect(connection, terms, is_time).await?)
                } else {
                    let taken = Taken {
                        instances: &instances,
                        turns: &turns,
                        since_oldest,
                    };
                    let found = rows::acquire(connection, terms, limit, taken, cursor).await?;
                    Leased::Jobs(Box::new(found))
                };
                Ok((reclaimed, leased))
            })
        });
        let begin = Instant::now();
        let connection = connection(self.runner.commands.pool()).await?;
        let done = transaction(connection, work).await;
        let (reclaimed, leased) = done.inspect_err(|_| {
            // The server may have done it, or may still do it.
            self.unheard
                .add(token.clone(), Instant::now() + LIMIT + self.lease);
        })?;
        self.unheard.ended(begin);
        Ok(Look {
            begin,
            token,
            reclaimed,
            leased,
        })
    }

    /// Runs what a look has brought. `has_created`: the node has created jobs before.
    /// Returns when the next look is due, if that is not when the node looks anyway.
    fn begin(&mut self, look: Look, has_created: bool) -> Option<Duration> {
        for Reclaimed {
            id,
            definition,
            stopped,
            is_start,
        } in look.reclaimed
        {
            if let (true, true, Some(definition)) = (stopped, is_start, definition) {
                let runner = self.runner.clone();
                tokio::spawn(async move { runner.trim(definition).await });
            }
            let problem = (definition, rows::LEASE_LOST, stopped);
            if !self.runner.logged.is_new(problem) {
                continue;
            }
            let definition = definition.map(tracing::field::display);
            if stopped {
                tracing::error!(job = %id, definition, "a job is stopped, because the nodes that have run it are gone or were too slow");
            } else {
                tracing::warn!(job = %id, definition, "the node that has run a job is gone or was too slow, so the job runs again, without others next to it");
            }
        }
        let found = match look.leased {
            Leased::Suspect(job) => {
                if has_created {
                    self.wakes.tell_of_jobs();
                }
                self.suspects = Suspects::None;
                let Some(job) = job else {
                    // Another node has it.
                    return Some(self.look_on.pause(false));
                };
                self.suspects = Suspects::Runs;
                self.suspects_since_oldest = (self.suspects_since_oldest + 1) % rows::EVERY;
                self.spawn(job, look.token);
                return None;
            }
            Leased::Jobs(found) => found,
        };
        let next = found.next_ms.and_then(|ms| u64::try_from(ms).ok());
        let next = next.map(Duration::from_millis);
        let is_over = !found.cursor.is_inside();
        let begins_again = self.missed.looked(look.begin, next, is_over, found.is_all);
        let is_more = found.is_more || begins_again;
        self.cursor = found.cursor;
        self.since_oldest = found.since_oldest;
        let is_empty = found.jobs.is_empty();
        for job in found.jobs {
            self.spawn(job, look.token.clone());
        }
        if has_created && is_more {
            self.wakes.tell_of_jobs();
        }
        if !is_empty {
            self.look_on = LookOn::default();
        }
        if found.suspects {
            self.suspects = Suspects::Waiting;
            return self.running.tasks.is_empty().then_some(Duration::ZERO);
        }
        if is_more && self.running.tasks.len() < self.max_running {
            return Some(if is_empty {
                self.look_on.pause(found.cursor.is_inside())
            } else {
                Duration::ZERO
            });
        }
        next.map(pause_until).filter(|next| *next < self.poll)
    }

    fn spawn(&mut self, job: Acquired, token: String) {
        let run = self.runner.clone().run(job.clone(), token, self.lease);
        let task = self.running.tasks.spawn(run).id();
        self.running.began(task, &job);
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

/// How long a node pauses if the next job is due after `next`: one look finds all jobs
/// that are due within the least pause.
fn pause_until(next: Duration) -> Duration {
    // Rounded up, so that the job is due then.
    next.saturating_add(Duration::from_millis(1)).max(LOOK_ON.0)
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

/// A connection that works, within [`LIMIT`].
async fn connection(pool: &Pool) -> Result<PoolConnection<Postgres>, StoreError> {
    match timeout(LIMIT, tested(pool)).await {
        Ok(connection) => Ok(connection?),
        Err(_) => Err(sqlx::Error::PoolTimedOut.into()),
    }
}

/// Runs `work` in a transaction, within [`LIMIT`].
async fn transaction<T>(
    mut connection: PoolConnection<Postgres>,
    work: Work<T>,
) -> Result<T, StoreError> {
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

/// The definition of a job that starts an instance.
fn start_of(job: &Acquired) -> Option<Uuid> {
    job.definition.filter(|_| job.kind == TIMER_START_JOB)
}

/// Runs single jobs.
struct Runner {
    commands: Commands,
    logged: Logged<Problem>,
}

/// What the log names once: a definition or an instance with the code of the error, and
/// whether the job was stopped.
type Problem = (Option<Uuid>, &'static str, bool);

/// The code of an error that only the log explains.
const INTERNAL: &str = "internal-error";

/// What happens to a job whose command has not succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The attempt was one.
    Failed,
    /// The job was not to blame. It comes back after a pause.
    NotNow(Reason),
    /// The node shuts down, so others can have the job at once.
    GiveBack,
    /// Another node may be able to run it.
    NotHere,
    /// It is not the job of this node any more.
    Gone,
}

/// Why a job could not run that was not to blame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// It has waited in vain for its instance, a place or room in the memory.
    Busy,
    Database,
}

impl Reason {
    /// The first pause.
    fn pause(self) -> Duration {
        let (least, most) = match self {
            Self::Busy => BUSY,
            Self::Database => NO_DATABASE,
        };
        random_between(least, most)
    }

    /// What the job keeps if it was put back often.
    fn failure(self) -> (&'static str, &'static str) {
        match self {
            Self::Busy => (
                "busy",
                "The process instance or the server was busy, several times in a row. The job is tried again.",
            ),
            Self::Database => (
                "database",
                "The database was gone or did not answer in time, several times in a row. The job is tried again.",
            ),
        }
    }
}

/// What happened to a schedule when one of its jobs was due.
enum GoneOn {
    /// It goes on, and this start has its turn. How long until the next one.
    Next(Duration),
    /// The same, but somebody has planned that time before.
    Again,
    /// This start has its turn, and it is the last one.
    Last {
        is_cron: bool,
    },
    /// This start has its turn. An earlier attempt has gone on with the schedule.
    Before,
    /// There is nothing to start: another node has the job, or a later version is there.
    Over,
    Damaged,
}

/// What the end of a lease has left.
enum Ended {
    /// So many attempts.
    Attempts(i32),
    /// The job was put back so many times in a row.
    PutBack(i32),
    GivenBack,
}

impl Verdict {
    fn of(error: &CommandError) -> Self {
        let busy = Self::NotNow(Reason::Busy);
        let no_database = Self::NotNow(Reason::Database);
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
            // The instance is too small to be the reason.
            CommandError::SlowInstance { is_large: false } => no_database,
            CommandError::ShuttingDown => Self::GiveBack,
            CommandError::Busy | CommandError::Definition(LoadError::Busy) => busy,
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
        CommandError::Schedule(_) => (
            "schedule-damaged",
            "The job does not say when the timer fires next. A new deployment of the process begins a new schedule.".into(),
        ),
        CommandError::SlowInstance { .. } => (
            "instance-too-slow",
            "Loading the process instance has taken too long.".into(),
        ),
        CommandError::NotCompiled(_)
        | CommandError::TooLargeForNode { .. }
        | CommandError::Definition(_) => (
            "node-cannot-run",
            "No node could run the process yet, because of its version or its limits.".into(),
        ),
        _ => (
            INTERNAL,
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

/// Whether the statement has ended because somebody else has locked the row.
fn is_locked(error: &StoreError) -> bool {
    match error {
        StoreError::Db(error) => sqlstate(error).as_deref() == Some("55P03"),
        _ => false,
    }
}

impl Runner {
    async fn run(self: Arc<Self>, job: Acquired, token: String, lease: Duration) -> After {
        let deadline = Instant::now() + lease;
        let done = if job.kind == TIMER_START_JOB {
            self.start(&job, &token).await
        } else {
            let is_timer = job.kind == TIMER_JOB;
            let done = self.commands.run_job(job.id, is_timer, token.clone());
            let done = done.await.map(drop);
            done.map_err(|error| (Verdict::of(&error), error))
        };
        let Err((mut verdict, error)) = done else {
            return None;
        };
        tracing::debug!(job = %job.id, %error, ?verdict, "a job has not succeeded");
        if verdict == Verdict::Gone {
            return None;
        }
        let is_slow = matches!(error, CommandError::SlowInstance { .. });
        // Without the database, it tries again as long as nobody else can have the job.
        loop {
            match self.end_lease(&job, &token, verdict, &error).await {
                Ok(ended) => {
                    if let Some(ended) = ended {
                        self.log(&job, verdict, &error, &ended);
                        let is_failed = matches!(ended, Ended::Attempts(left) if left <= 0);
                        if let (true, Some(definition)) = (is_failed, start_of(&job)) {
                            self.trim(definition).await;
                        }
                    }
                    let is_busy = verdict == Verdict::NotNow(Reason::Busy);
                    return is_busy.then(|| Reason::Busy.pause());
                }
                Err(problem) => {
                    if is_slow && !is_locked(&problem) {
                        // The database does not answer this either, so it was not the
                        // instance.
                        verdict = Verdict::NotNow(Reason::Database);
                    }
                    tracing::debug!(job = %job.id, error = %problem, "a job was not given back");
                    if self.commands.is_closed() || Instant::now() >= deadline {
                        return None;
                    }
                }
            }
            sleep(random_between(NO_DATABASE.0, NO_DATABASE.1)).await;
        }
    }

    /// Goes on with the schedule, and then starts the instance.
    async fn start(&self, job: &Acquired, token: &str) -> Result<(), (Verdict, CommandError)> {
        let Some(definition) = job.definition else {
            return Err((Verdict::Failed, CommandError::Schedule(job.id)));
        };
        if job.has_cycle {
            match self.go_on(job.id, definition, token).await {
                Ok(GoneOn::Next(after)) => self.commands.wakes().jobs_created(after),
                Ok(GoneOn::Again) => {
                    tracing::warn!(job = %job.id, %definition, "the next start of a schedule was planned before");
                }
                Ok(GoneOn::Last { is_cron: false }) => {
                    tracing::info!(job = %job.id, %definition, "a schedule has ended: this is its last start");
                }
                Ok(GoneOn::Last { is_cron: true }) => {
                    tracing::warn!(job = %job.id, %definition, "a schedule has ended, because its cron expression has no later time");
                }
                Ok(GoneOn::Before) => {}
                Ok(GoneOn::Over) => return Ok(()),
                // Only new retries can help, and they are not for a job that is damaged. But
                // somebody has to see it.
                Ok(GoneOn::Damaged) => {
                    return Err((Verdict::Failed, CommandError::Schedule(job.id)));
                }
                Err(error) if is_locked(&error) => {
                    return Err((Verdict::NotNow(Reason::Busy), CommandError::Busy));
                }
                // Whatever the database has said, the job was not to blame: no attempt may
                // be used up as long as it carries the cycle.
                Err(error) => {
                    let error = CommandError::Runtime(error.into());
                    return Err((Verdict::NotNow(Reason::Database), error));
                }
            }
        }
        let start = StartJob {
            id: job.id,
            token: token.to_owned(),
        };
        let started = self.commands.start_by_timer(definition, start).await;
        started
            .map(drop)
            .map_err(|error| (Verdict::of(&error), error))
    }

    /// The first transaction of a start: writes the job of the next repetition and takes the
    /// cycle off this one.
    async fn go_on(&self, job: Uuid, definition: Uuid, token: &str) -> Result<GoneOn, StoreError> {
        let token = token.to_owned();
        let work: Work<GoneOn> = Box::new(move |connection| {
            Box::pin(async move {
                rows::limit_locks(connection, LOCKED).await?;
                let due = schedules::due(connection, job, &token, definition).await?;
                let Some(due) = due else {
                    return Ok(GoneOn::Over);
                };
                if !due.is_latest {
                    schedules::end(connection, job).await?;
                    return Ok(GoneOn::Over);
                }
                let Some(cycle) = &due.cycle else {
                    return Ok(GoneOn::Before);
                };
                let is_cron = !cycle.trim_start().starts_with('R');
                let Ok(next) = next_time(&due) else {
                    return Ok(GoneOn::Damaged);
                };
                let retry_cycle = due.retry_policy.and_then(|text| text.parse().ok());
                let retry_cycle: RetryCycle = retry_cycle.unwrap_or_default();
                let job_of = |planned_at| schedules::Next {
                    id: new_id(),
                    planned_at,
                    retries: i32::try_from(retry_cycle.attempts()).unwrap_or(i32::MAX),
                };
                let is_written = schedules::go_on(connection, job, next.map(job_of)).await?;
                schedules::trim(connection, definition).await?;
                Ok(match next {
                    None => GoneOn::Last { is_cron },
                    Some(_) if !is_written => GoneOn::Again,
                    Some(next) => {
                        let after = Duration::try_from(next.duration_since(due.now));
                        GoneOn::Next(after.unwrap_or_default())
                    }
                })
            })
        });
        let _place = self.commands.place().await;
        transaction(connection(self.commands.pool()).await?, work).await
    }

    /// Removes the oldest failed start above the limit, after another one has failed for good.
    ///
    /// It is a transaction of its own, which locks the definition and waits for no job. So it
    /// is in nobody's way, and a deployment does not keep the failed start from ending its
    /// lease. If it does not work, the next repetition or failure does it.
    async fn trim(&self, definition: Uuid) {
        let work: Work<()> = Box::new(move |connection| {
            Box::pin(async move {
                rows::limit_locks(connection, LOCKED).await?;
                schedules::trim(connection, definition).await
            })
        });
        let _place = self.commands.place().await;
        let done = match connection(self.commands.pool()).await {
            Ok(connection) => transaction(connection, work).await,
            Err(error) => Err(error),
        };
        if let Err(error) = done {
            tracing::debug!(%definition, %error, "failed starts of a schedule were not removed");
        }
    }

    /// Returns `None` if the lease is lost or the job is gone.
    async fn end_lease(
        &self,
        job: &Acquired,
        token: &str,
        verdict: Verdict,
        error: &CommandError,
    ) -> Result<Option<Ended>, StoreError> {
        let (id, token) = (job.id, token.to_owned());
        let millis = |pause: Duration| i64::try_from(pause.as_millis()).unwrap_or(i64::MAX);
        let ((code, text), pause) = match verdict {
            Verdict::NotNow(reason) => {
                let (code, text) = reason.failure();
                ((code, text.to_owned()), reason.pause())
            }
            _ => {
                let cycle = job
                    .retry_policy
                    .as_deref()
                    .and_then(|text| text.parse().ok());
                let cycle: RetryCycle = cycle.unwrap_or_default();
                let left = u32::try_from(job.retries - 1).unwrap_or(0);
                (failure(error), cycle.pause(left))
            }
        };
        let pause = millis(pause);
        let is_slow = matches!(error, CommandError::SlowInstance { .. });
        let start_of = start_of(job);
        let work: Work<Option<Ended>> = Box::new(move |connection| {
            Box::pin(async move {
                if is_slow {
                    rows::limit_locks(connection, LOCKED).await?;
                }
                let failure = Failure {
                    code,
                    message: &text,
                };
                Ok(match verdict {
                    Verdict::Failed => {
                        let left = rows::fail(connection, id, &token, failure, pause).await?;
                        if let (Some(_), Some(definition)) = (left, start_of) {
                            // It has not taken the node down.
                            schedules::works(connection, definition).await?;
                        }
                        left.map(Ended::Attempts)
                    }
                    Verdict::NotHere => rows::put_back_unusable(connection, id, &token, failure)
                        .await?
                        .map(Ended::Attempts),
                    Verdict::NotNow(_) => rows::put_back(connection, id, &token, failure, pause)
                        .await?
                        .map(Ended::PutBack),
                    Verdict::GiveBack | Verdict::Gone => rows::give_back(connection, id, &token)
                        .await?
                        .then_some(Ended::GivenBack),
                })
            })
        });
        let _place = self.commands.place().await;
        transaction(connection(self.commands.pool()).await?, work).await
    }

    /// Once for each definition and kind of error, once more when the first job stops, and
    /// once for each reason why jobs are put back often. An error that only the log
    /// explains is named once for each instance. Nothing here has values.
    fn log(&self, job: &Acquired, verdict: Verdict, error: &CommandError, ended: &Ended) {
        let code = match verdict {
            Verdict::NotNow(reason) => reason.failure().0,
            _ => failure(error).0,
        };
        let is_stopped = match ended {
            Ended::Attempts(left) => *left <= 0,
            Ended::PutBack(times) if *times >= rows::OFTEN => false,
            Ended::PutBack(_) | Ended::GivenBack => return,
        };
        let problem = if code == INTERNAL {
            (Some(job.instance), code, false)
        } else {
            (job.definition, code, is_stopped)
        };
        if !self.logged.is_new(problem) {
            return;
        }
        let definition = job.definition.map(tracing::field::display);
        let id = job.id;
        let has_instance = job.kind != TIMER_START_JOB;
        let instance = has_instance.then(|| tracing::field::display(job.instance));
        match ended {
            _ if is_stopped => {
                tracing::error!(job = %id, instance, definition, code, %error, "a job has no attempts left. It runs again when somebody sets its retries");
            }
            Ended::Attempts(left) => {
                tracing::warn!(job = %id, instance, definition, code, %error, left, "a job has failed and is tried again");
            }
            _ => {
                tracing::warn!(job = %id, instance, definition, code, %error, "a job was put back several times in a row without an attempt. It pauses longer each time, up to a minute");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use uuid::Uuid;

    use super::{
        Acquired, JobOptions, LoadError, LookOn, MAX_LEASE, MAX_MESSAGE, MAX_REMEMBERED,
        MAX_UNHEARD, Missed, Running, Turns, Unheard, Verdict, failure, pause_until,
    };
    use crate::core::{Cause, DecodeError, ExecutionError};
    use crate::expr::ExprError;
    use crate::runtime::{CommandError, CommandOptionsError, RuntimeError};
    use tokio::time::{Instant, sleep};

    fn execution(cause: Cause) -> CommandError {
        ExecutionError {
            element: Some("A".into()),
            cause,
        }
        .into()
    }

    #[tokio::test]
    async fn looks_begin_again_once_if_they_can_have_missed_a_job() {
        const LATER: Duration = Duration::from_millis(20);
        // What happens between the first look, which stops inside, and the second one.
        for (news, next, begins_again) in [
            (false, None, false),
            (true, None, true),
            (false, Some(LATER), true),
            (false, Some(LATER * 1_000), false),
        ] {
            let mut missed = Missed::default();
            // The first look sees what was before.
            missed.news();
            missed.look(false);
            assert!(!missed.looked(Instant::now(), next, false, false));
            sleep(LATER).await;
            if news {
                missed.news();
            }
            missed.look(true);
            assert!(!missed.looked(Instant::now(), None, false, false));
            missed.look(true);
            let found = missed.looked(Instant::now(), None, true, false);
            assert_eq!(found, begins_again, "{news}, {next:?}");
            // The next pass has nothing to repeat.
            missed.look(false);
            assert!(!missed.looked(Instant::now(), None, true, false));
        }
        // A look that has read all due jobs has missed none.
        let mut missed = Missed::default();
        missed.news();
        missed.look(true);
        assert!(!missed.looked(Instant::now(), None, true, true));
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
            (
                db(sqlx::Error::PoolTimedOut),
                "NotNow(Database)",
                "internal-error",
            ),
            (CommandError::Busy, "NotNow(Busy)", "internal-error"),
            (CommandError::ShuttingDown, "GiveBack", "internal-error"),
            (
                CommandError::SlowInstance { is_large: true },
                "Failed",
                "instance-too-slow",
            ),
            (
                CommandError::SlowInstance { is_large: false },
                "NotNow(Database)",
                "instance-too-slow",
            ),
            (CommandError::Timeout, "NotNow(Database)", "internal-error"),
            (
                CommandError::UnknownResult,
                "NotNow(Database)",
                "internal-error",
            ),
            (LoadError::Busy.into(), "NotNow(Busy)", "node-cannot-run"),
            (
                LoadError::Timeout.into(),
                "NotNow(Database)",
                "node-cannot-run",
            ),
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
            options.check(slots, Duration::from_secs(10))
        };
        assert_eq!(running(None, 12), Ok(8));
        assert_eq!(running(None, 1), Ok(1));
        assert_eq!(running(Some(0), 1), Ok(0));
        assert_eq!(running(Some(3), 3), Ok(3));
        let error = CommandOptionsError::Jobs { jobs: 4, slots: 3 };
        assert_eq!(running(Some(4), 3), Err(error));
    }

    fn job(instance: Uuid, definition: Uuid) -> Acquired {
        Acquired {
            kind: super::ASYNC_JOB.to_owned(),
            id: Uuid::nil(),
            instance,
            definition: Some(definition),
            retries: 1,
            retry_policy: None,
            has_cycle: false,
        }
    }

    #[tokio::test]
    async fn the_last_turns_of_the_latest_definitions_are_remembered() {
        let mut running = Running::default();
        for definition in (0..=MAX_REMEMBERED as u128).chain([1]) {
            let task = running.tasks.spawn(async { None }).id();
            running.began(task, &job(Uuid::nil(), Uuid::from_u128(definition)));
        }
        while !running.tasks.is_empty() {
            running.next().await;
        }
        let turns = running.turns();
        assert_eq!(turns.len(), MAX_REMEMBERED);
        let last = |definition| {
            let of = |turns: &&Turns| turns.definition == Uuid::from_u128(definition);
            turns.iter().find(of).map(|turns| turns.last)
        };
        let latest = MAX_REMEMBERED as i64 + 2;
        assert_eq!([last(0), last(1), last(2)], [None, Some(latest), Some(3)]);
    }

    #[test]
    fn leases_that_a_node_has_not_heard_of_are_ended_until_they_are_over() {
        let mut unheard = Unheard::default();
        let begin = Instant::now();
        let second = Duration::from_secs(1);
        unheard.add("a".into(), begin + second);
        unheard.add("b".into(), begin + 3 * second);
        // Time alone changes nothing, only a look that has worked.
        assert_eq!(unheard.tokens(), ["a", "b"]);
        unheard.ended(begin);
        assert_eq!(unheard.tokens(), ["a", "b"]);
        unheard.ended(begin + 2 * second);
        assert_eq!(unheard.tokens(), ["b"]);
        for _ in 0..MAX_UNHEARD {
            unheard.add("c".into(), begin);
        }
        assert_eq!(unheard.tokens(), vec!["c"; MAX_UNHEARD]);
    }

    #[test]
    fn looks_pause_longer_only_after_all_jobs_were_seen() {
        let mut look_on = LookOn::default();
        let mut pauses = |is_inside, count| -> Vec<_> {
            let pauses = (0..count).map(|_| look_on.pause(is_inside).as_millis());
            pauses.collect()
        };
        assert_eq!(pauses(true, 3), [20, 20, 20]);
        assert_eq!(pauses(false, 2), [20, 40]);
        assert_eq!(pauses(true, 1), [20]);
        assert_eq!(pauses(false, 3), [80, 160, 250]);
    }

    /// Timers that are due one after another share a look.
    #[test]
    fn a_look_for_a_job_of_the_future_has_a_least_pause() {
        for (next, pause) in [(0, 20), (1, 20), (19, 20), (20, 21), (3_000, 3_001)] {
            let found = pause_until(Duration::from_millis(next));
            assert_eq!(found, Duration::from_millis(pause), "{next}");
        }
        assert_eq!(pause_until(Duration::MAX), Duration::MAX);
    }

    #[tokio::test]
    async fn an_instance_that_was_busy_is_left_alone_for_a_moment() {
        let ids = [1, 2, 3].map(Uuid::from_u128);
        let mut running = Running::default();
        let pause = Duration::from_millis(100);
        for (instance, after) in [(ids[0], None), (ids[1], Some(pause))] {
            let task = running.tasks.spawn(async move { after }).id();
            running.began(task, &job(instance, ids[2]));
        }
        let turns = |running| Turns {
            definition: ids[2],
            running,
            last: 2,
        };
        assert_eq!(running.turns(), [turns(2)]);
        let begin = Instant::now();
        while !running.tasks.is_empty() {
            running.next().await;
        }
        assert_eq!(running.turns(), [turns(0)]);
        let left_alone = running.instances();
        if begin.elapsed() < pause {
            assert_eq!(left_alone, [ids[1]]);
        }
        sleep(pause).await;
        assert!(running.instances().is_empty());
    }

    #[test]
    fn a_lease_is_longer_than_a_command_waits_and_has_a_limit() {
        let wait = Duration::from_secs(10);
        let check = |max_running, lease| JobOptions { max_running, lease }.check(3, wait);
        let error = CommandOptionsError::Lease {
            least: wait,
            most: MAX_LEASE,
        };
        for wrong in [Duration::ZERO, wait, MAX_LEASE + wait, Duration::MAX] {
            assert_eq!(check(None, wrong), Err(error.clone()), "{wrong:?}");
            assert_eq!(check(Some(0), wrong), Ok(0), "it has no leases");
        }
        for lease in [wait + Duration::from_millis(1), MAX_LEASE] {
            assert_eq!(check(None, lease), Ok(2));
        }
    }
}
