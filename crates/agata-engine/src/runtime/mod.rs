//! Running commands against the database (ADR-0064).
//!
//! [`Deployments`] stores models, [`Definitions`] keeps the definitions that a
//! node uses, and [`Commands`] starts, continues and cancels instances, within
//! the slots, the memory budget and the deadline of the node. [`load`] and
//! [`store`] map the rows of one instance to the state of the core, and what a
//! command changes back to rows.

mod background;
mod budget;
mod cache;
mod definitions;
mod deployment;
mod guard;
mod history;
mod instance;
mod jobs;
mod logged;
mod message;
mod once;
mod places;
mod schedule;
mod shell;
mod slots;
mod turns;
mod wakes;

pub(crate) use background::Background;
pub use definitions::{
    DefinitionVersion, Definitions, LoadError, MAX_CACHED_MEMORY, MAX_DEFINITION_MEMORY,
};
pub use deployment::{
    DeployError, Deployed, DeployedDefinition, DeploymentOptions, Deployments, FileDiagnostics,
    ModelCheck, ModelFile, NewDeployment, UncheckedExpressions, check_model,
};
pub use guard::Guard;
#[doc(hidden)]
pub use history::keep_stored;
#[doc(hidden)]
pub use instance::writing_memory;
pub use instance::{
    Damage, LockedInstance, RuntimeError, ToCancel, load, load_to_cancel, lock, store,
};
pub use jobs::JobOptions;
pub(crate) use jobs::{Executor, KINDS};
pub(crate) use logged::Logged;
pub use message::Message;
pub(crate) use once::Record;
pub use once::{Once, RequestKey, StoredAnswer};
pub(crate) use places::Places;
#[doc(hidden)]
pub use shell::Waited;
pub use shell::{CommandError, CommandOptions, CommandOptionsError, Commands, Completed};
pub use slots::ComputingSlots;
pub(crate) use wakes::Woken;
