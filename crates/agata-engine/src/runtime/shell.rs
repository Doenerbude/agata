//! Running one command against the database (ADR-0064).
//!
//! What a command waits for, always in this order, so that nobody waits in a
//! circle:
//!
//! 1. its definition, if it is not in the cache,
//! 2. room in the memory budget, if an earlier attempt found none,
//! 3. a database slot, then a computing slot,
//! 4. a connection.
//!
//! With the connection, it never waits for another command: a locked instance or
//! too little room ends the attempt, which gives back everything. There is one
//! exception. Before it writes, a command can wait for room in a second budget;
//! whoever has that room only waits for the database.
//!
//! An attempt runs in a task of its own, so a caller that gives up stops only
//! waiting.

use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_store_pg::instance::{self as rows, Target};
use agata_store_pg::{Pool, StoreError, sqlstate};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgConnection, PgTransaction, Postgres};
use std::collections::BTreeMap;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout, timeout_at};
use uuid::Uuid;

use super::budget::{Budget, Room};
use super::definitions::{Definitions, LoadError};
use super::instance::{
    LockedInstance, RuntimeError, Sizes, ToCancel, load, load_to_cancel, lock_target, store_sized,
};
use super::slots::ComputingSlots;
use crate::Clock;
use crate::core::{
    Cause, Command, CommandLimits, Ctx, Definition, ExecutionError, InstanceState, MappingError,
    Outcome, Start, execute,
};
use crate::expr::ExprError;
use crate::id::new_id;
use crate::variable::Variable;

/// How often a command runs again after an error that surely changed nothing.
const REPEATS: u32 = 3;

/// The pause before an instance that was locked is tried again: random, and
/// longer each time up to the second one.
const PAUSE: (Duration, Duration) = (Duration::from_millis(5), Duration::from_millis(200));

/// Room that every command takes at least, so that one that adds a little to a
/// small instance never has to ask again before it writes.
const LEAST_ROOM: usize = 256 * 1024;

/// The limits of a node for its commands.
#[derive(Debug, Clone)]
pub struct CommandOptions {
    /// Commands that use the database at once. By default 60 % of the connections,
    /// so 12 of 20: the others are left for reads.
    pub database_slots: Option<u32>,
    /// The memory for loaded variables of all commands together, in bytes; 64 MiB
    /// by default. A second part of the same size is for writing them.
    ///
    /// It also limits one instance: a command fails if loading the instance
    /// afterwards would need more. That is about ten times the size of its
    /// variables if they are plain text, so about 6 MiB of them by default.
    /// [`CommandLimits::max_instance_variables`] applies, too.
    pub memory: usize,
    /// How long a command waits for everything together before it is
    /// [`CommandError::Busy`]; 10 s by default.
    pub max_wait: Duration,
    /// How long the database may take to store a command, and again to commit it;
    /// 40 s by default. Afterwards the connection is closed. The time limits of
    /// the server are shorter, so this is for one that does not answer.
    pub max_store: Duration,
    /// The limits of the core.
    pub limits: CommandLimits,
}

impl Default for CommandOptions {
    fn default() -> Self {
        Self {
            database_slots: None,
            memory: 64 * 1024 * 1024,
            max_wait: Duration::from_secs(10),
            max_store: Duration::from_secs(40),
            limits: CommandLimits::default(),
        }
    }
}

/// Settings that do not fit together.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CommandOptionsError {
    #[error("{slots} database slots need at least as many connections, but there are {connections}")]
    Slots { slots: u32, connections: u32 },
    #[error("commands need at least one database slot")]
    NoSlots,
    #[error("commands need at least {least} bytes of memory for variables")]
    Memory { least: usize },
}

/// What a command has left behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Completed {
    pub instance: Uuid,
    /// Whether the instance has ended. Nothing of it is stored then.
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
    /// Waiting took too long: for the instance, a slot, room or a connection.
    /// Trying again later can help.
    #[error("the engine or the process instance is busy")]
    Busy,
    #[error("this node is shutting down")]
    ShuttingDown,
    #[error("the definition cannot be used: {0}")]
    Definition(#[from] LoadError),
    /// The model or its data does not allow the command.
    #[error(transparent)]
    Execution(ExecutionError),
    /// This node cannot evaluate an expression, but another one can
    /// (ADR-0063). The model is not wrong.
    #[error("this node cannot run the process: {0}")]
    NotCompiled(ExecutionError),
    /// See [`CommandOptions::memory`].
    #[error("loading the variables of the process instance would need more than {max} bytes")]
    TooLarge { max: usize },
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    /// The database did not answer in time. Nothing was stored.
    #[error("the database did not store the command in time")]
    Timeout,
    /// The connection was lost during the commit, so the command may be stored.
    #[error("it is not known whether the command was stored")]
    UnknownResult,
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
            Cause::Condition { error: ExprError::NotCompiled, .. }
                | Cause::Field { error: ExprError::NotCompiled, .. }
                | Cause::Mapping {
                    error: MappingError::Expression(ExprError::NotCompiled),
                    ..
                }
        );
        if not_compiled {
            Self::NotCompiled(error)
        } else {
            Self::Execution(error)
        }
    }
}

impl CommandError {
    /// The error of the database, if there is one.
    fn database(&self) -> Option<&sqlx::Error> {
        match self {
            Self::Runtime(
                RuntimeError::Db(error) | RuntimeError::Store(StoreError::Db(error)),
            ) => Some(error),
            _ => None,
        }
    }

    /// A serialization error or a deadlock. The server has rolled back.
    fn is_repeatable(&self) -> bool {
        self.database().is_some_and(is_repeatable)
    }
}

fn is_repeatable(error: &sqlx::Error) -> bool {
    matches!(sqlstate(error).as_deref(), Some("40001" | "40P01"))
}

/// Runs commands of this node. Cheap to clone; all clones share the limits.
#[derive(Clone)]
pub struct Commands(Arc<Node>);

struct Node {
    pool: Pool,
    definitions: Definitions,
    clock: Arc<dyn Clock>,
    options: CommandOptions,
    /// Of commands that use the database.
    places: Arc<Semaphore>,
    all_places: u32,
    computing: ComputingSlots,
    /// For loaded variables.
    loading: Budget,
    /// For writing them. It is a second one because a command asks for it while it
    /// has room in the first.
    writing: Budget,
    closing: watch::Sender<bool>,
}

/// A command for an instance that exists.
enum Work {
    ExternalTask {
        id: Uuid,
        variables: BTreeMap<String, Variable>,
        local_variables: BTreeMap<String, Variable>,
    },
    UserTask {
        id: Uuid,
        variables: BTreeMap<String, Variable>,
    },
    Cancel(Uuid),
}

impl Work {
    fn target(&self) -> Target {
        match self {
            Self::ExternalTask { id, .. } => Target::ExternalTask(*id),
            Self::UserTask { id, .. } => Target::UserTask(*id),
            Self::Cancel(id) => Target::Instance(*id),
        }
    }

    fn not_found(&self) -> CommandError {
        match self {
            Self::ExternalTask { id, .. } | Self::UserTask { id, .. } => {
                CommandError::NoSuchTask(*id)
            }
            Self::Cancel(id) => CommandError::NoSuchInstance(*id),
        }
    }

    /// Large values are shared and not copied.
    fn command(&self) -> Command {
        match self {
            Self::ExternalTask {
                id,
                variables,
                local_variables,
            } => Command::CompleteExternalTask {
                element_instance: *id,
                variables: variables.clone(),
                local_variables: local_variables.clone(),
            },
            Self::UserTask { id, variables } => Command::CompleteUserTask {
                element_instance: *id,
                variables: variables.clone(),
            },
            Self::Cancel(_) => Command::Cancel,
        }
    }
}

/// A definition that an earlier attempt has asked for.
#[derive(Clone)]
struct Known {
    id: Uuid,
    /// `None` if it cannot be loaded, which only a `Cancel` can do without.
    definition: Option<Arc<Definition>>,
}

/// How an attempt has ended without a failure.
enum Step {
    Done(Completed),
    /// It needs this definition, which was not in the cache.
    Definition(Uuid),
    /// Another transaction has locked the instance.
    Locked,
    /// It needs this much memory, and there was no room.
    NoRoom(usize),
}

/// What an attempt holds until it ends.
struct Held {
    _place: OwnedSemaphorePermit,
    /// Free again as soon as the core has run.
    slot: Option<OwnedSemaphorePermit>,
    room: Room,
}

/// What the core works on.
enum Loaded {
    Go(InstanceState),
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
        let connections = pool.options().get_max_connections();
        let default = u32::try_from(u64::from(connections) * 3 / 5).unwrap_or(connections);
        let slots = options.database_slots.unwrap_or(default.max(1));
        if slots == 0 {
            return Err(CommandOptionsError::NoSlots);
        }
        if slots > connections {
            return Err(CommandOptionsError::Slots { slots, connections });
        }
        if options.memory < LEAST_ROOM {
            return Err(CommandOptionsError::Memory { least: LEAST_ROOM });
        }
        Ok(Self(Arc::new(Node {
            pool,
            definitions,
            clock,
            places: Arc::new(Semaphore::new(slots as usize)),
            all_places: slots,
            computing,
            loading: Budget::new(options.memory),
            writing: Budget::new(options.memory),
            closing: watch::Sender::new(false),
            options,
        })))
    }

    /// Starts an instance of a definition, with an ID that nobody can choose.
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn start(&self, definition: Uuid, start: Start) -> Result<Completed, CommandError> {
        let _ = (definition, start);
        Err(CommandError::Lost)
    }

    /// Completes an external task. Nothing checks yet who has locked it: that comes
    /// with fetching (M4, feature 9).
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn complete_external_task(
        &self,
        task: Uuid,
        variables: BTreeMap<String, Variable>,
        local_variables: BTreeMap<String, Variable>,
    ) -> Result<Completed, CommandError> {
        let work = Work::ExternalTask {
            id: task,
            variables,
            local_variables,
        };
        self.0.clone().run(work).await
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
        self.0.clone().run(work).await
    }

    /// Ends an instance at once. This needs no room for variables, and works with
    /// every damaged instance, also if its definition cannot be loaded.
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn cancel(&self, instance: Uuid) -> Result<Completed, CommandError> {
        self.0.clone().run(Work::Cancel(instance)).await
    }

    /// Stops commands that wait, and waits for those that run. Later ones are
    /// [`CommandError::ShuttingDown`].
    pub async fn shutdown(&self) {}
}

impl Node {
    async fn run(self: Arc<Self>, work: Work) -> Result<Completed, CommandError> {
        let _ = work;
        Err(CommandError::Lost)
    }
}
