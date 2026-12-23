//! Running commands against the database (ADR-0064).
//!
//! So far, this maps the rows of one instance to the state of the core, and what
//! a command changes back to rows. The shell around it, with its slots, its
//! memory budget and its deadline, comes next (M4, feature 6).

mod instance;

pub use instance::{
    Damage, LockedInstance, RuntimeError, ToCancel, load, load_to_cancel, lock, store,
};
