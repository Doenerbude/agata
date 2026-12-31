//! What Agata offers to everybody outside: the REST API today, later also MCP
//! (ADR-0051) and `/engine-rest`. All of them have the same rules and errors.
//!
//! Every service gets the [`Caller`] from the start, although nobody can sign in
//! before M7.
//!
//! # Who owns what, and until when
//!
//! A caller counts the memory of its requests and can leave at any time. So
//! **waiting belongs to the caller, and work owns everything that it uses**:
//!
//! - Who waits, for a place, for room or for its turn, holds nothing that others need
//!   and stops as soon as its caller leaves.
//! - Work that has begun is finished in a task or thread of its own. It owns its place,
//!   its connection and the `guard` of the caller, which stands for the memory, and
//!   gives them back when it is done, also if nobody wants the result any more.
//! - A read returns the guard with its result, because the result still needs the
//!   memory. A command and a deployment drop it with their data.
//! - So room is taken before the work, for the most that it can need. After a change,
//!   there is nothing left to wait for that could fail.

use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use agata_model::identifier::IdentifierError;
use agata_store_pg::definition as definition_rows;
use agata_store_pg::idempotency;
use agata_store_pg::read as rows;
use agata_store_pg::{Pool, sqlstate, tested};
use jiff::Timestamp;
use sqlx::PgConnection;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use crate::core::{Definition, Start};
use crate::runtime::{
    Background, CommandError, Commands, Completed, Definitions, DeployError, Deployed,
    DeploymentOptions, Deployments, LoadError, Logged, NewDeployment, Once, Places, Record,
    RequestKey, StoredAnswer,
};
use crate::variable::Variable;

mod definitions;
mod external_tasks;
mod jobs;
mod lists;
mod messages;
mod variables;

pub use crate::runtime::Message;
pub use definitions::{
    DefinitionFile, DefinitionFilter, DefinitionView, MAX_MESSAGES_SHOWN, Messages, Starts,
    WaitingMessage,
};
pub use external_tasks::{
    ChangedLock, Completion, FetchQuery, LockChange, LockedTask, MAX_ERROR_DETAILS,
    MAX_ERROR_MESSAGE, MAX_TASK_RETRIES, TopicQuery,
};
pub use jobs::{ChangedJob, MAX_JOB_RETRIES};
pub use lists::{
    ExternalTaskFilter, InstanceFilter, JobFilter, ListedExternalTask, ListedInstance, ListedJob,
    MAX_PAGE, Order, Page, Range, States, UserTaskFilter,
};
pub use messages::MAX_CORRELATION_VARIABLES;
pub use variables::{VariablePage, VariableQuery};

/// The longest answer of an idempotency key that is read without room for it.
const SHORT_ANSWER: usize = 64 * 1024;

/// How long a read waits for a connection and the database together.
const READ_LIMIT: Duration = Duration::from_secs(10);

/// How many elements that wait an instance shows. It can have 10,000.
pub const MAX_WAITING_SHOWN: usize = 100;

/// How many missing flows a join shows.
pub const MAX_FLOWS_SHOWN: usize = 20;

/// The most memory that [`Services::instance`], [`Services::user_task`] and the lists take
/// with the result and its JSON, if the texts have the usual limits.
pub const READ_MEMORY: usize = 4 * 1024 * 1024;

/// The most memory for the flows that have arrived at joins. The others are not known
/// then.
const MAX_ARRIVALS: i64 = 512 * 1024;

/// How often the log repeats that the database has the same problem.
const LOG_AGAIN: Duration = Duration::from_secs(60);

/// Who uses a service. Before M7 that is always [`Caller::ANONYMOUS`], who may do
/// everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller(());

impl Caller {
    pub const ANONYMOUS: Self = Self(());

    /// Who owns the idempotency keys of the caller.
    fn principal(self) -> &'static str {
        "anonymous"
    }

    fn record<T>(self, once: Option<Once<T>>) -> Option<Record<T>> {
        let principal = self.principal();
        once.map(|once| Record { principal, once })
    }
}

/// Why a service has not done what it should.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServiceError {
    #[error("there is no such process definition")]
    NoSuchDefinition,
    /// It never existed. One that has ended can be read, but not changed.
    #[error("there is no process instance {0}")]
    NoSuchInstance(Uuid),
    /// It never existed, or it is done.
    #[error("there is no task {0}")]
    NoSuchTask(Uuid),
    /// It never existed, or it is done.
    #[error("there is no job {0}")]
    NoSuchJob(Uuid),
    /// The entry of a list after which a page has to begin.
    #[error("the page begins after an entry that is not there")]
    NoSuchPlace,
    /// The external task waits, but this worker does not hold its lock.
    #[error("the task {0} is not locked by this worker")]
    NotLocked(Uuid),
    /// Nothing waits for this message, or whatever does has other values.
    #[error("nothing waits for this message")]
    NoReceiver,
    /// Only one can receive it.
    #[error("more than one receiver fits the message")]
    SeveralReceivers,
    /// See [`CommandOptions::max_message_candidates`](crate::runtime::CommandOptions).
    #[error("everything that the message names is shared by more than {max}")]
    TooManyCandidates { max: u32 },
    #[error("the name of the message cannot be used: {0}")]
    MessageName(IdentifierError),
    #[error("the business key cannot be used: {0}")]
    BusinessKey(IdentifierError),
    #[error("the name of a variable cannot be used: {0}")]
    VariableName(IdentifierError),
    #[error("a message names its receiver by at most {max} variables")]
    TooManyCorrelationVariables { max: usize },
    /// Only a lock that has not expired can be extended.
    #[error("the lock of the task {0} has expired")]
    LockExpired(Uuid),
    /// Nothing was locked. Others have to end their waiting first.
    #[error("too many requests wait for tasks")]
    TooManyWaiting,
    /// The idempotency key belongs to another request, and nothing was changed.
    #[error("the idempotency key was used for another request")]
    KeyReused,
    /// Another request with the same idempotency key was faster, and this one has changed
    /// nothing. [`Services::answer_of`] has the answer.
    #[error("the idempotency key was used meanwhile")]
    KeyUsed,
    /// It belongs to a process that only nodes of a later version know (ADR-0084).
    #[error("this node does not know the format of the process")]
    NotOnThisNode,
    /// Trying again later can help. Nothing was changed.
    #[error("the engine is busy")]
    Busy,
    #[error(transparent)]
    Command(CommandError),
    #[error(transparent)]
    Deploy(DeployError),
    /// A read has failed.
    #[error("the database has reported an error: {0}")]
    Db(#[from] sqlx::Error),
    /// A mistake in Agata. Nothing was changed.
    #[error("reading has ended without a result")]
    Lost,
}

impl From<DeployError> for ServiceError {
    fn from(error: DeployError) -> Self {
        match error {
            DeployError::KeyUsed => Self::KeyUsed,
            error => Self::Deploy(error),
        }
    }
}

impl From<CommandError> for ServiceError {
    fn from(error: CommandError) -> Self {
        match error {
            CommandError::NoSuchInstance(id) => Self::NoSuchInstance(id),
            CommandError::NoSuchTask(id) => Self::NoSuchTask(id),
            CommandError::NotLocked(id) => Self::NotLocked(id),
            CommandError::Definition(LoadError::NotFound(_)) => Self::NoSuchDefinition,
            CommandError::KeyUsed => Self::KeyUsed,
            CommandError::Busy
            | CommandError::SlowInstance { .. }
            | CommandError::Definition(LoadError::Busy | LoadError::Timeout) => Self::Busy,
            error => Self::Command(error),
        }
    }
}

/// Which definition an instance is started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    Id(Uuid),
    Latest(String),
    Version(String, i32),
}

/// `Debug` shows neither the business key nor values.
#[derive(Debug, Clone)]
pub struct NewInstance {
    pub definition: Which,
    pub start: Start,
}

/// What a new instance has become.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    pub definition: Uuid,
    pub completed: Completed,
}

/// A version of a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionRef {
    pub id: Uuid,
    pub key: String,
    pub version: i32,
}

/// An instance, running or ended.
///
/// No `Debug`: the business key can be personal data.
pub struct InstanceView {
    pub id: Uuid,
    pub definition: DefinitionRef,
    pub business_key: Option<String>,
    /// `active`, `completed` or `terminated`; later versions have more.
    pub state: String,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    /// Only joins wait that nothing can reach (ADR-0057).
    pub stuck: bool,
    /// The oldest ones, at most [`MAX_WAITING_SHOWN`].
    pub waiting: Vec<WaitingElement>,
    /// Whether there are more.
    pub more_waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingElement {
    /// Of a task, this is also the ID of the task.
    pub id: Uuid,
    pub element: String,
    pub element_type: String,
    /// Of a boundary event that has not fired: the ID of the activity where it waits.
    pub attached_to: Option<Uuid>,
    pub waits_for: WaitsFor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WaitsFor {
    /// An external task.
    Worker { topic: Option<String> },
    /// A user task.
    User,
    /// An async boundary. `None` if it has no job, which is a mistake in the rows.
    Job(Option<JobState>),
    /// The time of a timer. `None` as for an async boundary.
    Timer(Option<JobState>),
    /// A message. `None` if it has no subscription, which is a mistake in the rows.
    Message { name: Option<String> },
    /// Other paths. `None` if the missing ones are not known: too many have arrived,
    /// or this node cannot use the definition.
    Paths { missing: Option<MissingFlows> },
    /// Something that this version does not know.
    Unknown,
}

/// A job that waits, runs or has failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobState {
    /// `async` or `timer`; later versions have more.
    pub kind: String,
    /// When a timer fires, also if that has failed and is tried again later.
    pub planned_at: Option<Timestamp>,
    /// With 0, it has failed, and nobody runs it until somebody sets its retries.
    pub retries: i32,
    /// A higher one runs first (ADR-0075).
    pub priority: i32,
    /// `None` if it runs right now or has failed.
    pub next_attempt_at: Option<Timestamp>,
    pub error: Option<JobError>,
}

/// Why the last attempt of a job has failed, without values of variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingFlows {
    /// In document order, at most [`MAX_FLOWS_SHOWN`].
    pub flows: Vec<String>,
    /// Whether there are more.
    pub more: bool,
}

/// A user task that waits.
///
/// No `Debug`: users and groups can be personal data.
pub struct UserTaskView {
    pub id: Uuid,
    /// `None` also if this node cannot use the definition.
    pub name: Option<String>,
    pub definition: DefinitionRef,
    pub row: rows::UserTask,
}

/// The services of a node. Cheap to clone.
#[derive(Clone)]
pub struct Services {
    pool: Pool,
    deployments: Deployments,
    definitions: Definitions,
    commands: Commands,
    /// Of reads that use the database, deployments and loading definitions.
    reads: Arc<Semaphore>,
    /// Of fetches of external tasks.
    fetches: Arc<Semaphore>,
    /// Of changes of a lock.
    lock_changes: Arc<Semaphore>,
    /// Tells other nodes about tasks and looks for them, as long as anybody has this.
    background: Background,
    logged: Arc<Logged<String>>,
}

/// A statement or several ones with a connection.
type Statement<'c, T> = Pin<Box<dyn Future<Output = Result<T, sqlx::Error>> + Send + 'c>>;

impl Services {
    pub(crate) fn new(
        pool: Pool,
        deployments: Deployments,
        definitions: Definitions,
        commands: Commands,
        background: Background,
        places: &Places,
    ) -> Self {
        Self {
            pool,
            deployments,
            definitions,
            commands,
            reads: places.reads.clone(),
            fetches: places.fetches.clone(),
            lock_changes: places.lock_changes.clone(),
            background,
            logged: Arc::new(Logged::again_after(LOG_AGAIN)),
        }
    }

    pub(crate) async fn jobs_stopped(&self) {
        self.background.jobs_stopped().await;
    }

    /// The limits for deployments on this node.
    pub fn deployment_options(&self) -> &DeploymentOptions {
        self.deployments.options()
    }

    /// The answer that is stored for an idempotency key, if it was used for the same
    /// request and has not expired. To be asked before a request with a key runs, after
    /// [`ServiceError::KeyUsed`], and before a client hears that something is not there:
    /// the same request can have ended it.
    ///
    /// `turn` is kept until the key is looked up. For a long answer, `room` gets it back and
    /// makes room for so many bytes, or returns `None` if there is none.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`], such as [`ServiceError::KeyReused`].
    pub async fn answer_of<T: Send + 'static, G: Send + 'static>(
        &self,
        caller: Caller,
        key: &RequestKey,
        turn: T,
        room: impl AsyncFnOnce(T, usize) -> Option<G>,
    ) -> Result<Option<(StoredAnswer, Option<G>)>, ServiceError> {
        let (mut found, turn) = self.find_key(caller, key, SHORT_ANSWER, turn).await?;
        let mut guard = None;
        if let Some(long) = found.as_ref().filter(|kept| kept.answer.is_none()) {
            let len = usize::try_from(long.len).unwrap_or(usize::MAX);
            let room = room(turn, len).await.ok_or(ServiceError::Busy)?;
            let (again, room) = self.find_key(caller, key, len, room).await?;
            (found, guard) = (again, Some(room));
        }
        let Some(kept) = found else {
            return Ok(None);
        };
        // Somebody has used the key for another answer meanwhile.
        let body = kept.answer.ok_or(ServiceError::Busy)?;
        let status = u16::try_from(kept.status).map_err(|_| ServiceError::Lost)?;
        Ok(Some((StoredAnswer { status, body }, guard)))
    }

    /// Reads a key without an answer of more than `max` bytes.
    async fn find_key<G: Send + 'static>(
        &self,
        caller: Caller,
        key: &RequestKey,
        max: usize,
        guard: G,
    ) -> Result<(Option<idempotency::Kept>, G), ServiceError> {
        let text = key.key.clone();
        let max = i32::try_from(max).unwrap_or(i32::MAX);
        let read = self.read(guard, move |connection| {
            let principal = caller.principal();
            Box::pin(async move { idempotency::find(connection, principal, &text, max).await })
        });
        match read.await? {
            (Some(kept), _) if kept.hash != key.hash => Err(ServiceError::KeyReused),
            found => Ok(found),
        }
    }

    /// Deploys all files or nothing.
    ///
    /// With `once`, the answer is stored with the deployment. This holds for all services
    /// that have it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Deploy`], or [`ServiceError::KeyUsed`].
    pub async fn deploy(
        &self,
        caller: Caller,
        deployment: NewDeployment,
        once: Option<Once<Deployed>>,
        guard: impl Any + Send + Sync,
    ) -> Result<Deployed, ServiceError> {
        let deployments = self.deployments.with_guard(Arc::new(guard));
        let deployments = deployments.with_record(caller.record(once));
        self.logged(deployments.deploy(deployment).await)
    }

    /// Starts an instance.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn start(
        &self,
        caller: Caller,
        new: NewInstance,
        once: Option<Once<Started>>,
        guard: impl Any + Send + Sync,
    ) -> Result<Started, ServiceError> {
        let definition = match new.definition {
            Which::Id(id) => id,
            Which::Latest(key) => {
                let latest = self.read((), move |connection| {
                    Box::pin(async move { definition_rows::latest(connection, &key).await })
                });
                latest.await?.0.ok_or(ServiceError::NoSuchDefinition)?.0
            }
            Which::Version(key, version) => {
                let found = self.read((), move |connection| {
                    let found =
                        async move { definition_rows::version(connection, &key, version).await };
                    Box::pin(found)
                });
                found.await?.0.ok_or(ServiceError::NoSuchDefinition)?
            }
        };
        let started = move |completed: Completed| Started {
            definition,
            completed,
        };
        let once = once.map(|Once { key, answer }| Once {
            key,
            answer: Box::new(move |completed: &Completed| answer(&started(*completed))),
        });
        let commands = self.commands.with_guard(Arc::new(guard));
        let commands = commands.with_record(caller.record(once));
        let completed = self.logged(commands.start(definition, new.start).await)?;
        Ok(started(completed))
    }

    /// Ends an instance at once. This works with every damaged instance.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn cancel(&self, _caller: Caller, instance: Uuid) -> Result<Completed, ServiceError> {
        self.logged(self.commands.cancel(instance).await)
    }

    /// Completes a user task.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn complete_user_task(
        &self,
        caller: Caller,
        task: Uuid,
        variables: BTreeMap<String, Variable>,
        once: Option<Once<Completed>>,
        guard: impl Any + Send + Sync,
    ) -> Result<Completed, ServiceError> {
        let commands = self.commands.with_guard(Arc::new(guard));
        let commands = commands.with_record(caller.record(once));
        self.logged(commands.complete_user_task(task, variables).await)
    }

    /// An instance with what it waits for, all of the same moment. Damaged rows are no
    /// error: they are shown as they are. `guard` stands for [`READ_MEMORY`].
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn instance<G: Send + 'static>(
        &self,
        _caller: Caller,
        id: Uuid,
        guard: G,
    ) -> Result<(InstanceView, G), ServiceError> {
        // One more tells whether there are more.
        let limit = i64::try_from(MAX_WAITING_SHOWN + 1).unwrap_or(i64::MAX);
        let row = self.read(guard, move |connection| {
            Box::pin(rows::instance(connection, id, limit, MAX_ARRIVALS))
        });
        let (row, guard) = row.await?;
        let mut row = row.ok_or(ServiceError::NoSuchInstance(id))?;
        let more_waiting = row.waiting.len() > MAX_WAITING_SHOWN;
        row.waiting.truncate(MAX_WAITING_SHOWN);
        let mut missing = self.missing(&row).await?;
        let waiting = row
            .waiting
            .into_iter()
            .map(|waiting| WaitingElement {
                id: waiting.id,
                waits_for: match waiting.kind.as_str() {
                    "external_task" => WaitsFor::Worker {
                        topic: waiting.topic,
                    },
                    "user_task" => WaitsFor::User,
                    "async_before" | "async_after" => WaitsFor::Job(waiting.job.map(job_state)),
                    "timer" => WaitsFor::Timer(waiting.job.map(job_state)),
                    "message" => WaitsFor::Message {
                        name: waiting.message,
                    },
                    "join" => WaitsFor::Paths {
                        missing: missing.remove(&waiting.id),
                    },
                    _ => WaitsFor::Unknown,
                },
                element: waiting.element_id,
                element_type: waiting.element_type,
                attached_to: waiting.attached_to,
            })
            .collect();
        let view = InstanceView {
            id,
            definition: DefinitionRef {
                id: row.definition,
                key: row.definition_key,
                version: row.definition_version,
            },
            business_key: row.business_key,
            state: row.state,
            started_at: row.started_at,
            ended_at: row.ended_at,
            stuck: row.stuck,
            waiting,
            more_waiting,
        };
        Ok((view, guard))
    }

    /// The flows that the joins still need. A join that is not in it is one where
    /// they are not known.
    async fn missing(
        &self,
        row: &rows::Instance,
    ) -> Result<HashMap<Uuid, MissingFlows>, ServiceError> {
        let joins: Vec<_> = row
            .waiting
            .iter()
            .filter(|waiting| waiting.kind == "join")
            .filter_map(|join| Some((join, join.arrivals.as_ref()?)))
            .collect();
        if joins.is_empty() {
            return Ok(HashMap::new());
        }
        let Some(definition) = self.usable_definition(row.definition).await? else {
            return Ok(HashMap::new());
        };
        let process = definition.process();
        let missing_at = |element: &str, arrived: &[String]| {
            let element = *process.by_id.get(element)?;
            let arrived: HashSet<&str> = arrived.iter().map(String::as_str).collect();
            let incoming = process.get_element(element)?.incoming.iter();
            let mut missing = incoming
                .filter_map(|flow| Some(process.get_flow(*flow)?.id.as_str()))
                .filter(|flow| !arrived.contains(flow));
            let flows = missing.by_ref().take(MAX_FLOWS_SHOWN);
            Some(MissingFlows {
                flows: flows.map(str::to_owned).collect(),
                more: missing.next().is_some(),
            })
        };
        Ok(joins
            .into_iter()
            .filter_map(|(join, arrived)| Some((join.id, missing_at(&join.element_id, arrived)?)))
            .collect())
    }

    /// `None` if this node cannot use the definition, so trying again does not help.
    /// It needs a connection of its own, so call it before you hold one.
    async fn usable_definition(&self, id: Uuid) -> Result<Option<Arc<Definition>>, ServiceError> {
        match self.definitions.get(id).await {
            Ok(definition) => Ok(Some(definition)),
            Err(LoadError::NotFound(_) | LoadError::Tenant(_) | LoadError::Unusable { .. }) => {
                Ok(None)
            }
            Err(error) => self.logged(Err(CommandError::from(error))),
        }
    }

    /// A user task that waits. `guard` stands for [`READ_MEMORY`].
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn user_task<G: Send + 'static>(
        &self,
        _caller: Caller,
        id: Uuid,
        guard: G,
    ) -> Result<(UserTaskView, G), ServiceError> {
        let row = self.read(guard, move |connection| {
            Box::pin(rows::user_task(connection, id))
        });
        let (row, guard) = row.await?;
        let mut row = row.ok_or(ServiceError::NoSuchTask(id))?;
        let name = match own_name(&mut row) {
            Some(name) => name,
            None => {
                let definition = self.usable_definition(row.definition).await?;
                definition.and_then(|d| element_name(&d, &row.element).map(str::to_owned))
            }
        };
        let view = UserTaskView {
            id,
            name,
            definition: DefinitionRef {
                id: row.definition,
                key: row.definition_key.clone(),
                version: row.definition_version,
            },
            row,
        };
        Ok((view, guard))
    }

    /// Runs a read with a connection that is meant for reads. A caller that gives up
    /// stops only the waiting for it: a read that has begun keeps its place, the
    /// connection and `guard` until it has ended.
    async fn read<T: Send + 'static, G: Send + 'static>(
        &self,
        guard: G,
        statement: impl for<'c> FnOnce(&'c mut PgConnection) -> Statement<'c, T> + Send + 'static,
    ) -> Result<(T, G), ServiceError> {
        self.read_until(Instant::now() + READ_LIMIT, guard, statement)
            .await
    }

    /// The same for a request with its own `deadline`.
    async fn read_until<T: Send + 'static, G: Send + 'static>(
        &self,
        deadline: Instant,
        guard: G,
        statement: impl for<'c> FnOnce(&'c mut PgConnection) -> Statement<'c, T> + Send + 'static,
    ) -> Result<(T, G), ServiceError> {
        let deadline = deadline.min(Instant::now() + READ_LIMIT);
        let place = timeout_at(deadline, self.reads.clone().acquire_owned()).await;
        let Ok(Ok(place)) = place else {
            return Err(ServiceError::Busy);
        };
        let mut connection = match timeout_at(deadline, tested(&self.pool)).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(ServiceError::Busy),
            Ok(connection) => self.logged(connection)?,
        };
        let read = tokio::spawn(async move {
            let result = timeout_at(deadline, statement(&mut connection)).await;
            if result.is_err() {
                // Nobody knows its state, so it is closed.
                drop(connection.detach());
            } else {
                drop(connection);
            }
            drop(place);
            (result, guard)
        });
        match read.await {
            Ok((Ok(result), guard)) => Ok((self.logged(result)?, guard)),
            Ok((Err(_), _)) => Err(ServiceError::Busy),
            Err(_) => self.logged(Err(ServiceError::Lost)),
        }
    }

    /// Logs what a caller must not see, but not for every request. The shell of the
    /// commands logs its own errors.
    fn logged<T, E: Into<ServiceError>>(&self, result: Result<T, E>) -> Result<T, ServiceError> {
        result.map_err(|error| {
            let error = error.into();
            let database = match &error {
                ServiceError::Db(error) | ServiceError::Deploy(DeployError::Db(error)) => {
                    Some(error)
                }
                ServiceError::Command(CommandError::Definition(LoadError::Db(error))) => {
                    Some(&**error)
                }
                ServiceError::Deploy(
                    DeployError::Settings(_)
                    | DeployError::NotStorable { .. }
                    | DeployError::Timeout
                    | DeployError::UnknownResult
                    | DeployError::Lost,
                )
                | ServiceError::Lost => None,
                _ => return error,
            };
            let problem = match database {
                Some(error) => sqlstate(error).unwrap_or_else(|| "database".into()),
                None => error.to_string(),
            };
            if self.logged.is_new(problem) {
                let sqlstate = database.and_then(sqlstate);
                tracing::error!(sqlstate, %error, "a request has failed");
            }
            error
        })
    }
}

/// The name that the task got when it was created (ADR-0073): `None` if it has that of the
/// model, and `Some(None)` if its expression gave no value.
fn own_name(task: &mut rows::UserTask) -> Option<Option<String>> {
    let is_not_set = || task.not_set.iter().any(|field| field == "name");
    (task.name.is_some() || is_not_set()).then(|| task.name.take())
}

fn element_name<'a>(definition: &'a Definition, element: &str) -> Option<&'a str> {
    let process = definition.process();
    let element = process.get_element(*process.by_id.get(element)?)?;
    element.name.as_deref()
}

fn job_state(row: rows::Job) -> JobState {
    let message = row.error;
    JobState {
        kind: row.kind,
        planned_at: row.planned_at,
        retries: row.retries,
        priority: row.priority,
        next_attempt_at: (row.retries > 0 && !row.is_leased).then_some(row.due_at),
        error: row.error_code.map(|code| JobError {
            code,
            message: message.unwrap_or_default(),
        }),
    }
}
