//! Running one command against the database (ADR-0064).
//!
//! What a command takes, always in this order. It waits only while it holds things
//! that come earlier, so nobody waits in a circle:
//!
//! 1. a place among the commands of the node; without one, it ends at once,
//! 2. its turn, once it has found its instance locked,
//! 3. one of a few places to load its definition, or room in the memory budget. It
//!    never has both. Loading uses a computing slot and a connection of its own,
//!    but its caller has neither yet,
//! 4. a database slot, then a computing slot,
//! 5. a connection, and with it the lock of the instance. Nobody waits for this
//!    lock: a locked instance or too little room ends the attempt, which gives back
//!    everything from 3 on,
//! 6. room in the budget for writing. Then the computing slot is free again.
//!
//! Whoever has 6 waits only for the database. The exception is a start: it has no
//! row to lock, so it takes its connection after 6. That one is always there: a
//! pool has at least as many connections as there are database slots, nobody has
//! two, and those who need no slot wait only for the database.
//!
//! A `Cancel` writes no variables and evaluates nothing, so it needs no room and no
//! computing slot, and one database slot is only for it.
//!
//! An attempt runs in a task of its own, so a caller that gives up stops only
//! waiting.

use std::collections::BTreeMap;
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::mem::{Discriminant, discriminant};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_store_pg::instance::{self as rows, Target};
use agata_store_pg::{Pool, StoreError, begin, sqlstate};
use sqlx::{Connection, PgConnection, PgTransaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout, timeout_at};
use uuid::Uuid;

use super::budget::{Budget, Room, SMALL};
use super::definitions::{Definitions, LoadError};
use super::instance::{
    LockedInstance, RuntimeError, Sizes, ToCancel, load, load_to_cancel, lock_target, store_sized,
};
use super::logged::Logged;
use super::slots::ComputingSlots;
use super::turns::{Turn, Turns};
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
    /// so 12 of 20: the others are left for reads. One more is only for
    /// [`Commands::cancel`].
    pub database_slots: Option<u32>,
    /// Commands that run or wait; 1,000 by default. One more is
    /// [`CommandError::Busy`] at once. Nothing else limits the variables that
    /// waiting commands have brought with them.
    pub max_commands: usize,
    /// The memory for loaded variables of all commands together, in bytes; 64 MiB
    /// by default. A second part, half as large again, is for writing them. Commands
    /// that need at most 256 KiB of a part never wait for it and are not counted.
    ///
    /// It also limits one instance: a command fails if loading the instance
    /// afterwards would need more, or writing it more than the second part. That is
    /// about ten times the size of its variables if they are plain text, so about
    /// 6 MiB of them by default. [`CommandLimits::max_instance_variables`] applies,
    /// too. An instance that was stored with a larger budget goes on as long as it
    /// needs at most twice this one and does not grow.
    ///
    /// While it computes, a command can use more, up to about
    /// [`CommandLimits::max_written`] in each computing slot.
    pub memory: usize,
    /// How long a command waits for everything together before it is
    /// [`CommandError::Busy`]; 10 s by default.
    pub max_wait: Duration,
    /// How long the database may take to store a command, and again to commit it;
    /// 40 s by default. It waits at most half of that for room to write, and is
    /// [`CommandError::Busy`] then. Afterwards the connection is closed. The time limits of
    /// the server are shorter, so this is for one that does not answer.
    pub max_store: Duration,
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
            limits: CommandLimits::default(),
        }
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

impl CommandError {
    /// The error of the database, if there is one.
    fn database(&self) -> Option<&sqlx::Error> {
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
pub struct Commands(Arc<Node>);

struct Node {
    pool: Pool,
    definitions: Definitions,
    clock: Arc<dyn Clock>,
    options: CommandOptions,
    /// Of commands that use the database.
    places: Arc<Semaphore>,
    all_places: u32,
    /// The one more that is only for a `Cancel`.
    cancel_place: Arc<Semaphore>,
    /// Of commands that run or wait, and of `Cancel`s.
    commands: Semaphore,
    cancels: Semaphore,
    /// Of commands that load their definition.
    definition_places: Arc<Semaphore>,
    turns: Arc<Turns>,
    computing: ComputingSlots,
    /// For loaded variables.
    loading: Budget,
    /// For writing them. It is a second one because a command asks for it while it
    /// has room in the first.
    writing: Budget,
    closing: watch::Sender<bool>,
    /// By instance, task or definition. A `Cancel` without a definition has no
    /// error.
    logged: Logged<(Uuid, Option<Discriminant<CommandError>>)>,
    /// Nanoseconds, for [`Waited`].
    waited: [AtomicU64; 2],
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

    fn id(&self) -> Uuid {
        match self {
            Self::ExternalTask { id, .. } | Self::UserTask { id, .. } | Self::Cancel(id) => *id,
        }
    }

    fn is_cancel(&self) -> bool {
        matches!(self, Self::Cancel(_))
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
struct Known {
    id: Uuid,
    /// `None` if it cannot be loaded, which only a `Cancel` can do without.
    definition: Option<Arc<Definition>>,
    /// Given back as soon as a database slot limits how many are in use.
    place: Option<OwnedSemaphorePermit>,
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
    /// Free again as soon as there is room to write what the core has made. A
    /// `Cancel` has none.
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
        if options.memory < SMALL {
            return Err(CommandOptionsError::Memory { least: SMALL });
        }
        Ok(Self(Arc::new(Node {
            pool,
            definitions,
            clock,
            places: Arc::new(Semaphore::new(slots as usize)),
            all_places: slots,
            cancel_place: Arc::new(Semaphore::new(1)),
            commands: Semaphore::new(options.max_commands.clamp(1, Semaphore::MAX_PERMITS)),
            cancels: Semaphore::new(MAX_CANCELS),
            definition_places: Arc::new(Semaphore::new(LOADING)),
            turns: Arc::default(),
            computing,
            loading: Budget::new(options.memory),
            writing: Budget::new(most_to_write(options.memory)),
            closing: watch::Sender::new(false),
            logged: Logged::again_after(LOG_AGAIN),
            waited: Default::default(),
            options,
        })))
    }

    /// Starts an instance of a definition, with an ID that nobody can choose.
    ///
    /// # Errors
    ///
    /// A [`CommandError`].
    pub async fn start(&self, definition: Uuid, start: Start) -> Result<Completed, CommandError> {
        self.0.clone().start(definition, start).await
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
    pub async fn shutdown(&self) {
        self.0.closing.send_replace(true);
        // Whoever waits for a place gives up now, so this gets all of them as soon
        // as the running commands have ended.
        let all = self.0.places.acquire_many(self.0.all_places).await;
        let cancel = self.0.cancel_place.acquire().await;
        drop((all, cancel));
    }

    #[doc(hidden)]
    pub fn waited(&self) -> Waited {
        let [database, computing] = &self.0.waited;
        let time = |waited: &AtomicU64| Duration::from_nanos(waited.load(Ordering::Relaxed));
        Waited {
            database_slots: time(database),
            computing_slots: time(computing),
        }
    }
}

/// The budget for writing. Writing variables can take almost one and a half times
/// what loading them takes.
fn most_to_write(memory: usize) -> usize {
    memory.saturating_add(memory / 2)
}

impl Node {
    async fn run(self: Arc<Self>, work: Work) -> Result<Completed, CommandError> {
        let deadline = Instant::now() + self.options.max_wait;
        let _command = self.enter(work.is_cancel())?;
        let work = Arc::new(work);
        let mut turn: Option<Turn> = None;
        let mut known: Option<Known> = None;
        let mut room = Room::default();
        let mut repeats = Repeats::default();
        let mut pauses = 0;
        loop {
            let (place, slot) = self.slots(work.is_cancel(), deadline).await?;
            if let Some(known) = &mut known {
                known.place = None;
            }
            let held = Held {
                _place: place,
                slot,
                room: std::mem::take(&mut room),
            };
            let attempt = self.clone().logged_attempt(
                work.clone(),
                known.take(),
                turn.is_some(),
                held,
                deadline,
                repeats,
            );
            let step = tokio::spawn(attempt).await.unwrap_or_else(|_| {
                self.log(&CommandError::Lost, work.id(), Some(work.target()), None);
                Err(CommandError::Lost)
            });
            // The attempt has given back everything, so only the turn is held here.
            match step {
                Ok(Step::Done(completed)) => return Ok(completed),
                Ok(Step::Definition(id)) => {
                    known = Some(self.definition(id, Some(&work), deadline).await?);
                }
                Ok(Step::NoRoom(bytes)) => {
                    tracing::debug!(target = ?work.target(), bytes, "no room for the variables");
                    room = self.wait(deadline, self.loading.wait(bytes)).await?;
                }
                Ok(Step::Locked(instance)) => {
                    let has_turn = turn.is_some();
                    tracing::debug!(target = ?work.target(), turn = has_turn, "the process instance is locked");
                    if has_turn {
                        self.pause(&mut pauses, deadline).await?;
                    } else {
                        turn = self.turns.join(instance, work.is_cancel());
                    }
                    let turn = turn.as_mut().ok_or(CommandError::Busy)?;
                    self.wait(deadline, turn.wait()).await?;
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

    async fn start(self: Arc<Self>, id: Uuid, start: Start) -> Result<Completed, CommandError> {
        let deadline = Instant::now() + self.options.max_wait;
        let _command = self.enter(false)?;
        // Those that wait for a slot do not keep their definitions, which can be
        // large.
        let (definition, place, slot) = loop {
            let mut known = None;
            if self.definitions.cached(id).is_none() {
                known = Some(self.definition(id, None, deadline).await?);
            }
            let (place, slot) = self.slots(false, deadline).await?;
            let known = known.and_then(|known| known.definition);
            if let Some(definition) = known.or_else(|| self.definitions.cached(id)) {
                break (definition, place, slot);
            }
        };
        let node = self.clone();
        let attempt = async move {
            let _place = place;
            let result = node.start_now(id, &definition, start, slot).await;
            if let Err(error) = &result {
                node.log_not_compiled(error, id);
                node.log(error, id, None, Some(id));
            }
            result
        };
        tokio::spawn(attempt).await.unwrap_or_else(|_| {
            self.log(&CommandError::Lost, id, None, Some(id));
            Err(CommandError::Lost)
        })
    }

    /// Runs the core and stores the new instance.
    async fn start_now(
        &self,
        id: Uuid,
        definition: &Arc<Definition>,
        start: Start,
        slot: Option<OwnedSemaphorePermit>,
    ) -> Result<Completed, CommandError> {
        let state = Loaded::Go(InstanceState::new(new_id()));
        let command = Command::Start(start);
        let (outcome, sizes) = self.compute(definition, state, command, 0).await?;
        if !outcome.state.is_running() {
            // It has no row, so there is nothing to store.
            return Ok(completed(&outcome));
        }
        let _room = self.room_to_write(sizes, 0).await?;
        drop(slot);
        let mut repeats = Repeats::default();
        loop {
            match self.insert(id, definition, &outcome, sizes).await {
                Err(error) if repeats.again(&error, self.connections()) => {}
                Err(error) => return Err(error),
                Ok(()) => return Ok(completed(&outcome)),
            }
        }
    }

    fn connections(&self) -> u32 {
        self.pool.options().get_max_connections()
    }

    /// Counts a command until the result is dropped.
    fn enter(&self, is_cancel: bool) -> Result<SemaphorePermit<'_>, CommandError> {
        if *self.closing.borrow() {
            return Err(CommandError::ShuttingDown);
        }
        let commands = if is_cancel {
            &self.cancels
        } else {
            &self.commands
        };
        commands.try_acquire().map_err(|_| CommandError::Busy)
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
        is_cancel: bool,
        deadline: Instant,
    ) -> Result<(OwnedSemaphorePermit, Option<OwnedSemaphorePermit>), CommandError> {
        let count = |waited: &AtomicU64, since: Instant| {
            let time = u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX);
            waited.fetch_add(time, Ordering::Relaxed);
        };
        let [database, computing] = &self.waited;
        self.wait(deadline, async {
            let begin = Instant::now();
            let place = self.places.clone().acquire_owned();
            if is_cancel {
                let place = tokio::select! {
                    biased;
                    place = place => place,
                    place = self.cancel_place.clone().acquire_owned() => place,
                };
                return Some((place.ok()?, None));
            }
            let place = place.await.ok()?;
            count(database, begin);
            let begin = Instant::now();
            let slot = self.computing.acquire().await?;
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
        // Its keys are random, which is good enough to spread the attempts.
        let random = RandomState::new().build_hasher().finish() % 1_000;
        let part = f64::from(u32::try_from(random).unwrap_or(0)) / 1_000.0;
        let pause = least + (longest - least).mul_f64(part);
        self.wait(deadline, tokio::time::sleep(pause)).await
    }

    /// Loads a definition, and keeps it until it is used. A `Cancel` does without one
    /// that cannot be used. A start has no `work`.
    async fn definition(
        &self,
        id: Uuid,
        work: Option<&Work>,
        deadline: Instant,
    ) -> Result<Known, CommandError> {
        let places = self.definition_places.clone();
        let loaded = self.wait(deadline, async {
            let place = places.acquire_owned().await.ok();
            (place, self.definitions.get(id).await)
        });
        let (place, loaded) = loaded.await?;
        let cancel = work.filter(|work| work.is_cancel());
        let definition = match (loaded, cancel) {
            (Ok(definition), _) => Some(definition),
            (Err(LoadError::Busy), _) => return Err(CommandError::Busy),
            (Err(error), Some(cancel)) if is_unusable(&error) => {
                if self.logged.is_new((cancel.id(), None)) {
                    tracing::warn!(target = ?cancel.target(), %error, "canceling a process instance without its definition");
                }
                None
            }
            (Err(error), _) => return Err(error.into()),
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
        work: Arc<Work>,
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
            self.log(error, work.id(), Some(work.target()), None);
        }
        result
    }

    /// One try with everything that it needs. It gives back everything, however it
    /// ends.
    async fn attempt(
        &self,
        work: &Work,
        known: Option<Known>,
        has_turn: bool,
        mut held: Held,
        deadline: Instant,
    ) -> Result<Step, CommandError> {
        let mut connection = match timeout_at(deadline, self.pool.acquire()).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(CommandError::Busy),
            Ok(connection) => connection?,
        };
        let (reusable, result) = self
            .attempt_on(&mut connection, work, known, has_turn, &mut held, deadline)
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
        work: &Work,
        known: Option<Known>,
        has_turn: bool,
        held: &mut Held,
        deadline: Instant,
    ) -> (bool, Result<Step, CommandError>) {
        let prepared = async {
            let mut transaction = begin(connection).await.map_err(RuntimeError::from)?;
            let prepared = self.prepare(&mut transaction, work, known, has_turn, held);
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
            Err(_) => return (false, Err(CommandError::Busy)),
        };
        // From here on, nothing stops it but a failure.
        let changed = self.change(&mut transaction, work, ready, held).await;
        let limit = self.options.max_store;
        match changed {
            Ok(completed) => {
                let (reusable, result) = commit(transaction, limit).await;
                (reusable, result.map(|()| Step::Done(completed)))
            }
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
        work: &Work,
        known: Option<Known>,
        has_turn: bool,
        held: &mut Held,
    ) -> Result<Result<Ready, Step>, CommandError> {
        let Some(instance) = lock_target(transaction, work.target()).await? else {
            return match rows::find(transaction, work.target()).await? {
                Some(instance) => Ok(Err(Step::Locked(instance))),
                None => Err(work.not_found()),
            };
        };
        if !work.is_cancel() && self.turns.goes_after_others(instance.id, has_turn) {
            return Ok(Err(Step::Locked(instance.id)));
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
        // Feature 9 locks the external task here and checks its worker, and
        // feature 10 the job.
        let loaded = if work.is_cancel() {
            Loaded::Cancel(load_to_cancel(transaction, &instance, &definition).await?)
        } else {
            let bytes = instance.loading_memory()?;
            let max = self.options.memory.saturating_mul(2);
            if bytes > max {
                return Err(CommandError::TooLargeForNode { max });
            }
            if !self.loading.try_grow(&mut held.room, bytes) {
                return Ok(Err(Step::NoRoom(bytes)));
            }
            let state = load(transaction, &instance, &definition).await?;
            // What has received the variables is not needed any more.
            transaction.shrink_buffers();
            Loaded::Go(state)
        };
        let work = Some((definition, loaded));
        Ok(Ok(Ready { instance, work }))
    }

    /// Runs the core and writes what it has changed.
    async fn change(
        &self,
        transaction: &mut PgTransaction<'_>,
        work: &Work,
        ready: Ready,
        held: &mut Held,
    ) -> Result<Completed, CommandError> {
        let Ready { instance, work: go } = ready;
        let limit = self.options.max_store;
        let Some((definition, loaded)) = go else {
            timeout_of(limit, rows::delete(transaction, instance.id))
                .await?
                .map_err(RuntimeError::from)?;
            return Ok(Completed {
                instance: instance.id,
                ended: true,
                stuck: false,
            });
        };
        let before = match loaded {
            Loaded::Go(_) => instance.loading_memory()?,
            Loaded::Cancel(_) => 0,
        };
        let computed = self
            .compute(&definition, loaded, work.command(), before)
            .await;
        let (outcome, sizes) = match computed {
            Err(CommandError::Execution(error)) if is_gone(&error) => return Err(work.not_found()),
            Err(error) => {
                self.log_not_compiled(&error, instance.definition());
                return Err(error);
            }
            Ok(computed) => computed,
        };
        let _room = self.room_to_write(sizes, held.room.bytes()).await?;
        held.slot = None;
        // Feature 7 writes the history with the same statement.
        let stored = store_sized(
            transaction,
            instance.definition(),
            &definition,
            &outcome,
            sizes,
        );
        timeout_of(limit, stored).await??;
        Ok(completed(&outcome))
    }

    /// Runs the core on a thread of its own. `before` is what loading the instance has
    /// needed.
    async fn compute(
        &self,
        definition: &Arc<Definition>,
        loaded: Loaded,
        command: Command,
        before: usize,
    ) -> Result<(Outcome, Sizes), CommandError> {
        let definition = definition.clone();
        let clock = self.clock.clone();
        let limits = self.options.limits.clone();
        let max = self.options.memory;
        let computed = spawn_blocking(move || {
            let ctx = Ctx {
                clock: &*clock,
                new_id: &new_id,
                limits: &limits,
            };
            let mut outcome = match loaded {
                Loaded::Go(state) => execute(&definition, state, command, &ctx)?,
                Loaded::Cancel(instance) => instance.cancel(&definition, &ctx)?,
            };
            // Until feature 7 stores and counts it, nobody needs it.
            outcome.history = Vec::new();
            let sizes = Sizes::new(&outcome);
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

    /// Waits for room to write, besides the `room` for loading that the command has
    /// already. It can have locked its instance, so this must end well before the
    /// server ends its idle transaction.
    async fn room_to_write(&self, sizes: Sizes, room: usize) -> Result<Room, CommandError> {
        let missing = sizes.writing_memory().saturating_sub(room);
        let mut more = Room::default();
        if self.writing.try_grow(&mut more, missing) {
            return Ok(more);
        }
        tracing::debug!(bytes = missing, "waiting for room to write");
        timeout(self.options.max_store / 2, self.writing.wait(missing))
            .await
            .map_err(|_| CommandError::Busy)
    }

    /// Stores a new instance.
    async fn insert(
        &self,
        id: Uuid,
        definition: &Definition,
        outcome: &Outcome,
        sizes: Sizes,
    ) -> Result<(), CommandError> {
        let limit = self.options.max_store;
        let mut connection = match timeout(limit, self.pool.acquire()).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(CommandError::Busy),
            Ok(connection) => connection?,
        };
        let written = async {
            let mut transaction = begin(&mut connection).await.map_err(RuntimeError::from)?;
            match store_sized(&mut transaction, id, definition, outcome, sizes).await {
                Ok(()) => Ok(transaction),
                Err(error) => {
                    let _ = transaction.rollback().await;
                    Err(CommandError::from(error))
                }
            }
        };
        let (reusable, result) = match timeout(limit, written).await {
            Ok(Ok(transaction)) => commit(transaction, limit).await,
            Ok(Err(error)) => (!error.is_begin(), Err(error)),
            Err(_) => (false, Err(CommandError::Timeout)),
        };
        if !reusable {
            drop(connection.detach());
        }
        result
    }
}

/// Also says whether the state of the connection is known. Only an error that the
/// server gives for a transaction that it has rolled back is a sure one.
async fn commit(
    transaction: PgTransaction<'_>,
    limit: Duration,
) -> (bool, Result<(), CommandError>) {
    match timeout(limit, transaction.commit()).await {
        Ok(Ok(())) => (true, Ok(())),
        Ok(Err(error)) if is_repeatable(&error) => (true, Err(error.into())),
        Ok(Err(error)) => {
            tracing::error!(sqlstate = sqlstate(&error), %error, "the result of a commit is unknown");
            (false, Err(CommandError::UnknownResult))
        }
        Err(_) => (false, Err(CommandError::UnknownResult)),
    }
}

async fn timeout_of<T>(
    limit: Duration,
    future: impl Future<Output = T>,
) -> Result<T, CommandError> {
    timeout(limit, future)
        .await
        .map_err(|_| CommandError::Timeout)
}

fn completed(outcome: &Outcome) -> Completed {
    Completed {
        instance: outcome.state.id,
        ended: !outcome.state.is_running(),
        stuck: outcome.stuck.is_some(),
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
    /// Logs what somebody has to look at, once for each `id` of an instance, task or
    /// definition. The caller gets every error, too. Nothing here has values of rows.
    fn log(
        &self,
        error: &CommandError,
        id: Uuid,
        target: Option<Target>,
        definition: Option<Uuid>,
    ) {
        if matches!(
            error,
            CommandError::Runtime(_)
                | CommandError::Timeout
                | CommandError::UnknownResult
                | CommandError::Lost
        ) && self.logged.is_new((id, Some(discriminant(error))))
        {
            let definition = definition.map(tracing::field::display);
            let sqlstate = error.database().and_then(sqlstate);
            tracing::error!(?target, definition, sqlstate, %error, "a command has failed");
        }
    }

    /// Names the element, so that somebody can see what this node lacks.
    fn log_not_compiled(&self, error: &CommandError, definition: Uuid) {
        if let CommandError::NotCompiled(cause) = error
            && self.logged.is_new((definition, Some(discriminant(error))))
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

    /// A `Cancel` works without a definition that no attempt can load, but does not
    /// give up its history only because the node is busy.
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
