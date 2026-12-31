//! The Agata engine, usable as a library (decision D3) or through `agata-server`.
//!
//! ```no_run
//! # async fn demo() -> Result<(), agata_engine::EngineError> {
//! let engine = agata_engine::Engine::start(agata_engine::EngineConfig {
//!     database_url: "postgres://agata:agata@localhost/agata".into(),
//!     ..Default::default()
//! }).await?;
//! engine.ping().await?;
//! # Ok(()) }
//! ```

pub mod clock;
pub mod core;
mod cron;
mod cycle;
mod due_date;
pub mod expr;
pub mod id;
pub mod retry;
pub mod runtime;
pub mod services;
pub mod variable;

/// The FEEL crate, whose types are part of this API.
pub use agata_feel as feel;
/// The model crate, whose types are part of this API.
pub use agata_model as model;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use agata_store_pg::{Pool, StoreConfig, StoreError};

pub use clock::{Clock, SystemClock};
use runtime::{
    Background, CommandOptions, CommandOptionsError, Commands, ComputingSlots, Definitions,
    DeploymentOptions, Deployments, Executor, JobOptions, MAX_CACHED_MEMORY, Places,
};
use services::Services;
use tokio::sync::Semaphore;

#[derive(thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("the settings for commands do not fit: {0}")]
    Commands(#[from] CommandOptionsError),
}

/// Only the message, as for [`StoreError`].
impl fmt::Debug for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EngineError({self})")
    }
}

#[derive(Clone)]
pub struct EngineConfig {
    pub database_url: String,
    /// PostgreSQL schema holding all Agata tables (ADO-9).
    pub schema: String,
    /// Connections of the pool; 20 by default. One more, outside of the pool, hears of the
    /// tasks and jobs of other nodes.
    ///
    /// Commands get [`CommandOptions::database_slots`]. What they leave is divided, so that
    /// nobody waits for a connection of others: two for `Cancel`, one each for changing the
    /// lock of a task, for messages and looking for tasks, and for [`Engine::ping`], a
    /// quarter of the rest for fetching tasks, and what is left for reads, deployments and
    /// loading definitions. From 9 on, acquiring jobs has one, too; otherwise it shares
    /// that of the messages. If commands leave less than 7, that is with fewer than 16
    /// connections by default, some of these share a place and wait for each other: first
    /// the ping and the messages, then changes of a lock, then fetches and reads. If they
    /// leave one or none, `Cancel` also waits for all others.
    pub max_connections: u32,
    /// Apply pending migrations on start (ADO-9).
    pub auto_migrate: bool,
    /// Name of this node, used as lock owner. Defaults to a random id.
    pub node_id: Option<String>,
    /// How many threads compute at once, for commands, deployments and loading
    /// definitions; at least one. By default as many as there are cores, but at least
    /// two, so that a slow command does not stop all others.
    pub computing_slots: Option<usize>,
    /// The memory for definitions that are kept, as
    /// [`Definition::memory`](core::Definition::memory) estimates it; 64 MiB by
    /// default and at least [`MAX_DEFINITION_MEMORY`](runtime::MAX_DEFINITION_MEMORY).
    pub max_cached_memory: usize,
    /// How often a node looks for jobs and external tasks that nobody has announced, such
    /// as those whose lock has expired; 5 s by default. For external tasks, only if
    /// requests wait for them. Set the same on every node: whoever writes a timer that is due
    /// later than this tells no other node, because each looks before (ADR-0077).
    pub poll_interval: Duration,
    /// Limits for commands. More database slots than connections, or too little
    /// memory, is an error at the start.
    pub commands: CommandOptions,
    /// How the node runs jobs, such as those of async boundaries.
    pub jobs: JobOptions,
    /// Limits for deployments. `expressions` applies to loaded definitions, too.
    pub deployments: DeploymentOptions,
}

/// Leaves out the database URL.
impl fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            database_url: _,
            schema,
            max_connections,
            auto_migrate,
            node_id,
            computing_slots,
            max_cached_memory,
            poll_interval,
            commands,
            jobs,
            deployments: _,
        } = self;
        f.debug_struct("EngineConfig")
            .field("schema", schema)
            .field("max_connections", max_connections)
            .field("auto_migrate", auto_migrate)
            .field("node_id", node_id)
            .field("computing_slots", computing_slots)
            .field("max_cached_memory", max_cached_memory)
            .field("poll_interval", poll_interval)
            .field("commands", commands)
            .field("jobs", jobs)
            .finish_non_exhaustive()
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            database_url: "postgres://agata:agata@localhost:5432/agata".into(),
            schema: "agata".into(),
            max_connections: 20,
            auto_migrate: true,
            node_id: None,
            computing_slots: None,
            max_cached_memory: MAX_CACHED_MEMORY,
            poll_interval: Duration::from_secs(5),
            commands: CommandOptions::default(),
            jobs: JobOptions::default(),
            deployments: DeploymentOptions::default(),
        }
    }
}

/// A running engine node. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    pool: Pool,
    node_id: String,
    deployments: Deployments,
    definitions: Definitions,
    commands: Commands,
    services: Services,
    /// Of [`ping`](Self::ping).
    health: Arc<Semaphore>,
}

impl Engine {
    /// Connects, migrates (if enabled) and registers this node.
    pub async fn start(cfg: EngineConfig) -> Result<Self, EngineError> {
        let store = StoreConfig {
            database_url: cfg.database_url.clone(),
            schema: cfg.schema.clone(),
            max_connections: cfg.max_connections,
        };
        if cfg.auto_migrate {
            agata_store_pg::migrate(&store).await?;
        }
        let pool = agata_store_pg::connect(&store).await?;
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let slots = cfg
            .computing_slots
            .map_or_else(ComputingSlots::default, ComputingSlots::new);
        let places = Places::new(cfg.commands.connections_left(cfg.max_connections)?);
        let expressions = cfg.deployments.expressions.clone();
        let definitions = Definitions::new(pool.clone(), expressions, cfg.max_cached_memory)
            .with_slots(slots.clone())
            .with_connections(places.reads.clone());
        let retry_cycle = cfg.commands.limits.default_retry_cycle.clone();
        let commands = Commands::with_places(
            pool.clone(),
            definitions.clone(),
            clock.clone(),
            slots.clone(),
            cfg.commands,
            &places,
        )?;
        let deployments = Deployments::new(pool.clone(), clock, cfg.deployments)
            .with_slots(slots)
            .with_connections(places.reads.clone())
            .with_jobs(commands.wakes().clone(), retry_cycle);
        let node_id = cfg
            .node_id
            .unwrap_or_else(|| format!("node-{}", id::new_id()));
        sqlx::query(
            "INSERT INTO node (id, version) VALUES ($1, $2)
             ON CONFLICT (id) DO UPDATE SET version = EXCLUDED.version,
                 started_at = now(), heartbeat_at = now()",
        )
        .bind(&node_id)
        .bind(env!("CARGO_PKG_VERSION"))
        .execute(&pool)
        .await?;
        tracing::info!(node_id, "engine node started");
        let jobs = Executor::start(
            &commands,
            places.jobs.clone(),
            node_id.clone(),
            cfg.poll_interval,
            &cfg.jobs,
        )?;
        let services = Services::new(
            pool.clone(),
            deployments.clone(),
            definitions.clone(),
            commands.clone(),
            Background::start(
                commands.wakes(),
                &pool,
                places.background.clone(),
                store,
                cfg.poll_interval,
                jobs,
            ),
            &places,
        );
        Ok(Self {
            pool,
            node_id,
            deployments,
            definitions,
            commands,
            services,
            health: places.health,
        })
    }

    pub fn deployments(&self) -> &Deployments {
        &self.deployments
    }

    pub fn definitions(&self) -> &Definitions {
        &self.definitions
    }

    /// Starts, continues and cancels process instances.
    pub fn commands(&self) -> &Commands {
        &self.commands
    }

    /// What the API of the server offers, with its rules and errors.
    pub fn services(&self) -> &Services {
        &self.services
    }

    /// Finishes the commands and jobs that run, gives back the other jobs, and refuses
    /// all other commands. Requests that wait for external tasks end at once. Reads still
    /// work.
    pub async fn shutdown(&self) {
        self.commands.close();
        self.services.jobs_stopped().await;
        self.commands.shutdown().await;
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    /// Checks database connectivity (readiness probe).
    pub async fn ping(&self) -> Result<(), EngineError> {
        // Nobody closes it.
        let _place = self.health.acquire().await;
        agata_store_pg::tested(&self.pool).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::EngineConfig;

    #[test]
    fn debug_output_leaves_out_the_database_url() {
        let text = format!("{:?}", EngineConfig::default());
        assert!(
            text.contains("schema") && !text.contains("postgres:"),
            "{text}"
        );
    }
}
