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

use std::collections::BTreeMap;
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::Arc;
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_store_pg::instance::{self as rows, Target};
use agata_store_pg::{Pool, StoreError, sqlstate};
use sqlx::{Connection, PgConnection, PgTransaction};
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
            Self::Runtime(RuntimeError::Db(error) | RuntimeError::Store(StoreError::Db(error))) => {
                Some(error)
            }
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
        drop(all);
    }
}

impl Node {
    async fn run(self: Arc<Self>, work: Work) -> Result<Completed, CommandError> {
        let deadline = Instant::now() + self.options.max_wait;
        let work = Arc::new(work);
        let mut known = None;
        let mut room = Room::default();
        let mut repeats = 0;
        let mut pauses = 0;
        loop {
            let (place, slot) = self.slots(deadline).await?;
            let held = Held {
                _place: place,
                slot: Some(slot),
                room: std::mem::take(&mut room),
            };
            let attempt = self
                .clone()
                .attempt(work.clone(), known.clone(), held, deadline);
            match tokio::spawn(attempt)
                .await
                .unwrap_or(Err(CommandError::Lost))
            {
                Ok(Step::Done(completed)) => return Ok(completed),
                Ok(Step::Definition(id)) => {
                    known = Some(self.definition(id, &work, deadline).await?);
                }
                Ok(Step::NoRoom(bytes)) => {
                    tracing::debug!(target = ?work.target(), bytes, "no room for the variables");
                    room = self.wait(deadline, self.loading.wait(bytes)).await?;
                }
                Ok(Step::Locked) => {
                    tracing::debug!(target = ?work.target(), "the process instance is locked");
                    self.pause(&mut pauses, deadline).await?;
                }
                Err(error) if error.is_repeatable() && repeats < REPEATS => {
                    repeats += 1;
                    self.pause(&mut pauses, deadline).await?;
                }
                Err(error) => {
                    log(&error, Some(work.target()), None);
                    return Err(error);
                }
            }
        }
    }

    async fn start(self: Arc<Self>, id: Uuid, start: Start) -> Result<Completed, CommandError> {
        let deadline = Instant::now() + self.options.max_wait;
        let definition = self.wait(deadline, self.definitions.get(id)).await??;
        let (place, slot) = self.slots(deadline).await?;
        let node = self.clone();
        let attempt = async move {
            let _place = place;
            let state = Loaded::Go(InstanceState::new(new_id()));
            let command = Command::Start(start);
            let (outcome, sizes) = node.compute(&definition, state, command, 0, slot).await?;
            if !outcome.state.is_running() {
                // It has no row, so there is nothing to store.
                return Ok(completed(&outcome));
            }
            let room = timeout_of(
                node.options.max_store,
                node.writing.wait(sizes.writing_memory()),
            )
            .await?;
            let mut repeats = 0;
            loop {
                let stored = node.insert(id, &definition, &outcome, sizes).await;
                match stored {
                    Err(error) if error.is_repeatable() && repeats < REPEATS => repeats += 1,
                    Err(error) => return Err(error),
                    Ok(()) => break,
                }
            }
            drop(room);
            Ok(completed(&outcome))
        };
        let result = tokio::spawn(attempt)
            .await
            .unwrap_or(Err(CommandError::Lost));
        if let Err(error) = &result {
            log_not_compiled(error, id);
            log(error, None, Some(id));
        }
        result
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

    async fn slots(
        &self,
        deadline: Instant,
    ) -> Result<(OwnedSemaphorePermit, OwnedSemaphorePermit), CommandError> {
        self.wait(deadline, async {
            let place = self.places.clone().acquire_owned().await.ok()?;
            Some((place, self.computing.acquire().await?))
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

    /// Loads a definition. A `Cancel` does without one that cannot be used.
    async fn definition(
        &self,
        id: Uuid,
        work: &Work,
        deadline: Instant,
    ) -> Result<Known, CommandError> {
        let definition = match self.wait(deadline, self.definitions.get(id)).await? {
            Ok(definition) => Some(definition),
            Err(error @ (LoadError::Unusable { .. } | LoadError::Tenant(_)))
                if matches!(work, Work::Cancel(_)) =>
            {
                tracing::warn!(target = ?work.target(), %error, "canceling a process instance without its definition");
                None
            }
            Err(error) => return Err(error.into()),
        };
        Ok(Known { id, definition })
    }

    /// One try with everything that it needs. It gives back everything, however it
    /// ends.
    async fn attempt(
        self: Arc<Self>,
        work: Arc<Work>,
        known: Option<Known>,
        mut held: Held,
        deadline: Instant,
    ) -> Result<Step, CommandError> {
        let mut connection = match timeout_at(deadline, self.pool.acquire()).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(CommandError::Busy),
            Ok(connection) => connection?,
        };
        let (reusable, result) = self
            .attempt_on(&mut connection, &work, known, &mut held, deadline)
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
        held: &mut Held,
        deadline: Instant,
    ) -> (bool, Result<Step, CommandError>) {
        let prepared = async {
            let mut transaction = connection.begin().await?;
            match self.prepare(&mut transaction, work, known, held).await {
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
            Ok(Err(error)) => return (true, Err(error)),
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
        held: &mut Held,
    ) -> Result<Result<Ready, Step>, CommandError> {
        let Some(instance) = lock_target(transaction, work.target()).await? else {
            return if rows::exists(transaction, work.target()).await? {
                Ok(Err(Step::Locked))
            } else {
                Err(work.not_found())
            };
        };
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
        let loaded = if matches!(work, Work::Cancel(_)) {
            Loaded::Cancel(load_to_cancel(transaction, &instance, &definition).await?)
        } else {
            let bytes = instance.loading_memory()?.max(LEAST_ROOM);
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
        let slot = held.slot.take().ok_or(CommandError::Lost)?;
        let computed = self
            .compute(&definition, loaded, work.command(), before, slot)
            .await;
        let (outcome, sizes) = match computed {
            Err(CommandError::Execution(error)) if is_gone(&error) => return Err(work.not_found()),
            Err(error) => {
                log_not_compiled(&error, instance.definition());
                return Err(error);
            }
            Ok(computed) => computed,
        };
        // Whoever has this room waits only for the database, so it comes.
        let more = sizes.writing_memory().saturating_sub(held.room.bytes());
        let _more = if more > 0 {
            Some(timeout_of(limit, self.writing.wait(more)).await?)
        } else {
            None
        };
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

    /// Runs the core on a thread of its own, and gives back the slot. `before` is
    /// what loading the instance has needed.
    async fn compute(
        &self,
        definition: &Arc<Definition>,
        loaded: Loaded,
        command: Command,
        before: usize,
        slot: OwnedSemaphorePermit,
    ) -> Result<(Outcome, Sizes), CommandError> {
        let definition = definition.clone();
        let clock = self.clock.clone();
        let limits = self.options.limits.clone();
        let max = self.options.memory;
        let computed = spawn_blocking(move || {
            let _slot = slot;
            let ctx = Ctx {
                clock: &*clock,
                new_id: &new_id,
                limits: &limits,
            };
            let outcome = match loaded {
                Loaded::Go(state) => execute(&definition, state, command, &ctx)?,
                Loaded::Cancel(instance) => instance.cancel(&definition, &ctx)?,
            };
            let sizes = Sizes::new(&outcome);
            let after = sizes.loading_memory();
            if after > max && after > before {
                return Err(CommandError::TooLarge { max });
            }
            Ok((outcome, sizes))
        });
        computed.await.unwrap_or(Err(CommandError::Lost))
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
            let mut transaction = connection.begin().await?;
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
            Ok(Err(error)) => (true, Err(error)),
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

/// Logs what somebody has to look at. The caller gets every error, too. Nothing
/// here has values of rows.
fn log(error: &CommandError, target: Option<Target>, definition: Option<Uuid>) {
    if matches!(
        error,
        CommandError::Runtime(_)
            | CommandError::Timeout
            | CommandError::UnknownResult
            | CommandError::Lost
    ) {
        let definition = definition.map(tracing::field::display);
        let sqlstate = error.database().and_then(sqlstate);
        tracing::error!(?target, definition, sqlstate, %error, "a command has failed");
    }
}

/// Names the element, so that somebody can see what this node lacks.
fn log_not_compiled(error: &CommandError, definition: Uuid) {
    if let CommandError::NotCompiled(cause) = error {
        let element = cause.element.as_deref().map(quote);
        tracing::error!(%definition, element, "this node cannot run a process");
    }
}
