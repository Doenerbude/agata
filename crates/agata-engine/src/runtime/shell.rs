//! Running one command against the database (ADR-0064).
//!
//! What a command takes, always in this order. It waits only while it holds things
//! that come earlier, so nobody waits in a circle:
//!
//! 1. a place among the commands of the node; without one, it ends at once,
//! 2. its turn, if its instance was locked. A `Cancel` knows its instance and takes
//!    its turn at once,
//! 3. room in the memory budget,
//! 4. one of a few places to load its definition, if it was not in the cache.
//!    Loading uses a computing slot and a connection of its own,
//! 5. a database slot, then a computing slot,
//! 6. a connection, and with it the lock of the instance.
//!
//! **Whoever has a computing slot or 6 waits only for the database.** If the instance
//! is locked, if the definition is not there, or if there is too little room to load
//! the instance or to write what the core has made, the attempt gives back everything
//! from 3 on, and what it has computed is dropped. The next one starts with what was
//! missing. So large or locked instances never keep slots from others.
//!
//! A pool has at least as many connections as there are database slots, and nobody
//! waits for anything but the database while it has one. So each command with a slot
//! gets a connection.
//!
//! A `Cancel` evaluates nothing, and PostgreSQL copies the variables to the history
//! without sending them, so it needs no room and no computing slot. It has places of
//! its own for everything else, but not for 6.
//!
//! A job (`runtime/jobs.rs`) is a command like all others, with these differences: it
//! has no place among the commands that wait, because the node takes only a few jobs at
//! once; if its instance is locked, it waits for one turn on this node, and otherwise
//! goes back to the database; and jobs leave a computing slot to the others. For that,
//! a job takes one of a few places **before** its database slot, so that no job has a
//! database slot while it waits for other jobs. Nobody who has such a slot waits for one
//! of these places.
//!
//! An attempt runs in a task of its own, so a caller that gives up stops only
//! waiting. The attempt keeps the [`Guard`] of its command until it has ended.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::mem::{Discriminant, discriminant};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_store_pg::external_task;
use agata_store_pg::instance::{self as rows, Target};
use agata_store_pg::job as job_rows;
use agata_store_pg::message as messages;
use agata_store_pg::schedule::{self as schedules, Turn as Turned};
use agata_store_pg::{Pool, StoreError, begin, sqlstate};
use sqlx::{Connection, PgConnection, PgTransaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout, timeout_at};
use uuid::Uuid;

use super::budget::{Budget, Room, SMALL};
use super::definitions::{Definitions, LoadError};
use super::guard::Guard;
use super::history;
use super::instance::{
    LockedInstance, RuntimeError, Sizes, ToCancel, end_without_definition, load, load_to_cancel,
    lock_target, memory_for, store_rows, store_warnings,
};
use super::logged::Logged;
use super::message::Message;
use super::once::{NotKept, Record};
use super::places::Places;
use super::slots::ComputingSlots;
use super::turns::{Turn, Turns};
use super::wakes::Wakes;
use crate::Clock;
use crate::core::{
    Cause, Command, CommandLimits, Ctx, DecodeError, Definition, DueCycle, ExecutionError,
    InstanceState, JobKind, MappingError, Outcome, Repeat, RowChange, STORED_FORMAT, Start,
    execute,
};
use crate::expr::ExprError;
use crate::id::new_id;
use crate::variable::Variable;

/// How often a command runs again after an error that surely changed nothing.
const REPEATS: u32 = 3;

/// The pause before an instance that was locked is tried again: random, and
/// longer each time up to the second one.
const PAUSE: (Duration, Duration) = (Duration::from_millis(5), Duration::from_millis(200));

/// How many commands can load their definition at once. They keep it until they have
/// a database slot, also if the cache has no room for it.
const LOADING: usize = 4;

/// How many `Cancel`s can run and wait, besides the other commands.
const MAX_CANCELS: usize = 100;

/// How often the log repeats a problem of the same instance or definition.
const LOG_AGAIN: Duration = Duration::from_secs(60 * 60);

/// The limits of a node for its commands.
#[derive(Debug, Clone)]
pub struct CommandOptions {
    /// Commands that use the database at once. By default 60 % of the connections,
    /// so 12 of 20: the others are left for reads and for fetching external tasks. If
    /// there are enough, two of those are only for [`Commands::cancel`].
    pub database_slots: Option<u32>,
    /// Commands that run or wait; 1,000 by default. One more is
    /// [`CommandError::Busy`] at once. The caller limits the size of the variables.
    pub max_commands: usize,
    /// The most memory that loading one instance may need, in bytes; 64 MiB by
    /// default. A command that would leave more fails. That is about ten times the
    /// size of the variables if they are plain text, so about 6 MiB of them by
    /// default. [`CommandLimits::max_instance_variables`] applies, too. An instance
    /// that was stored with a larger limit goes on as long as it needs at most twice
    /// this one and does not grow. Writing may need half as much again.
    ///
    /// All commands together have two and a half times this for loading and writing,
    /// so 160 MiB by default. Those that need more than a quarter of that share three
    /// quarters, and those that need at most 256 KiB never wait and are not counted.
    ///
    /// While it computes, a command can use more, up to about
    /// [`CommandLimits::max_written`] in each computing slot.
    pub memory: usize,
    /// How long a command waits for everything together before it is
    /// [`CommandError::Busy`]; 10 s by default. The lease of jobs
    /// ([`JobOptions::lease`](super::JobOptions::lease)) has to be longer.
    pub max_wait: Duration,
    /// How long the database may take for each statement that stores a command, and
    /// again to commit it; 40 s by default. There is one statement, one more if the command
    /// has warnings, and one for an idempotency key. Afterwards the connection is closed. The time
    /// limit of the server for a statement is shorter, so this is for a server that
    /// does not answer.
    pub max_store: Duration,
    /// The most rows with which a search for the receiver of a message begins; 10,000 by
    /// default (ADR-0078). It fails only if its name, its business key and every variable
    /// that it could begin with has more.
    pub max_message_candidates: u32,
    /// The limits of the core.
    pub limits: CommandLimits,
}

impl Default for CommandOptions {
    fn default() -> Self {
        Self {
            database_slots: None,
            max_commands: 1_000,
            memory: 64 * 1024 * 1024,
            max_wait: Duration::from_secs(10),
            max_store: Duration::from_secs(40),
            max_message_candidates: 10_000,
            limits: CommandLimits::default(),
        }
    }
}

impl CommandOptions {
    /// The database slots for so many connections.
    fn slots(&self, connections: u32) -> Result<u32, CommandOptionsError> {
        let default = u32::try_from(u64::from(connections) * 3 / 5).unwrap_or(connections);
        match self.database_slots.unwrap_or(default.max(1)) {
            0 => Err(CommandOptionsError::NoSlots),
            slots if slots > connections => Err(CommandOptionsError::Slots { slots, connections }),
            slots => Ok(slots),
        }
    }

    /// The connections that commands leave to all others.
    pub(crate) fn connections_left(&self, connections: u32) -> Result<u32, CommandOptionsError> {
        Ok(connections - self.slots(connections)?)
    }
}

/// Settings that do not fit together.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CommandOptionsError {
    #[error(
        "{slots} database slots need at least as many connections, but there are {connections}"
    )]
    Slots { slots: u32, connections: u32 },
    #[error("{jobs} jobs at once need at least as many database slots, but there are {slots}")]
    Jobs { jobs: u32, slots: u32 },
    #[error("commands need at least one database slot")]
    NoSlots,
    #[error("commands need at least {least} bytes of memory for variables")]
    Memory { least: usize },
    /// Otherwise a node could lose jobs that it still waits for.
    #[error("the lease of jobs must be longer than {least:?} and at most {most:?} long")]
    Lease { least: Duration, most: Duration },
}

/// What a command has left behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Completed {
    pub instance: Uuid,
    /// Whether the instance has ended. Only its history is left then.
    pub ended: bool,
    /// Whether it runs but can never go on (ADR-0057).
    pub stuck: bool,
}

/// Why a command failed. Except for `UnknownResult` and `Lost`, nothing was
/// changed. The messages have no values of variables.
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum CommandError {
    /// It never existed, or has ended.
    #[error("there is no running process instance {0}")]
    NoSuchInstance(Uuid),
    /// It never existed, or somebody has completed it, or its instance has ended.
    #[error("there is no task {0}")]
    NoSuchTask(Uuid),
    /// The external task waits, but this worker does not hold its lock: it never had
    /// it, somebody has unlocked the task, or another worker has fetched it since.
    #[error("the task {0} is not locked by this worker")]
    NotLocked(Uuid),
    /// What was found for a message does not wait any more, or does not fit any more. The
    /// search has to begin again.
    #[error("the receiver {0} of the message has changed")]
    ReceiverChanged(Uuid),
    /// Somebody has done the job, or its instance has ended.
    #[error("there is no job {0}")]
    NoSuchJob(Uuid),
    /// This node had the job for too long, so another one can have it.
    #[error("the lease of the job {0} is lost")]
    LeaseLost(Uuid),
    /// Waiting took too long: for the instance, a slot, room or a connection.
    /// Trying again later can help.
    #[error("the engine or the process instance is busy")]
    Busy,
    /// Loading the process instance alone has taken most of the time that a command has.
    /// So waiting for others was not the reason. If its variables are not large either,
    /// it was the database.
    #[error("loading the process instance has taken too long")]
    SlowInstance { is_large: bool },
    #[error("this node is shutting down")]
    ShuttingDown,
    #[error("the definition cannot be used: {0}")]
    Definition(#[from] LoadError),
    /// The model or its data does not allow the command.
    #[error(transparent)]
    Execution(Box<ExecutionError>),
    /// This node cannot evaluate an expression, but another one can
    /// (ADR-0063). The model is not wrong.
    #[error("this node cannot run the process: {0}")]
    NotCompiled(Box<ExecutionError>),
    /// See [`CommandOptions::memory`].
    #[error("loading or writing the process instance would need more than {max} bytes of memory")]
    TooLarge { max: usize },
    /// It was stored by a node with more memory. Another node may still be able to
    /// continue it, and every node can cancel it.
    #[error("the process instance needs more than the {max} bytes of memory that this node allows")]
    TooLargeForNode { max: usize },
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    /// Another request with the same idempotency key was faster, so its answer is stored.
    #[error("the idempotency key was used by another request")]
    KeyUsed,
    /// The database did not answer in time. Nothing was stored.
    #[error("the database did not store the command in time")]
    Timeout,
    /// The connection was lost during the commit, so the command may be stored.
    #[error("it is not known whether the command was stored")]
    UnknownResult,
    /// The job of a timer that starts processes does not say when it fires next.
    #[error("the schedule of the job {0} is damaged")]
    Schedule(Uuid),
    /// A mistake in Agata. Nothing was stored, except if it was in the last step.
    #[error("the command has ended without a result")]
    Lost,
}

/// Only the message, as for [`StoreError`].
impl fmt::Debug for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CommandError({self})")
    }
}

impl From<sqlx::Error> for CommandError {
    fn from(error: sqlx::Error) -> Self {
        Self::Runtime(error.into())
    }
}

impl From<ExecutionError> for CommandError {
    fn from(error: ExecutionError) -> Self {
        let not_compiled = matches!(
            &error.cause,
            Cause::Condition {
                error: ExprError::NotCompiled,
                ..
            } | Cause::Field {
                error: ExprError::NotCompiled,
                ..
            } | Cause::Mapping {
                error: MappingError::Expression(ExprError::NotCompiled),
                ..
            }
        );
        if not_compiled {
            Self::NotCompiled(Box::new(error))
        } else {
            Self::Execution(Box::new(error))
        }
    }
}

impl From<NotKept> for CommandError {
    fn from(error: NotKept) -> Self {
        match error {
            NotKept::Used => Self::KeyUsed,
            NotKept::NoAnswer => Self::Lost,
            NotKept::Busy => Self::Busy,
            NotKept::Db(error) => error.into(),
        }
    }
}

impl CommandError {
    /// The error of the database, if there is one.
    pub(super) fn database(&self) -> Option<&sqlx::Error> {
        match self {
            Self::Runtime(
                RuntimeError::Db(error)
                | RuntimeError::Store(StoreError::Db(error) | StoreError::Begin(error)),
            ) => Some(error),
            _ => None,
        }
    }

    /// The connection was already lost when it was taken from the pool.
    fn is_begin(&self) -> bool {
        matches!(
            self,
            Self::Runtime(RuntimeError::Store(StoreError::Begin(_)))
        )
    }

    /// A serialization error or a deadlock. The server has rolled back.
    fn is_repeatable(&self) -> bool {
        self.database().is_some_and(is_repeatable)
    }
}

fn is_repeatable(error: &sqlx::Error) -> bool {
    matches!(sqlstate(error).as_deref(), Some("40001" | "40P01"))
}

/// How often a command has run again.
#[derive(Clone, Copy, Default)]
struct Repeats {
    failed: u32,
    lost: u32,
}

impl Repeats {
    /// Whether the command can run again after this error, because it surely
    /// changed nothing. Every one of the `connections` can have been lost.
    fn again(&mut self, error: &CommandError, connections: u32) -> bool {
        let (count, most) = if error.is_begin() {
            (&mut self.lost, connections)
        } else if error.is_repeatable() {
            (&mut self.failed, REPEATS)
        } else {
            return false;
        };
        *count += 1;
        *count <= most
    }
}

/// How long all commands together have waited for slots; only for measuring.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Waited {
    pub database_slots: Duration,
    pub computing_slots: Duration,
}

/// Runs commands of this node. Cheap to clone; all clones share the limits.
#[derive(Clone)]
pub struct Commands {
    node: Arc<Node>,
    guard: Option<Guard>,
    record: Option<Arc<Record<Completed>>>,
}

struct Node {
    pool: Pool,
    definitions: Definitions,
    clock: Arc<dyn Clock>,
    options: CommandOptions,
    /// Of commands that use the database.
    places: Arc<Semaphore>,
    all_places: u32,
    /// Those that are only for a `Cancel`.
    cancel_places: Arc<Semaphore>,
    all_cancel_places: u32,
    /// Of commands that run or wait, and of `Cancel`s.
    commands: Semaphore,
    cancels: Semaphore,
    /// Of commands that load their definition.
    definition_places: Arc<Semaphore>,
    /// The same for a `Cancel`.
    cancel_definition_place: Arc<Semaphore>,
    turns: Arc<Turns>,
    /// Who waits for external tasks.
    wakes: Wakes,
    computing: ComputingSlots,
    /// How many of the computing slots jobs can have at once.
    computing_jobs: Arc<Semaphore>,
    /// For loading and writing.
    memory: Budget,
    closing: watch::Sender<bool>,
    logged: Logged<Problem>,
    /// Nanoseconds, for [`Waited`].
    waited: [AtomicU64; 2],
}

/// What the log names once.
#[derive(PartialEq, Eq, Hash)]
enum Problem {
    /// Of one instance, task or definition.
    Of(Uuid, Discriminant<CommandError>),
    /// Of the database, with its SQLSTATE. It is the same for many instances.
    Database(Discriminant<CommandError>, Option<String>),
    Commit(Option<String>),
    /// A `Cancel` has none for this instance.
    NoDefinition(Uuid),
}

enum Work {
    Start {
        definition: Uuid,
        start: Start,
        /// The job of the timer that starts it.
        job: Option<StartJob>,
    },
    ExternalTask {
        id: Uuid,
        /// Who has to hold its lock.
        worker: String,
        variables: BTreeMap<String, Variable>,
        local_variables: BTreeMap<String, Variable>,
    },
    UserTask {
        id: Uuid,
        variables: BTreeMap<String, Variable>,
    },
    /// A message for whoever waits with this ID.
    Message {
        id: Uuid,
        message: Arc<Message>,
    },
    Cancel(Uuid),
    Job {
        id: Uuid,
        /// Otherwise it goes on behind an async boundary.
        is_timer: bool,
        /// Of the lease that this node has.
        token: String,
    },
}

/// A job that starts an instance, and the lease that this node has on it.
#[derive(Clone)]
pub(crate) struct StartJob {
    pub id: Uuid,
    pub token: String,
}

/// A command with what its caller wants to keep as long as anything uses it.
struct Guarded {
    work: Work,
    /// Stored with what the command changes.
    record: Option<Arc<Record<Completed>>>,
    _guard: Option<Guard>,
}

impl Deref for Guarded {
    type Target = Work;

    fn deref(&self) -> &Work {
        &self.work
    }
}

impl Work {
    /// `None` for a start.
    fn target(&self) -> Option<Target> {
        match self {
            Self::Start { .. } => None,
            Self::ExternalTask { id, .. } => Some(Target::ExternalTask(*id)),
            Self::UserTask { id, .. } => Some(Target::UserTask(*id)),
            Self::Message { id, .. } => Some(Target::Subscription(*id)),
            Self::Cancel(id) => Some(Target::Instance(*id)),
            Self::Job { id, .. } => Some(Target::Job(*id)),
        }
    }

    /// Of the task, job or instance, or of the definition of a start.
    fn id(&self) -> Uuid {
        match self {
            Self::ExternalTask { id, .. }
            | Self::UserTask { id, .. }
            | Self::Message { id, .. }
            | Self::Cancel(id)
            | Self::Job { id, .. }
            | Self::Start { definition: id, .. } => *id,
        }
    }

    /// The least memory that writing will need, as far as the caller decides it.
    fn least_memory(&self) -> usize {
        match self {
            Self::Start { start, .. } => memory_for(&start.variables),
            // The local ones are never written, but take as much memory while it computes.
            Self::ExternalTask {
                variables,
                local_variables,
                ..
            } => memory_for(variables).saturating_add(memory_for(local_variables)),
            Self::UserTask { variables, .. } => memory_for(variables),
            // The check whether it still fits copies those of the correlation.
            Self::Message { message, .. } => [
                &message.variables,
                &message.local_variables,
                &message.correlation_variables,
                &message.local_correlation_variables,
            ]
            .into_iter()
            .fold(0, |sum, variables| {
                sum.saturating_add(memory_for(variables))
            }),
            Self::Cancel(_) | Self::Job { .. } => 0,
        }
    }

    fn is_job(&self) -> bool {
        matches!(self, Self::Job { .. } | Self::Start { job: Some(_), .. })
    }

    fn is_cancel(&self) -> bool {
        matches!(self, Self::Cancel(_))
    }

    fn not_found(&self) -> CommandError {
        match self {
            Self::ExternalTask { id, .. } | Self::UserTask { id, .. } => {
                CommandError::NoSuchTask(*id)
            }
            Self::Message { id, .. } => CommandError::ReceiverChanged(*id),
            Self::Cancel(id) => CommandError::NoSuchInstance(*id),
            Self::Job { id, .. } => CommandError::NoSuchJob(*id),
            Self::Start { definition, .. } => LoadError::NotFound(*definition).into(),
        }
    }

    /// Large values are shared and not copied, but many small ones take a while.
    /// `due` is what [`prepare`](Commands::prepare) has found in the row of a job.
    fn command(&self, due: Option<DueCycle>) -> Command {
        match self {
            Self::Start { start, .. } => Command::Start(start.clone()),
            Self::ExternalTask {
                id,
                variables,
                local_variables,
                ..
            } => Command::CompleteExternalTask {
                element_instance: *id,
                variables: variables.clone(),
                local_variables: local_variables.clone(),
            },
            Self::UserTask { id, variables } => Command::CompleteUserTask {
                element_instance: *id,
                variables: variables.clone(),
            },
            Self::Message { id, message } => Command::ReceiveMessage {
                element_instance: *id,
                variables: message.variables.clone(),
                local_variables: message.local_variables.clone(),
            },
            Self::Cancel(_) => Command::Cancel,
            // A job has the ID of what waits for it.
            Self::Job { id, is_timer, .. } => {
                let element_instance = *id;
                if *is_timer {
                    Command::FireTimer {
                        element_instance,
                        due,
                    }
                } else {
                    Command::ContinueAsync { element_instance }
                }
            }
        }
    }
}

/// A definition that an earlier attempt has asked for.
struct Known {
    id: Uuid,
    /// `None` if it cannot be loaded, which only a `Cancel` can do without.
    definition: Option<Arc<Definition>>,
    /// Given back as soon as a database slot limits how many are in use.
    place: Option<OwnedSemaphorePermit>,
}

/// Which definition the next attempt gets.
#[derive(Clone, Copy)]
enum Needs {
    /// The one in the cache, if it is there.
    Cached,
    Definition(Uuid),
    /// It does without this one.
    Without(Uuid),
}

/// How an attempt has ended without a failure.
enum Step {
    Done(Completed),
    /// It needs this definition, which was not in the cache.
    Definition(Uuid),
    /// Another transaction has locked this instance, or others have waited longer
    /// for it.
    Locked(Uuid),
    /// It needs this much memory, and there was no room.
    NoRoom(usize),
}

/// What an attempt holds until it ends.
struct Held {
    _place: OwnedSemaphorePermit,
    /// Free again as soon as the core has run and there is room for the result. A
    /// `Cancel` has none.
    slot: Option<Slot>,
    room: Room,
    /// When it has begun to load the instance, and whether that is a large one.
    loads: Option<(Instant, bool)>,
}

/// A computing slot, and for a job also one of those that jobs can have.
struct Slot {
    _slot: OwnedSemaphorePermit,
    _of_jobs: Option<OwnedSemaphorePermit>,
}

/// What a command has created that somebody waits for.
#[derive(Default)]
struct Created {
    /// The topics of external tasks, each one once.
    topics: HashSet<String>,
    /// How long after the command the first new job is due.
    jobs: Option<Duration>,
}

/// What the core works on.
enum Loaded {
    /// With the cycle of the job that is due, if it has one.
    Go(InstanceState, Option<DueCycle>),
    Cancel(ToCancel),
}

/// An attempt that has locked and loaded its instance.
struct Ready {
    instance: LockedInstance,
    /// `None` only for a `Cancel`.
    work: Option<(Arc<Definition>, Loaded)>,
}

impl Commands {
    /// `definitions` and `computing` are shared with the rest of the node.
    ///
    /// # Errors
    ///
    /// If the options do not fit together or to the connections of the pool.
    pub fn new(
        pool: Pool,
        definitions: Definitions,
        clock: Arc<dyn Clock>,
        computing: ComputingSlots,
        options: CommandOptions,
    ) -> Result<Self, CommandOptionsError> {
        let left = options.connections_left(pool.options().get_max_connections())?;
        Self::with_places(
            pool,
            definitions,
            clock,
            computing,
            options,
            &Places::new(left),
        )
    }

    /// As [`new`](Self::new), with places that the rest of the node uses, too.
    pub(crate) fn with_places(
        pool: Pool,
        definitions: Definitions,
        clock: Arc<dyn Clock>,
        computing: ComputingSlots,
        options: CommandOptions,
        places: &Places,
    ) -> Result<Self, CommandOptionsError> {
        let connections = pool.options().get_max_connections();
        let slots = options.slots(connections)?;
        if options.memory < SMALL {
            return Err(CommandOptionsError::Memory { least: SMALL });
        }
        let node = Arc::new(Node {
            pool,
            definitions,
            clock,
            places: Arc::new(Semaphore::new(slots as usize)),
            all_places: slots,
            cancel_places: places.cancels.clone(),
            all_cancel_places: places.all_cancels,
            commands: Semaphore::new(options.max_commands.clamp(1, Semaphore::MAX_PERMITS)),
            cancels: Semaphore::new(MAX_CANCELS),
            definition_places: Arc::new(Semaphore::new(LOADING)),
            cancel_definition_place: Arc::new(Semaphore::new(1)),
            turns: Arc::default(),
            wakes: Wakes::new(),
            computing_jobs: Arc::new(Semaphore::new(computing.count().saturating_sub(1).max(1))),
            computing,
            memory: Budget::new(options.memory.saturating_add(most_to_write(options.memory))),
            closing: watch::Sender::new(false),
            logged: Logged::again_after(LOG_AGAIN),
            waited: Default::default(),
            options,
        });
        Ok(Self {
            node,
            guard: None,
            record: None,
        })
    }

    /// The same commands. Those that are run through the result keep `guard` until
    /// nothing uses their variables any more, also if their caller has given up.
    #[must_use]
    pub fn with_guard(&self, guard: Guard) -> Self {
        Self {
            guard: Some(guard),
            ..self.clone()
        }
    }

    /// The same commands. One that is run through the result stores this with its
    /// changes, or is [`CommandError::KeyUsed`]. It is only for one command, and not for
    /// a `Cancel`.
    #[must_use]
    pub(crate) fn with_record(self, record: Option<Record<Completed>>) -> Self {
        Self {
            record: record.map(Arc::new),
            ..self
        }
    }

    async fn run(&self, work: Work) -> Result<Completed, CommandError> {
        self.run_until(work, Instant::now() + self.max_wait()).await
    }

    async fn run_until(&self, work: Work, deadline: Instant) -> Result<Completed, CommandError> {
        let guarded = Guarded {
            work,
            record: self.record.clone(),
            _guard: self.guard.clone(),
        };
        self.node.clone().run(Arc::new(guarded), deadline).await
    }

    /// Starts an instance of a definition, with an ID that nobody can choose.
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn start(&self, definition: Uuid, start: Start) -> Result<Completed, CommandError> {
        let job = None;
        self.run(Work::Start {
            definition,
            start,
            job,
        })
        .await
    }

    /// Starts the instance of a job, if this node has the lease on it and there is no later
    /// version of the process. The job is deleted in the same transaction. If there is a
    /// later version, only the job ends, with [`CommandError::NoSuchJob`].
    pub(crate) async fn start_by_timer(
        &self,
        definition: Uuid,
        job: StartJob,
    ) -> Result<Completed, CommandError> {
        self.run(Work::Start {
            definition,
            start: Start::default(),
            job: Some(job),
        })
        .await
    }

    /// Completes an external task that `worker` has locked. A lock that has expired is
    /// enough as long as no other worker has fetched the task (ADR-0067). Conditions
    /// and outputs of the task also see the `local_variables`, and then they are gone.
    ///
    /// # Errors
    ///
    /// A [`CommandError`], such as [`CommandError::NotLocked`].
    pub async fn complete_external_task(
        &self,
        task: Uuid,
        worker: String,
        variables: BTreeMap<String, Variable>,
        local_variables: BTreeMap<String, Variable>,
    ) -> Result<Completed, CommandError> {
        let work = Work::ExternalTask {
            id: task,
            worker,
            variables,
            local_variables,
        };
        self.run(work).await
    }

    /// Completes a user task.
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn complete_user_task(
        &self,
        task: Uuid,
        variables: BTreeMap<String, Variable>,
    ) -> Result<Completed, CommandError> {
        let work = Work::UserTask {
            id: task,
            variables,
        };
        self.run(work).await
    }

    /// Gives a message to the receiver that a search has found, if it still waits and fits.
    /// The search and all attempts share one `deadline`.
    pub(crate) async fn receive(
        &self,
        receiver: Uuid,
        message: Arc<Message>,
        deadline: Instant,
    ) -> Result<Completed, CommandError> {
        let id = receiver;
        self.run_until(Work::Message { id, message }, deadline)
            .await
    }

    /// See [`CommandOptions::max_message_candidates`].
    pub(crate) fn max_message_candidates(&self) -> u32 {
        self.node.options.max_message_candidates
    }

    /// Ends an instance at once. This needs no room for variables, and works with
    /// every damaged instance, also if its definition cannot be loaded. Only one of a
    /// later version is left to the nodes that know it (ADR-0084).
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn cancel(&self, instance: Uuid) -> Result<Completed, CommandError> {
        self.run(Work::Cancel(instance)).await
    }

    /// Goes on behind a timer or an async boundary, if this node has the lease `token` on
    /// its job. The job is deleted in the same transaction.
    pub(crate) async fn run_job(
        &self,
        id: Uuid,
        is_timer: bool,
        token: String,
    ) -> Result<Completed, CommandError> {
        let work = Work::Job {
            id,
            is_timer,
            token,
        };
        self.run(work).await
    }

    /// Refuses new commands and stops those that wait.
    pub(crate) fn close(&self) {
        self.node.closing.send_replace(true);
        self.node.wakes.close();
    }

    /// Ends as soon as the node shuts down.
    pub(crate) async fn closed(&self) {
        // Nobody drops the sender while this has the node.
        let _ = self
            .node
            .closing
            .subscribe()
            .wait_for(|closing| *closing)
            .await;
    }

    /// See [`CommandOptions::max_wait`].
    pub(crate) fn max_wait(&self) -> Duration {
        self.node.options.max_wait
    }

    pub(crate) fn is_closed(&self) -> bool {
        *self.node.closing.borrow()
    }

    pub(crate) fn pool(&self) -> &Pool {
        &self.node.pool
    }

    /// One of the connections for commands, for as long as the place is kept.
    pub(crate) async fn place(&self) -> Option<OwnedSemaphorePermit> {
        self.node.places.clone().acquire_owned().await.ok()
    }

    /// How many commands use the database at once.
    pub(crate) fn database_slots(&self) -> u32 {
        self.node.all_places
    }

    /// Stops commands that wait, and waits for those that run. Later ones are
    /// [`CommandError::ShuttingDown`].
    pub async fn shutdown(&self) {
        self.close();
        // Whoever waits for a place gives up now, so this gets all of them as soon
        // as the running commands have ended.
        let all = self.node.places.acquire_many(self.node.all_places).await;
        let cancels = &self.node.cancel_places;
        let cancels = cancels.acquire_many(self.node.all_cancel_places).await;
        drop((all, cancels));
    }

    /// Who waits for the external tasks that commands create.
    pub(crate) fn wakes(&self) -> &Wakes {
        &self.node.wakes
    }

    #[doc(hidden)]
    pub fn waited(&self) -> Waited {
        let [database, computing] = &self.node.waited;
        let time = |waited: &AtomicU64| Duration::from_nanos(waited.load(Ordering::Relaxed));
        Waited {
            database_slots: time(database),
            computing_slots: time(computing),
        }
    }
}

/// An instance is large if loading it takes this part of the memory for one, or more.
const LARGE: usize = 4;

/// The most memory for writing one instance. Writing variables can take almost one
/// and a half times what loading them takes.
fn most_to_write(memory: usize) -> usize {
    memory.saturating_add(memory / 2)
}

impl Node {
    async fn run(
        self: Arc<Self>,
        work: Arc<Guarded>,
        deadline: Instant,
    ) -> Result<Completed, CommandError> {
        let _command = self.enter(&work)?;
        let mut turn: Option<Turn> = None;
        let mut needs = Needs::Cached;
        match &work.work {
            Work::Cancel(instance) => turn = Some(self.join(*instance, true)?),
            Work::Start { definition, .. } if self.definitions.cached(*definition).is_none() => {
                needs = Needs::Definition(*definition);
            }
            _ => {}
        }
        let mut memory = work.least_memory();
        let mut repeats = Repeats::default();
        let mut pauses = 0;
        loop {
            if let Some(turn) = &mut turn {
                self.wait(deadline, turn.wait()).await?;
            }
            let room = self.room(memory, &work, deadline).await?;
            let mut known = match needs {
                Needs::Cached => None,
                Needs::Definition(id) => Some(self.definition(id, &work, deadline).await?),
                Needs::Without(id) => Some(Known {
                    id,
                    definition: None,
                    place: None,
                }),
            };
            let (place, slot) = self.slots(&work, deadline).await?;
            if deadline - Instant::now() < self.least_time() {
                return Err(CommandError::Busy);
            }
            if let Some(known) = &mut known {
                known.place = None;
                if known.definition.is_none() {
                    needs = Needs::Without(known.id);
                }
            }
            let held = Held {
                _place: place,
                slot,
                room,
                loads: None,
            };
            let attempt = self.clone().logged_attempt(
                work.clone(),
                known,
                turn.is_some(),
                held,
                deadline,
                repeats,
            );
            let step = tokio::spawn(attempt).await.unwrap_or_else(|_| {
                self.log(&CommandError::Lost, &work);
                Err(CommandError::Lost)
            });
            // The attempt has given back everything, so only the turn is held here.
            match step {
                Ok(Step::Done(completed)) => return Ok(completed),
                Ok(Step::Definition(id)) => needs = Needs::Definition(id),
                Ok(Step::NoRoom(bytes)) => memory = bytes,
                Ok(Step::Locked(instance)) => {
                    let has_turn = turn.is_some();
                    tracing::debug!(target = ?work.target(), turn = has_turn, "the process instance is locked");
                    if has_turn && work.is_job() {
                        // Another node has the instance, or a `Cancel`.
                        return Err(CommandError::Busy);
                    }
                    if has_turn {
                        self.pause(&mut pauses, deadline).await?;
                    } else {
                        turn = Some(self.join(instance, false)?);
                    }
                }
                Err(error) if repeats.again(&error, self.connections()) => {
                    if !error.is_begin() {
                        self.pause(&mut pauses, deadline).await?;
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn join(&self, instance: Uuid, is_cancel: bool) -> Result<Turn, CommandError> {
        let turn = self.turns.join(instance, is_cancel);
        turn.ok_or(CommandError::Busy)
    }

    /// Room for `bytes`, for which only those wait that hold no slot.
    async fn room(
        &self,
        bytes: usize,
        work: &Work,
        deadline: Instant,
    ) -> Result<Room, CommandError> {
        let mut room = Room::default();
        if !self.memory.try_grow(&mut room, bytes) {
            tracing::debug!(target = ?work.target(), bytes, "no room for the variables");
            room = self.wait(deadline, self.memory.wait(bytes)).await?;
        }
        Ok(room)
    }

    /// An attempt with less time would only be work for nothing.
    fn least_time(&self) -> Duration {
        self.options.max_wait.min(Duration::from_secs(10)) / 10
    }

    fn connections(&self) -> u32 {
        self.pool.options().get_max_connections()
    }

    /// Counts a command until the result is dropped. Jobs do not count: the node limits
    /// them itself, and many requests must not stop them.
    fn enter(&self, work: &Work) -> Result<Option<SemaphorePermit<'_>>, CommandError> {
        if *self.closing.borrow() {
            return Err(CommandError::ShuttingDown);
        }
        let commands = match work {
            _ if work.is_job() => return Ok(None),
            Work::Cancel(_) => &self.cancels,
            _ => &self.commands,
        };
        let place = commands.try_acquire().map_err(|_| CommandError::Busy)?;
        Ok(Some(place))
    }

    /// Waits until the deadline or until the node shuts down.
    async fn wait<T>(
        &self,
        deadline: Instant,
        future: impl Future<Output = T>,
    ) -> Result<T, CommandError> {
        let mut closing = self.closing.subscribe();
        tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => Err(CommandError::ShuttingDown),
            result = timeout_at(deadline, future) => result.map_err(|_| CommandError::Busy),
        }
    }

    /// A database slot, and a computing slot unless it is for a `Cancel`.
    async fn slots(
        &self,
        work: &Work,
        deadline: Instant,
    ) -> Result<(OwnedSemaphorePermit, Option<Slot>), CommandError> {
        let count = |waited: &AtomicU64, since: Instant| {
            let time = u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX);
            waited.fetch_add(time, Ordering::Relaxed);
        };
        let [database, computing] = &self.waited;
        self.wait(deadline, async {
            let begin = Instant::now();
            if work.is_cancel() {
                let place = self.cancel_places.clone().acquire_owned().await;
                return Some((place.ok()?, None));
            }
            let of_jobs = if work.is_job() {
                Some(self.computing_jobs.clone().acquire_owned().await.ok()?)
            } else {
                None
            };
            let place = self.places.clone().acquire_owned().await.ok()?;
            count(database, begin);
            let begin = Instant::now();
            let slot = Slot {
                _slot: self.computing.acquire().await?,
                _of_jobs: of_jobs,
            };
            count(computing, begin);
            Some((place, Some(slot)))
        })
        .await?
        .ok_or(CommandError::Lost)
    }

    async fn pause(&self, pauses: &mut u32, deadline: Instant) -> Result<(), CommandError> {
        let (least, most) = PAUSE;
        let longest = (least * 2_u32.saturating_pow(*pauses + 1)).min(most);
        *pauses = pauses.saturating_add(1).min(10);
        let pause = random_between(least, longest);
        self.wait(deadline, tokio::time::sleep(pause)).await
    }

    /// Loads a definition, and keeps it until it is used. A `Cancel` does without one
    /// that cannot be used.
    async fn definition(
        &self,
        id: Uuid,
        work: &Work,
        deadline: Instant,
    ) -> Result<Known, CommandError> {
        let loaded = self.wait(deadline, async {
            if work.is_cancel() {
                let place = self.cancel_definition_place.clone().acquire_owned().await;
                // It loads with the connection of a `Cancel`.
                let _connection = self.cancel_places.acquire().await;
                (place.ok(), self.definitions.get_to_cancel(id).await)
            } else {
                let place = self.definition_places.clone().acquire_owned().await;
                (place.ok(), self.definitions.get(id).await)
            }
        });
        let (place, loaded) = loaded.await?;
        let definition = match loaded {
            Ok(definition) => Some(definition),
            Err(LoadError::Busy) => return Err(CommandError::Busy),
            Err(error) if work.is_cancel() && is_unusable(&error) => {
                if self.logged.is_new(Problem::NoDefinition(work.id())) {
                    tracing::warn!(target = ?work.target(), %error, "canceling a process instance without its definition");
                }
                None
            }
            Err(error) => return Err(error.into()),
        };
        Ok(Known {
            id,
            definition,
            place,
        })
    }

    /// An attempt that also logs its error, because its caller may be gone. An error
    /// after which it runs again is none.
    async fn logged_attempt(
        self: Arc<Self>,
        work: Arc<Guarded>,
        known: Option<Known>,
        has_turn: bool,
        held: Held,
        deadline: Instant,
        mut repeats: Repeats,
    ) -> Result<Step, CommandError> {
        let result = self.attempt(&work, known, has_turn, held, deadline).await;
        if let Err(error) = &result
            && !repeats.again(error, self.connections())
        {
            self.log(error, &work);
        }
        result
    }

    /// One try with everything that it needs. It gives back everything, however it
    /// ends.
    async fn attempt(
        &self,
        work: &Arc<Guarded>,
        known: Option<Known>,
        has_turn: bool,
        mut held: Held,
        deadline: Instant,
    ) -> Result<Step, CommandError> {
        let Some(target) = work.target() else {
            return self.start_now(work, known, &mut held).await;
        };
        let mut connection = match timeout_at(deadline, self.pool.acquire()).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(CommandError::Busy),
            Ok(connection) => connection?,
        };
        let (reusable, result) = self
            .attempt_on(
                &mut connection,
                (work, target),
                known,
                has_turn,
                &mut held,
                deadline,
            )
            .await;
        if !reusable {
            // Closing it frees the lock.
            drop(connection.detach());
        }
        result
    }

    /// Also says whether the state of the connection is known.
    async fn attempt_on(
        &self,
        connection: &mut PgConnection,
        (work, target): (&Arc<Guarded>, Target),
        known: Option<Known>,
        has_turn: bool,
        held: &mut Held,
        deadline: Instant,
    ) -> (bool, Result<Step, CommandError>) {
        let prepared = async {
            let mut transaction = begin(connection).await.map_err(RuntimeError::from)?;
            let prepared = self.prepare(&mut transaction, (work, target), known, has_turn, held);
            match prepared.await {
                Ok(Ok(ready)) => Ok(Ok((transaction, ready))),
                Ok(Err(step)) => {
                    transaction.rollback().await?;
                    Ok(Err(step))
                }
                Err(error) => {
                    // Frees the lock now, and not when the connection is used
                    // again.
                    let _ = transaction.rollback().await;
                    Err(error)
                }
            }
        };
        let (mut transaction, ready) = match timeout_at(deadline, prepared).await {
            Ok(Ok(Ok(prepared))) => prepared,
            Ok(Ok(Err(step))) => return (true, Ok(step)),
            Ok(Err(error)) => return (!error.is_begin(), Err(error)),
            Err(_) => {
                let error = match held.loads {
                    Some((since, is_large)) if since.elapsed() >= self.options.max_wait / 2 => {
                        CommandError::SlowInstance { is_large }
                    }
                    _ => CommandError::Busy,
                };
                return (false, Err(error));
            }
        };
        // From here on, nothing stops it but a failure.
        let changed = self.change(&mut transaction, work, ready, held).await;
        let limit = self.options.max_store;
        match changed {
            Ok(Ok((completed, created))) => {
                let (reusable, result) = self.commit(transaction).await;
                self.announce(&result, &created);
                (reusable, result.map(|()| Step::Done(completed)))
            }
            Ok(Err(bytes)) => match timeout(limit, transaction.rollback()).await {
                Ok(rolled_back) => {
                    let step = rolled_back.map(|()| Step::NoRoom(bytes));
                    (true, step.map_err(CommandError::from))
                }
                Err(_) => (false, Err(CommandError::Timeout)),
            },
            Err(CommandError::Timeout) => (false, Err(CommandError::Timeout)),
            Err(error) => {
                let rolled_back = timeout(limit, transaction.rollback()).await;
                (rolled_back.is_ok(), Err(error))
            }
        }
    }

    /// Locks and loads the instance, or says why this has to wait.
    async fn prepare(
        &self,
        transaction: &mut PgTransaction<'_>,
        (work, target): (&Work, Target),
        known: Option<Known>,
        has_turn: bool,
        held: &mut Held,
    ) -> Result<Result<Ready, Step>, CommandError> {
        if !has_turn && self.turns.is_anybody_waiting() {
            // Locking would only disturb those that wait for the same instance.
            match rows::find(transaction, target).await? {
                Some(instance) if self.turns.goes_after_others(instance, false) => {
                    return Ok(Err(Step::Locked(instance)));
                }
                Some(_) => {}
                None => return Err(work.not_found()),
            }
        }
        let Some(instance) = lock_target(transaction, target).await? else {
            return match rows::find(transaction, target).await? {
                Some(instance) => Ok(Err(Step::Locked(instance))),
                None => Err(work.not_found()),
            };
        };
        if !work.is_cancel() && self.turns.goes_after_others(instance.id, has_turn) {
            return Ok(Err(Step::Locked(instance.id)));
        }
        if let Some(format) = instance.format().filter(|format| *format > STORED_FORMAT) {
            // Also for a `Cancel`: it would leave behind what it does not know (ADR-0084).
            let id = instance.definition();
            let cause = Arc::new(DecodeError::Format { format });
            return Err(LoadError::Unusable { id, cause }.into());
        }
        if let Work::ExternalTask { id, worker, .. } = work {
            match external_task::hold(transaction, *id, worker).await? {
                Some(true) => {}
                Some(false) => return Err(CommandError::NotLocked(*id)),
                // A worker is fetching it right now, which is short.
                None if rows::find(transaction, target).await?.is_some() => {
                    return Ok(Err(Step::Locked(instance.id)));
                }
                None => return Err(work.not_found()),
            }
        }
        if let Work::Message { id, message } = work
            && !messages::still_fits(transaction, &message.wanted(), *id).await?
        {
            return Err(work.not_found());
        }
        let mut due = None;
        if let Work::Job { id, token, .. } = work {
            match job_rows::hold(transaction, *id, token).await? {
                Some(job) if job.is_leased => due = job.cycle.map(due_cycle),
                Some(_) => return Err(CommandError::LeaseLost(*id)),
                // Somebody is setting its retries right now, which is short.
                None if rows::find(transaction, target).await?.is_some() => {
                    return Ok(Err(Step::Locked(instance.id)));
                }
                None => return Err(work.not_found()),
            }
        }
        let id = instance.definition();
        let definition = match known.filter(|known| known.id == id) {
            Some(known) => known.definition,
            None => match self.definitions.cached(id) {
                Some(definition) => Some(definition),
                None => return Ok(Err(Step::Definition(id))),
            },
        };
        let Some(definition) = definition else {
            let work = None;
            return Ok(Ok(Ready { instance, work }));
        };
        let loaded = if work.is_cancel() {
            Loaded::Cancel(load_to_cancel(transaction, &instance, &definition).await?)
        } else {
            let bytes = instance.loading_memory()?;
            let max = self.options.memory.saturating_mul(2);
            if bytes > max {
                return Err(CommandError::TooLargeForNode { max });
            }
            if !self.memory.try_grow(&mut held.room, bytes) {
                return Ok(Err(Step::NoRoom(bytes)));
            }
            let is_large = bytes >= self.options.memory / LARGE;
            held.loads = Some((Instant::now(), is_large));
            let state = load(transaction, &instance, &definition).await?;
            // What has received the variables is not needed any more.
            transaction.shrink_buffers();
            Loaded::Go(state, due)
        };
        let work = Some((definition, loaded));
        Ok(Ok(Ready { instance, work }))
    }

    /// Wakes who waits for the new external tasks and jobs, if they are or may be
    /// stored.
    fn announce(&self, stored: &Result<(), CommandError>, created: &Created) {
        if matches!(stored, Ok(()) | Err(CommandError::UnknownResult)) {
            self.wakes
                .created(created.topics.iter().map(String::as_str));
            if let Some(after) = created.jobs {
                self.wakes.jobs_created(after);
            }
        }
    }

    /// Runs the core and writes what it has changed. If there is no room to write, it
    /// returns how much memory the whole command needs.
    async fn change(
        &self,
        transaction: &mut PgTransaction<'_>,
        work: &Arc<Guarded>,
        ready: Ready,
        held: &mut Held,
    ) -> Result<Result<(Completed, Created), usize>, CommandError> {
        let Ready { instance, work: go } = ready;
        let Some((definition, loaded)) = go else {
            let limit = self.options.max_store;
            let end = end_without_definition(transaction, &instance, self.clock.now());
            timeout_of(limit, end).await??;
            let completed = Completed {
                instance: instance.id,
                ended: true,
                stuck: false,
            };
            return Ok(Ok((completed, Created::default())));
        };
        let before = match loaded {
            Loaded::Go(..) => instance.loading_memory()?,
            Loaded::Cancel(_) => 0,
        };
        let computed = self.compute(&definition, loaded, work, before).await;
        let (outcome, sizes) = match computed {
            Err(CommandError::Execution(error)) if is_gone(&error) => return Err(work.not_found()),
            Err(error) => {
                self.log_not_compiled(&error, instance.definition());
                return Err(error);
            }
            Ok(computed) => computed,
        };
        let memory = sizes.writing_memory().max(before);
        if !self.memory.try_grow(&mut held.room, memory) {
            return Ok(Err(memory));
        }
        held.slot = None;
        let id = instance.definition();
        self.store(transaction, id, &definition, &outcome, sizes, work)
            .await?;
        Ok(Ok((completed(&outcome), created(&outcome))))
    }

    /// An attempt to start an instance. It has no row to lock, so it takes its
    /// connection only to write.
    async fn start_now(
        &self,
        work: &Arc<Guarded>,
        known: Option<Known>,
        held: &mut Held,
    ) -> Result<Step, CommandError> {
        let id = work.id();
        let known = known.and_then(|known| known.definition);
        let Some(definition) = known.or_else(|| self.definitions.cached(id)) else {
            return Ok(Step::Definition(id));
        };
        // Also for a timer: the lists of instances are in the order of the IDs.
        let state = Loaded::Go(InstanceState::new(new_id()), None);
        let computed = self.compute(&definition, state, work, 0).await;
        let (outcome, sizes) = computed.inspect_err(|error| self.log_not_compiled(error, id))?;
        let memory = sizes.writing_memory();
        if !self.memory.try_grow(&mut held.room, memory) {
            return Ok(Step::NoRoom(memory));
        }
        held.slot = None;
        let inserted = self.insert(id, &definition, &outcome, sizes, work).await;
        self.announce(&inserted, &created(&outcome));
        inserted?;
        Ok(Step::Done(completed(&outcome)))
    }

    /// Runs the core on a thread of its own. `before` is what loading the instance has
    /// needed.
    async fn compute(
        &self,
        definition: &Arc<Definition>,
        loaded: Loaded,
        work: &Arc<Guarded>,
        before: usize,
    ) -> Result<(Outcome, Sizes), CommandError> {
        let definition = definition.clone();
        let clock = self.clock.clone();
        let limits = self.options.limits.clone();
        let max = self.options.memory;
        let work = work.clone();
        let computed = spawn_blocking(move || {
            let ctx = Ctx {
                clock: &*clock,
                new_id: &new_id,
                limits: &limits,
            };
            let mut outcome = match loaded {
                Loaded::Go(state, due) => execute(&definition, state, work.command(due), &ctx)?,
                Loaded::Cancel(instance) => instance.cancel(&definition, &ctx)?,
            };
            history::keep_stored(&mut outcome);
            let sizes = Sizes::new(definition.process(), &outcome);
            // An instance above the limit goes on as long as it does not grow.
            let most = max.max(before);
            if sizes.loading_memory() > most {
                return Err(CommandError::TooLarge { max });
            }
            if sizes.writing_memory() > most_to_write(most) {
                let max = most_to_write(max);
                return Err(CommandError::TooLarge { max });
            }
            Ok((outcome, sizes))
        });
        computed.await.unwrap_or(Err(CommandError::Lost))
    }

    /// Writes what a command has changed. Each statement has a time limit of its own.
    /// After a [`CommandError::Timeout`], the connection cannot be used any more.
    async fn store(
        &self,
        transaction: &mut PgTransaction<'_>,
        id: Uuid,
        definition: &Definition,
        outcome: &Outcome,
        sizes: Sizes,
        work: &Guarded,
    ) -> Result<(), CommandError> {
        let limit = self.options.max_store;
        let rows = store_rows(transaction, id, definition, outcome, sizes);
        timeout_of(limit, rows).await??;
        let warnings = store_warnings(transaction, definition, outcome);
        timeout_of(limit, warnings).await??;
        if let Some(record) = &work.record {
            // Nothing comes after it, see `Record::keep`.
            let completed = completed(outcome);
            timeout_of(limit, record.keep(transaction, &completed)).await??;
        }
        Ok(())
    }

    /// Stores a new instance, or only its history if it has already ended.
    async fn insert(
        &self,
        id: Uuid,
        definition: &Definition,
        outcome: &Outcome,
        sizes: Sizes,
        work: &Guarded,
    ) -> Result<(), CommandError> {
        let limit = self.options.max_store;
        let mut connection = match timeout(limit, self.pool.acquire()).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(CommandError::Busy),
            Ok(connection) => connection?,
        };
        // An error comes with whether the state of the connection is known.
        let written = async {
            let begun = timeout_of(limit, begin(&mut connection)).await;
            let begun = begun.map_err(|error| (false, error))?;
            let mut transaction = begun.map_err(|error| {
                let error = CommandError::from(RuntimeError::from(error));
                (!error.is_begin(), error)
            })?;
            let stored = async {
                if let Work::Start { job: Some(job), .. } = &work.work {
                    let turn = self.take_start(&mut transaction, job, id);
                    if !timeout_of(limit, turn).await?? {
                        return Ok(Some(CommandError::NoSuchJob(job.id)));
                    }
                }
                let stored = self.store(&mut transaction, id, definition, outcome, sizes, work);
                stored.await.map(|()| None)
            };
            match stored.await {
                Ok(instead) => Ok((transaction, instead)),
                Err(CommandError::Timeout) => Err((false, CommandError::Timeout)),
                Err(error) => {
                    let rolled_back = timeout(limit, transaction.rollback()).await;
                    Err((rolled_back.is_ok(), error))
                }
            }
        };
        let (reusable, result) = match written.await {
            Ok((transaction, instead)) => {
                let (reusable, committed) = self.commit(transaction).await;
                (reusable, committed.and(instead.map_or(Ok(()), Err)))
            }
            Err((reusable, error)) => (reusable, Err(error)),
        };
        if !reusable {
            drop(connection.detach());
        }
        result
    }

    /// Ends the job of a start in the transaction that stores its instance. Returns whether
    /// the instance may start: not after a later version was deployed.
    async fn take_start(
        &self,
        transaction: &mut PgTransaction<'_>,
        job: &StartJob,
        definition: Uuid,
    ) -> Result<bool, CommandError> {
        let turn = schedules::turn(transaction, job.id, &job.token).await?;
        let may_start = match turn {
            Turned::Now => true,
            Turned::Replaced => false,
            Turned::Lost => return Err(CommandError::LeaseLost(job.id)),
            Turned::Busy => return Err(CommandError::Busy),
        };
        schedules::end(transaction, job.id).await?;
        if may_start {
            schedules::works(transaction, definition).await?;
        }
        Ok(may_start)
    }
}

/// Spreads attempts that would otherwise come at the same time.
pub(super) fn random_between(least: Duration, most: Duration) -> Duration {
    // Its keys are random, which is good enough for this.
    let random = RandomState::new().build_hasher().finish() % 1_000;
    let part = f64::from(u32::try_from(random).unwrap_or(0)) / 1_000.0;
    least + most.saturating_sub(least).mul_f64(part)
}

async fn timeout_of<T>(
    limit: Duration,
    future: impl Future<Output = T>,
) -> Result<T, CommandError> {
    timeout(limit, future)
        .await
        .map_err(|_| CommandError::Timeout)
}

/// A retry cycle that no version wrote becomes the default one, as after a failure.
fn due_cycle(row: job_rows::DueCycle) -> DueCycle {
    DueCycle {
        repeat: Repeat {
            cycle: row.cycle,
            from: row.from,
        },
        planned_at: row.planned_at,
        retry_cycle: row
            .retry_policy
            .and_then(|text| text.parse().ok())
            .unwrap_or_default(),
        priority: row.priority,
    }
}

fn completed(outcome: &Outcome) -> Completed {
    Completed {
        instance: outcome.state.id,
        ended: !outcome.state.is_running(),
        stuck: outcome.stuck.is_some(),
    }
}

/// What a command has created for workers and for the job executor.
fn created(outcome: &Outcome) -> Created {
    let jobs = outcome.changes.jobs.values();
    let due = jobs.filter_map(|change| match change {
        RowChange::Insert(job) => Some(match &job.kind {
            JobKind::Async => Duration::ZERO,
            JobKind::Timer { at, pause, .. } => {
                let until = Duration::try_from(at.duration_since(outcome.at));
                until.unwrap_or_default().max(pause.unsigned_abs())
            }
        }),
        RowChange::Update(_) | RowChange::Delete => None,
    });
    let tasks = outcome.changes.external_tasks.values();
    let new = tasks.filter_map(|change| match change {
        RowChange::Insert(task) => Some(task.topic.clone()),
        RowChange::Update(_) | RowChange::Delete => None,
    });
    Created {
        topics: new.collect(),
        jobs: due.min(),
    }
}

/// Somebody else has completed the task before the instance was locked.
fn is_gone(error: &ExecutionError) -> bool {
    matches!(
        error.cause,
        Cause::NoSuchElementInstance(_) | Cause::NotRunning
    )
}

/// Whether trying again would not help to load the definition.
fn is_unusable(error: &LoadError) -> bool {
    match error {
        LoadError::Unusable { .. } | LoadError::Tenant(_) | LoadError::Lost => true,
        LoadError::NotFound(_) | LoadError::Busy | LoadError::Timeout | LoadError::Db(_) => false,
    }
}

impl Node {
    /// Also says whether the state of the connection is known. Only an error that the
    /// server gives for a transaction that it has rolled back is a sure one.
    async fn commit(&self, transaction: PgTransaction<'_>) -> (bool, Result<(), CommandError>) {
        match timeout(self.options.max_store, transaction.commit()).await {
            Ok(Ok(())) => (true, Ok(())),
            Ok(Err(error)) if is_repeatable(&error) => (true, Err(error.into())),
            Ok(Err(error)) => {
                let sqlstate = sqlstate(&error);
                if self.logged.is_new(Problem::Commit(sqlstate.clone())) {
                    tracing::error!(sqlstate, %error, "the result of a commit is unknown");
                }
                (false, Err(CommandError::UnknownResult))
            }
            Err(_) => (false, Err(CommandError::UnknownResult)),
        }
    }

    /// Logs what somebody has to look at: once for each instance, task or definition,
    /// or once at all if it is the database. The caller gets every error, too.
    /// Nothing here has values of rows.
    fn log(&self, error: &CommandError, work: &Work) {
        let kind = discriminant(error);
        let sqlstate = error.database().and_then(sqlstate);
        let problem = match error {
            CommandError::Timeout | CommandError::UnknownResult => Problem::Database(kind, None),
            CommandError::Runtime(_) if error.database().is_some() => {
                Problem::Database(kind, sqlstate.clone())
            }
            // The executor names it once for each definition, and not for each job.
            CommandError::Runtime(_) | CommandError::Lost if work.is_job() => return,
            CommandError::Runtime(_) | CommandError::Lost => Problem::Of(work.id(), kind),
            _ => return,
        };
        if self.logged.is_new(problem) {
            let target = work.target();
            let definition = target.is_none().then(|| tracing::field::display(work.id()));
            tracing::error!(?target, definition, sqlstate, %error, "a command has failed");
        }
    }

    /// Names the element, so that somebody can see what this node lacks.
    fn log_not_compiled(&self, error: &CommandError, definition: Uuid) {
        if let CommandError::NotCompiled(cause) = error
            && self
                .logged
                .is_new(Problem::Of(definition, discriminant(error)))
        {
            let element = cause.element.as_deref().map(quote);
            tracing::error!(%definition, element, "this node cannot run a process");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use uuid::Uuid;

    use super::{LoadError, is_unusable};
    use crate::core::DecodeError;

    /// A `Cancel` works without a definition that no attempt can load, but tries again
    /// if the node is only busy.
    #[test]
    fn only_a_definition_that_cannot_be_loaded_is_unusable() {
        let id = Uuid::nil();
        let cause = Arc::new(DecodeError::TooLarge { len: 1 });
        for error in [
            LoadError::Unusable { id, cause },
            LoadError::Tenant(id),
            LoadError::Lost,
        ] {
            assert!(is_unusable(&error), "{error}");
        }
        let db = Arc::new(sqlx::Error::PoolTimedOut);
        for error in [
            LoadError::NotFound(id),
            LoadError::Busy,
            LoadError::Timeout,
            LoadError::Db(db),
        ] {
            assert!(!is_unusable(&error), "{error}");
        }
    }
}
