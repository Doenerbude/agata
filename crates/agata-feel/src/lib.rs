//! FEEL, the expression language of DMN 1.3, for Agata (ENG-12, DMN-2).
//!
//! The crate is pure: no I/O, no system clock (ADR-0012, ADR-0033). It
//! accepts untrusted expressions; [`Limits`] bound the work and memory they
//! can use (ADR-0037).
//!
//! [`compile`] reports mistakes with their position. [`Expr::evaluate`]
//! follows the specification: a type error yields `null` plus a
//! [`Warning`]. Only an exceeded limit is an `Err` (ADR-0036).
//!
//! ```
//! use agata_feel::{Context, DefaultZone, EvalContext, Limits, Names, Now, Value, compile};
//!
//! let limits = Limits::default();
//! let expr = compile("amount > 1000 and not(approved)", &Names::default(), &limits).unwrap();
//! let variables = Context::new([
//!     ("amount".into(), Value::from(1500)),
//!     ("approved".into(), Value::from(false)),
//! ]);
//! // What `now()` and `today()` see: the caller reads the clock.
//! let zone: DefaultZone = "Z".parse().unwrap();
//! let now = Now::new(1_700_000_000, 0, &zone).unwrap();
//! let result = expr
//!     .evaluate(&EvalContext { variables: &variables, limits: &limits, now: &now })
//!     .unwrap();
//! assert_eq!(result.value, Value::from(true));
//! assert!(result.warnings.is_empty());
//! ```

#![forbid(unsafe_code)]

mod ast;
mod builtins;
mod eval;
pub mod juel;
mod lexer;
mod limits;
mod loops;
mod names;
mod number;
mod parser;
mod quote;
mod steps;
mod temporal;
mod types;
mod value;

pub use eval::{EvalContext, Evaluated, Expr, MAX_WARNINGS, Variables, Warning, WarningKind};
pub use limits::{LimitExceeded, Limits};
pub use names::Names;
pub use number::Number;
pub use parser::{CompileError, CompileErrorKind, compile, compile_within};
pub use steps::StepBudget;
pub use temporal::{
    Date, DateTime, DaysTimeDuration, DefaultZone, Now, TemporalError, Time, YearsMonthsDuration,
};
pub use value::{Bound, Context, List, Range, Value};
