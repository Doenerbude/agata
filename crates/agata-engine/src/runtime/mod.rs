//! Running commands against the database (ADR-0064).
//!
//! So far, this deploys models ([`Deployments`]), keeps the definitions that a
//! node uses ([`Definitions`]), and maps the rows of one instance to the state of
//! the core, and what a command changes back to rows. The shell around it, with its slots, its
//! memory budget and its deadline, comes next (M4, feature 6).

mod cache;
mod definitions;
mod deployment;
mod instance;

pub use definitions::{
    DefinitionVersion, Definitions, LoadError, MAX_CACHED_MEMORY, MAX_DEFINITION_MEMORY,
};
pub use deployment::{
    DeployError, Deployed, DeployedDefinition, DeploymentOptions, Deployments, FileDiagnostics,
    ModelFile, NewDeployment,
};
pub use instance::{
    Damage, LockedInstance, RuntimeError, ToCancel, load, load_to_cancel, lock, store,
};
