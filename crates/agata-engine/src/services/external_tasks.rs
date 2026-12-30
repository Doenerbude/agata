//! External tasks for workers: fetching them, waiting for them, and changing their locks
//! (ADR-0067).
//!
//! **Fetching** first makes room for the answer, and then does everything in one
//! transaction: it locks the rows, reads the variables, writes them as JSON, and only then
//! gives the tasks to the worker. So whatever goes wrong, no task is locked without
//! an answer, unless the connection to the database or to the client is lost at the very
//! end. Then the locks expire.
//!
//! **Waiting** holds nothing but the request itself. After its time, no new look begins. The
//! last one can still go on for [`RESERVE`], with its waiting for room, and then for the
//! commit.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_store_pg::external_task::{
    self as rows, Change, Changed, FreeTask, Reader, SeenVariable, Sizes,
};
use agata_store_pg::{StoreError, begin, sqlstate, tested};
use jiff::Timestamp;
use sqlx::{PgConnection, PgTransaction};
use tokio::sync::{Semaphore, oneshot};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use uuid::Uuid;

use super::variables::{Bare, Needs, append, entry_memory, len};
use super::{Caller, DefinitionRef, READ_LIMIT, ServiceError, Services, Statement};
use crate::core::STORED_FORMAT;
use crate::runtime::{CommandError, Completed, Once, Woken};
use crate::variable::{Numbers, Variable};

/// The longest message of an error of a worker, in bytes. A longer one is cut.
pub const MAX_ERROR_MESSAGE: usize = 1024;

/// The longest details of an error of a worker, in bytes. Longer ones are cut.
pub const MAX_ERROR_DETAILS: usize = 64 * 1024;

/// The most retries that somebody can give to a task. A worker is free to send more.
pub const MAX_TASK_RETRIES: i32 = super::MAX_JOB_RETRIES;

/// How long the last look of a request can go on after the request has waited long
/// enough. Without waiting, that is all of its time.
const RESERVE: Duration = READ_LIMIT;

/// After this time, a transaction tells the server again how much is left.
const LIMIT_AGAIN: Duration = Duration::from_secs(1);

/// How often there is another try with more room.
const TRIES_AGAIN: usize = 3;

/// The memory with which a fetch begins, for each task that is wanted. Most tasks need no
/// more, and then there is one transaction.
const FIRST_MEMORY: usize = 8 * 1024;

/// How many variables of tasks one fetch looks at, except for a single task that has more.
const MAX_ENTRIES: i64 = 100_000;

/// A variable counts at least as many bytes in the size of its instance (ADR-0059).
const LEAST_SIZE: i64 = 64;

/// How long a change of a lock waits before it tries again a row that somebody is
/// working on.
pub(super) const PAUSE: Duration = Duration::from_millis(20);

/// What a worker wants.
#[derive(Clone)]
pub struct FetchQuery {
    pub worker: String,
    /// At least one.
    pub max_tasks: usize,
    /// Each topic only once.
    pub topics: Vec<TopicQuery>,
    pub numbers: Numbers,
    /// How long it waits if there is no task.
    pub wait: Duration,
    /// The most bytes of all tasks in the answer.
    pub max_len: usize,
    /// A fetch ends before it needs more memory than this, unless its only task does.
    pub max_memory: usize,
    /// The bytes of a task in the answer without its variables.
    pub task_len: fn(&LockedTask) -> usize,
}

#[derive(Clone)]
pub struct TopicQuery {
    pub topic: String,
    pub lock: Duration,
    /// Only these variables. `None` for all that the task sees.
    pub variables: Option<Vec<String>>,
}

/// A task that a worker has now.
///
/// No `Debug`: it has values and other data of a process.
pub struct LockedTask {
    pub id: Uuid,
    pub topic: String,
    pub worker: String,
    /// Counted from the choice of the task. Reading its variables is part of the lock.
    pub lock_expires_at: Timestamp,
    pub instance: Uuid,
    pub definition: DefinitionRef,
    pub element: String,
    pub business_key: Option<String>,
    pub priority: i32,
    /// `None` until the task has failed once.
    pub retries: Option<i32>,
    /// Of the last failure.
    pub error_message: Option<String>,
    /// Fields of the model whose expression gave no value.
    pub not_set: Vec<String>,
    pub created_at: Timestamp,
    /// An object as in ADR-0065, sorted by name.
    pub variables: Vec<u8>,
    /// There are so many variables that not even all names fit.
    pub more_variables: bool,
}

/// The result of a worker.
#[derive(Debug, Clone, Default)]
pub struct Completion {
    pub worker: String,
    pub variables: BTreeMap<String, Variable>,
    /// Only conditions and outputs of the task see them.
    pub local_variables: BTreeMap<String, Variable>,
}

/// What a worker or somebody else does with a lock.
///
/// No `Debug`: the texts of an error can have personal data.
#[derive(Clone)]
pub enum LockChange {
    /// It ends after this time from now.
    Extend { worker: String, lock: Duration },
    /// The worker could not do the task. After the pause, others can have it if there
    /// are retries left. The texts are cut.
    Fail {
        worker: String,
        retries: i32,
        pause: Duration,
        message: Option<String>,
        details: Option<String>,
    },
    /// Everybody can have the task now.
    Unlock,
    /// It can be tried so often from now on, from 0 to [`MAX_TASK_RETRIES`]. A lock and a
    /// pause go on.
    SetRetries(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangedLock {
    pub instance: Uuid,
    pub expires_at: Option<Timestamp>,
    pub retries: Option<i32>,
}

/// How a transaction ends.
pub(super) enum End<T> {
    Commit(T),
    Rollback(T),
}

/// The time that a transaction has.
pub(super) struct TimeLimit {
    deadline: Instant,
    /// When the server was told.
    told: Instant,
}

impl TimeLimit {
    async fn begin(connection: &mut PgConnection, deadline: Instant) -> Result<Self, sqlx::Error> {
        let told = Instant::now();
        let left = deadline.saturating_duration_since(told);
        rows::limit_statements(connection, left).await?;
        Ok(Self { deadline, told })
    }

    /// Before another statement: the server counts the time of each one alone.
    async fn renew(&mut self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        if self.told.elapsed() >= LIMIT_AGAIN {
            *self = Self::begin(connection, self.deadline).await?;
        }
        Ok(())
    }
}

/// What a fetch has got.
struct Taken {
    tasks: Vec<LockedTask>,
    /// There can be more tasks.
    left: bool,
    /// Variables that cannot be read, with their instance.
    damaged: Vec<(Uuid, String)>,
}

/// How a try to fetch ends.
enum Try {
    Taken(Taken),
    /// Nothing is locked, and it needs so much memory.
    NoRoom(usize),
}

impl Services {
    /// Completes an external task that `worker` has locked.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`], such as [`ServiceError::NotLocked`].
    pub async fn complete_external_task(
        &self,
        caller: Caller,
        task: Uuid,
        completion: Completion,
        once: Option<Once<Completed>>,
        guard: impl Any + Send + Sync,
    ) -> Result<Completed, ServiceError> {
        let commands = self.commands.with_guard(Arc::new(guard));
        let commands = commands.with_record(caller.record(once));
        let Completion {
            worker,
            variables,
            local_variables,
        } = completion;
        let done = commands.complete_external_task(task, worker, variables, local_variables);
        self.logged(done.await)
    }

    /// Locks free tasks for a worker: the highest priority first, then the oldest. If there
    /// are none, it waits for one.
    ///
    /// `room` makes room for so many bytes until this time, or returns `None` if there is
    /// none.
    /// The result comes with it, unless there are no tasks. `place` is asked once, before
    /// it waits, and returns `None` if too many wait already.
    ///
    /// A caller that gives up while it waits changes nothing. If it does so during the
    /// transaction, that is rolled back.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`]. No task is locked then, except perhaps with
    /// [`CommandError::UnknownResult`].
    pub async fn fetch_and_lock<G: Send + 'static, R: Future<Output = Option<G>>, P>(
        &self,
        _caller: Caller,
        query: FetchQuery,
        room: impl Fn(usize, Instant) -> R,
        place: impl FnOnce() -> Option<P>,
    ) -> Result<(Vec<LockedTask>, Option<G>), ServiceError> {
        let wakes = self.commands.wakes();
        let closing = || Err(ServiceError::Command(CommandError::ShuttingDown));
        if wakes.is_closing() {
            return closing();
        }
        let until = Instant::now() + query.wait;
        let end = until + RESERVE;
        let names = Arc::new(query.topics.iter().map(|t| t.topic.clone()).collect());
        // Before the first look, so that no task is missed in between.
        let mut ticket = (!query.wait.is_zero()).then(|| wakes.wait_for(Arc::clone(&names)));
        let query = Arc::new(query);
        let mut place = Some(place);
        let mut _own_place = None;
        loop {
            let (tasks, guard) = self.fetch(&query, &names, &room, end).await?;
            if !tasks.is_empty() {
                if let Some(ticket) = &mut ticket {
                    ticket.has_looked();
                }
                return Ok((tasks, Some(guard)));
            }
            drop(guard);
            let Some(ticket) = &mut ticket else {
                return Ok((tasks, None));
            };
            ticket.has_looked();
            if let Some(place) = place.take() {
                _own_place = Some(place().ok_or(ServiceError::TooManyWaiting)?);
            }
            match ticket.woken(until).await {
                Woken::Look => {}
                Woken::Closing => return closing(),
                Woken::TimeOver => return Ok((tasks, None)),
            }
        }
    }

    /// Looks for tasks once, with more room if they need it.
    async fn fetch<G: Send + 'static, R: Future<Output = Option<G>>>(
        &self,
        query: &Arc<FetchQuery>,
        names: &Arc<Vec<String>>,
        room: &impl Fn(usize, Instant) -> R,
        end: Instant,
    ) -> Result<(Vec<LockedTask>, G), ServiceError> {
        let mut memory = query
            .max_tasks
            .saturating_mul(FIRST_MEMORY)
            .min(query.max_memory);
        for _ in 0..=TRIES_AGAIN {
            let guard = room(memory, end).await.ok_or(ServiceError::Busy)?;
            let wanted = query.clone();
            let (wakes, names) = (self.commands.wakes().clone(), names.clone());
            let taken = self.transaction(
                &self.fetches,
                guard,
                end,
                true,
                move |connection, limit| Box::pin(take(connection, limit, wanted, memory)),
                move |taken: Option<&Try>| {
                    // Others may have looked while these rows were locked. This is also
                    // for a client that is gone: its tasks are free again.
                    let is_done = matches!(taken, Some(Try::Taken(Taken { left: false, .. })));
                    if !is_done {
                        wakes.check(&names);
                    }
                },
            );
            match taken.await? {
                (Try::Taken(taken), guard) => {
                    for (instance, name) in taken.damaged {
                        let name = quote(&name);
                        if self.logged.is_new(format!("{instance} {name}")) {
                            tracing::warn!(%instance, name, "a stored variable cannot be read");
                        }
                    }
                    return Ok((taken.tasks, guard));
                }
                (Try::NoRoom(needed), _) => memory = needed,
            }
        }
        Err(ServiceError::Busy)
    }

    /// Changes the lock of a task.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`], such as [`ServiceError::NotLocked`].
    pub async fn change_lock(
        &self,
        _caller: Caller,
        task: Uuid,
        mut change: LockChange,
        guard: impl Send + 'static,
    ) -> Result<ChangedLock, ServiceError> {
        if let LockChange::Fail {
            message, details, ..
        } = &mut change
        {
            cut(message, MAX_ERROR_MESSAGE);
            cut(details, MAX_ERROR_DETAILS);
        }
        if let LockChange::SetRetries(retries) = &mut change {
            *retries = (*retries).clamp(0, MAX_TASK_RETRIES);
        }
        let deadline = Instant::now() + READ_LIMIT;
        let change = Arc::new(change);
        let mut guard = guard;
        loop {
            let (wakes, wanted) = (self.commands.wakes().clone(), change.clone());
            let changed = self.transaction(
                &self.lock_changes,
                guard,
                deadline,
                false,
                move |connection, _| {
                    Box::pin(async move {
                        let changed =
                            rows::change(connection, task, wanted.row(), STORED_FORMAT).await?;
                        Ok(End::Commit(changed))
                    })
                },
                move |changed: Option<&Changed>| {
                    if let Some(Changed::Done(changed)) = changed
                        && changed.is_written
                        && changed.is_free
                        && changed.retries.is_none_or(|retries| retries > 0)
                    {
                        wakes.created([&*changed.topic]);
                    }
                },
            );
            let (changed, own) = changed.await?;
            guard = own;
            return match changed {
                Changed::Done(changed) => Ok(ChangedLock {
                    instance: changed.instance,
                    expires_at: changed.expires_at,
                    retries: changed.retries,
                }),
                Changed::NoSuchTask => Err(ServiceError::NoSuchTask(task)),
                Changed::NotLocked => Err(ServiceError::NotLocked(task)),
                Changed::Expired => Err(ServiceError::LockExpired(task)),
                Changed::TooNew => Err(ServiceError::NotOnThisNode),
                Changed::Busy if Instant::now() + PAUSE < deadline => {
                    sleep(PAUSE).await;
                    continue;
                }
                Changed::Busy => Err(ServiceError::Busy),
            };
        }
    }

    /// Runs a transaction in a task of its own, which keeps its place, the connection and
    /// `guard` until it has ended, at the latest at `end` or after [`READ_LIMIT`]. `after`
    /// runs then, also without the caller, with what was stored or found, or with `None` if
    /// nothing was. If `needs_caller`, nothing is stored for a caller that is gone.
    pub(super) async fn transaction<T: Send + 'static, G: Send + 'static>(
        &self,
        places: &Arc<Semaphore>,
        guard: G,
        end: Instant,
        needs_caller: bool,
        work: impl for<'c> FnOnce(&'c mut PgConnection, TimeLimit) -> Statement<'c, End<T>>
        + Send
        + 'static,
        after: impl FnOnce(Option<&T>) + Send + 'static,
    ) -> Result<(T, G), ServiceError> {
        let deadline = end.min(Instant::now() + READ_LIMIT);
        let place = timeout_at(deadline, places.clone().acquire_owned()).await;
        let Ok(Ok(place)) = place else {
            return Err(ServiceError::Busy);
        };
        let mut connection = match timeout_at(deadline, tested(&self.pool)).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(ServiceError::Busy),
            Ok(connection) => self.logged(connection)?,
        };
        let (sender, receiver) = oneshot::channel();
        tokio::spawn(async move {
            let is_wanted = || !needs_caller || !sender.is_closed();
            let (reusable, result) = run(&mut connection, deadline, work, is_wanted).await;
            if reusable {
                drop(connection);
            } else {
                // Nobody knows its state. The server frees the locks as soon as it notices
                // that the connection is closed, which is after a statement that still
                // runs. That one has a limit, too.
                drop(connection.detach());
            }
            drop(place);
            after(result.as_ref().ok());
            // Without its caller, nobody needs the result.
            let _ = sender.send((result, guard));
        });
        match receiver.await {
            Ok((result, guard)) => Ok((self.logged(result)?, guard)),
            Err(_) => self.logged(Err(ServiceError::Lost)),
        }
    }

    /// How many requests wait for tasks and have found nothing yet; only for tests.
    #[doc(hidden)]
    pub fn waiting_requests(&self) -> usize {
        self.commands.wakes().count().1
    }

    /// As [`waiting_requests`](Self::waiting_requests), with those that look right now.
    #[doc(hidden)]
    pub fn requests_for_tasks(&self) -> usize {
        self.commands.wakes().count().0
    }

    /// Whether this node hears of the tasks of others; only for tests.
    #[doc(hidden)]
    pub fn is_listening(&self) -> bool {
        self.commands.wakes().is_listening()
    }
}

impl LockChange {
    fn row(&self) -> Change<'_> {
        match self {
            Self::Extend { worker, lock } => Change::Extend {
                worker,
                lock_ms: millis(*lock),
            },
            Self::Fail {
                worker,
                retries,
                pause,
                message,
                details,
            } => Change::Fail {
                worker,
                retries: *retries,
                pause_ms: millis(*pause),
                message: message.as_deref(),
                details: details.as_deref(),
            },
            Self::Unlock => Change::Unlock,
            Self::SetRetries(retries) => Change::SetRetries(*retries),
        }
    }
}

fn millis(time: Duration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
}

/// Shortens a text to `max` bytes at a character, with a mark.
pub(super) fn cut(text: &mut Option<String>, max: usize) {
    const MARK: char = '…';
    if let Some(text) = text
        && text.len() > max
    {
        text.truncate(text.floor_char_boundary(max.saturating_sub(MARK.len_utf8())));
        text.push(MARK);
        text.shrink_to_fit();
    }
}

/// Runs a transaction. Also says whether the state of the connection is known.
async fn run<T>(
    connection: &mut PgConnection,
    deadline: Instant,
    work: impl for<'c> FnOnce(&'c mut PgConnection, TimeLimit) -> Statement<'c, End<T>>,
    is_wanted: impl Fn() -> bool,
) -> (bool, Result<T, ServiceError>) {
    let worked = timeout_at(deadline, async {
        let mut transaction = begin(connection).await.map_err(|error| match error {
            StoreError::Begin(error) | StoreError::Db(error) => (false, ServiceError::Db(error)),
            _ => (false, ServiceError::Lost),
        })?;
        let worked = match TimeLimit::begin(&mut transaction, deadline).await {
            Ok(limit) => work(&mut transaction, limit).await,
            Err(error) => Err(error),
        };
        let result = match worked {
            Ok(End::Commit(value)) if is_wanted() => return Ok((Some(transaction), value)),
            // Nothing is stored, and nobody sees this error.
            Ok(End::Commit(_)) => Err(ServiceError::Lost),
            Ok(End::Rollback(value)) => Ok(value),
            // The server has ended the statement in time.
            Err(error) if sqlstate(&error).as_deref() == Some("57014") => Err(ServiceError::Busy),
            Err(error) => Err(ServiceError::Db(error)),
        };
        let rolled_back = transaction.rollback().await;
        match result {
            Ok(value) => match rolled_back {
                Ok(()) => Ok((None, value)),
                Err(error) => Err((false, ServiceError::Db(error))),
            },
            Err(error) => Err((rolled_back.is_ok(), error)),
        }
    });
    match worked.await {
        Ok(Ok((Some(transaction), value))) => {
            let (reusable, committed) = commit(transaction).await;
            (reusable, committed.map(|()| value))
        }
        Ok(Ok((None, value))) => (true, Ok(value)),
        Ok(Err((reusable, error))) => (reusable, Err(error)),
        Err(_) => (false, Err(ServiceError::Busy)),
    }
}

async fn commit(transaction: PgTransaction<'_>) -> (bool, Result<(), ServiceError>) {
    match timeout(READ_LIMIT, transaction.commit()).await {
        Ok(Ok(())) => (true, Ok(())),
        // The server says that it has rolled back. No other error is a sure one.
        Ok(Err(error)) if sqlstate(&error).is_some_and(|code| code.starts_with("40")) => {
            (false, Err(ServiceError::Db(error)))
        }
        _ => {
            let unknown = ServiceError::Command(CommandError::UnknownResult);
            (false, Err(unknown))
        }
    }
}

/// Fetches tasks within `memory`.
async fn take(
    connection: &mut PgConnection,
    mut limit: TimeLimit,
    query: Arc<FetchQuery>,
    memory: usize,
) -> Result<End<Try>, sqlx::Error> {
    let topics: Vec<_> = query.topics.iter().map(|t| t.topic.clone()).collect();
    let lock_ms: Vec<_> = query.topics.iter().map(|t| millis(t.lock)).collect();
    let most = i64::try_from(query.max_tasks).unwrap_or(i64::MAX);
    let mut free = rows::choose(connection, &topics, &lock_ms, most, STORED_FORMAT).await?;
    let found = free.len();
    if found == 0 {
        let nothing = Taken {
            tasks: Vec::new(),
            left: false,
            damaged: Vec::new(),
        };
        return Ok(End::Rollback(Try::Taken(nothing)));
    }

    let mut entries = 0_i64;
    let few = free.iter().position(|task| {
        entries = entries.saturating_add(task.variables_size / LEAST_SIZE);
        entries > MAX_ENTRIES
    });
    free.truncate(few.unwrap_or(found).max(1));
    let max_len = i64::try_from(query.max_len).unwrap_or(i64::MAX);
    limit.renew(connection).await?;
    let sizes = rows::sizes(connection, &readers(&query, &free), max_len).await?;
    let chosen = Chosen::new(&query, &free, &sizes);
    if chosen.needs.memory() > memory {
        return Ok(End::Rollback(Try::NoRoom(chosen.needs.memory())));
    }
    free.truncate(chosen.tasks);

    let max_json = i64::try_from(chosen.needs.json).unwrap_or(i64::MAX);
    let readers = readers(&query, &free);
    let most = chosen.variables.saturating_add(1);
    limit.renew(connection).await?;
    let values = rows::values(connection, &readers, max_len, max_json, most).await?;
    if chosen.have_grown(&query, &values) {
        // Another command has changed them since. Its sizes are known now.
        return Ok(End::Rollback(Try::NoRoom(memory)));
    }
    let wanted = query.clone();
    // On a thread of its own, because large values take a while.
    let written = spawn_blocking(move || write(&wanted, free, values)).await;
    let mut taken = written.map_err(|_| sqlx::Error::WorkerCrashed)?;
    taken.left = taken.tasks.len() < found || found >= query.max_tasks;
    let locks: Vec<_> = taken
        .tasks
        .iter()
        .map(|t| (t.id, t.lock_expires_at))
        .collect();
    limit.renew(connection).await?;
    rows::lock(connection, &query.worker, &locks).await?;
    Ok(End::Commit(Try::Taken(taken)))
}

fn readers<'a>(query: &'a FetchQuery, tasks: &[FreeTask]) -> Vec<Reader<'a>> {
    let names = |task: &FreeTask| {
        let topic = query
            .topics
            .iter()
            .find(|topic| topic.topic == task.topic)?;
        topic.variables.as_deref()
    };
    let reader = |task: &FreeTask| Reader {
        task: task.id,
        instance: task.instance,
        names: names(task),
    };
    tasks.iter().map(reader).collect()
}

/// How many of the tasks an answer has, and what they need.
struct Chosen {
    tasks: usize,
    variables: i64,
    needs: Needs,
}

impl Chosen {
    /// The first task is always there.
    fn new(query: &FetchQuery, free: &[FreeTask], sizes: &[Sizes]) -> Self {
        let mut chosen = Self {
            tasks: 0,
            variables: 0,
            needs: Needs::default(),
        };
        for (task, sizes) in free.iter().zip(sizes) {
            let entries = len(sizes.entries).saturating_mul(entry_memory(0));
            let needs = Needs {
                entries: chosen
                    .needs
                    .entries
                    .saturating_add(task_memory(query, task))
                    .saturating_add(entries)
                    .saturating_add(len(sizes.names).saturating_mul(4)),
                // Only a single task can have more, and then some values are left out.
                json: chosen.needs.json.saturating_add(len(sizes.json)),
                one: chosen.needs.one.max(len(sizes.largest)),
            };
            if chosen.tasks > 0 && (needs.json > query.max_len || needs.memory() > query.max_memory)
            {
                break;
            }
            chosen.needs = needs;
            chosen.needs.json = needs.json.min(query.max_len);
            chosen.tasks += 1;
            chosen.variables = chosen.variables.saturating_add(sizes.entries);
        }
        chosen
    }

    /// Whether the variables are not those whose sizes were read. Values that did not
    /// fit are missing then.
    fn have_grown(&self, query: &FetchQuery, values: &[SeenVariable]) -> bool {
        let is_cut = |v: &SeenVariable| !v.fits && len(v.json_size) <= query.max_len;
        i64::try_from(values.len()).is_ok_and(|count| count > self.variables)
            || self.needs.json < query.max_len && values.iter().any(is_cut)
    }
}

/// The memory for a task without its variables.
fn task_memory(query: &FetchQuery, task: &FreeTask) -> usize {
    let text = |text: &Option<String>| text.as_ref().map_or(0, String::len);
    let texts = task.topic.len()
        + task.element.len()
        + task.definition_key.len()
        + text(&task.business_key)
        + text(&task.error_message)
        + query.worker.len();
    // Twice as rows, and escaped in the JSON.
    entry_memory(2 * texts) + 1024
}

/// Writes the variables of the tasks. The result ends before its JSON is too long, but
/// it always has the first task.
fn write(query: &FetchQuery, free: Vec<FreeTask>, values: Vec<SeenVariable>) -> Taken {
    let mut values = values.into_iter().peekable();
    let mut damaged = Vec::new();
    let mut tasks: Vec<LockedTask> = Vec::with_capacity(free.len());
    let mut left = query.max_len;
    for (place, task) in free.into_iter().enumerate() {
        let is_first = place == 0;
        let mut task = LockedTask {
            id: task.id,
            topic: task.topic,
            worker: query.worker.clone(),
            lock_expires_at: task.expires_at,
            instance: task.instance,
            definition: DefinitionRef {
                id: task.definition,
                key: task.definition_key,
                version: task.definition_version,
            },
            element: task.element,
            business_key: task.business_key,
            priority: task.priority,
            retries: task.retries,
            error_message: task.error_message,
            not_set: task.not_set,
            created_at: task.created_at,
            variables: vec![b'{'],
            more_variables: false,
        };
        // A comma between two tasks, and the end of the object.
        let own = (query.task_len)(&task) + 1;
        let max = left.saturating_sub(own + 1);
        let mut fits = own + 2 <= left;
        while let Some(value) = values.next_if(|value| value.task == place) {
            if fits && !append_value(&mut task, query, max, &value, is_first, &mut damaged) {
                fits = false;
            }
        }
        if !fits && !is_first {
            break;
        }
        task.more_variables = !fits;
        task.variables.push(b'}');
        left = left.saturating_sub(own + task.variables.len());
        tasks.push(task);
    }
    Taken {
        tasks,
        left: false,
        damaged,
    }
}

/// Appends a variable to a task. If it is too long, that is up to the next answer, unless
/// it would be the first task there, too.
fn append_value(
    task: &mut LockedTask,
    query: &FetchQuery,
    max: usize,
    value: &SeenVariable,
    is_first: bool,
    damaged: &mut Vec<(Uuid, String)>,
) -> bool {
    let json = &mut task.variables;
    let variable = value.value.as_deref();
    let variable = variable.and_then(|text| Variable::from_stored(&value.kind, text).ok());
    let without = |json: &mut Vec<u8>, reason| {
        let bare = Bare {
            kind: &value.kind,
            size: value.size,
            omitted: Some(reason),
        };
        append(json, max, &value.name, &|text| {
            serde_json::to_writer(text, &bare)
        })
    };
    match variable {
        Some(variable) => {
            let variable = variable.to_client(query.numbers);
            append(json, max, &value.name, &|text| {
                serde_json::to_writer(text, &variable)
            }) || is_first && without(json, "too-large")
        }
        None if !value.fits => {
            (is_first || len(value.json_size) > query.max_len) && without(json, "too-large")
        }
        None => {
            damaged.push((task.instance, value.name.clone()));
            without(json, "unreadable")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cut;

    #[test]
    fn a_long_text_is_cut_at_a_character() {
        for (text, max, expected) in [
            ("abcdef", 6, "abcdef"),
            ("abcdefg", 6, "abc…"),
            ("äääää", 8, "ää…"),
            ("abc", 1, "…"),
        ] {
            let mut text = Some(text.to_owned());
            cut(&mut text, max);
            assert_eq!(text.as_deref(), Some(expected));
        }
    }
}
