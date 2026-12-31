//! The execution core: a function from a state and a command to a new state,
//! without I/O (ADR-0012, ADR-0056).
//!
//! [`execute`] runs one [`Command`] until every path waits or has ended. It
//! returns the new state, the rows to write ([`Changes`]) and every step that
//! was taken ([`HistoryEvent`]). If anything fails, there is only an error, and
//! the instance stays as it was.
//!
//! Time and IDs come from [`Ctx`], so the same input gives the same result.

mod boundaries;
mod cancel;
mod changes;
mod definition;
mod events;
mod execute;
mod joins;
mod paths;
mod state;
mod stored;
mod tasks;
pub(crate) use tasks::JOB_PRIORITY;
mod variables;

pub use changes::{Changes, HistoryEvent, InstanceRow, RowChange, SubscriptionRow};
pub use definition::{Definition, DefinitionError};
pub(crate) use execute::cancel;
pub use execute::{
    Cause, Command, CommandLimits, Ctx, End, ExecutionError, Outcome, Start, cancel_element,
    execute,
};
pub(crate) use joins::check_joins;
pub use joins::{Stuck, StuckJoin};
pub use state::{ElementInstance, InstanceState, Kind};
pub use stored::{
    DecodeError, EncodeError, MAX_STORED_LEN, MAX_STORED_SOURCE, STORED_FORMAT, StoredDefinition,
    is_readable,
};
pub use tasks::{
    DueCycle, ExternalTaskRow, Field, Form, FormBinding, JobKind, JobRow, Repeat, UserTaskRow,
};
pub use variables::{Direction, MappingError};
