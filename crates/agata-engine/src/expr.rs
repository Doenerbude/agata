//! The expressions of a process model, compiled (ENG-12, ADR-0022 point 3).
//!
//! [`compile_expressions`] turns the expression table of a
//! [`CompiledProcess`] into a parallel table and reports every mistake in it
//! (DEP-3, ADR-0036). The result evaluates gateway conditions, which are
//! strict: nothing but `true` and `false` is accepted. It also evaluates the
//! sources of mappings, which take any value, and typed targets (identifiers,
//! priority, dates), which convert the result or fail.
//!
//! JUEL is translated to FEEL (ADR-0039) and follows the same rules for its
//! results, but `null` behaves as in Camunda 7 and every other operation
//! without a result is an error (ADR-0053).

use std::collections::{BTreeMap, HashMap};

use agata_feel::{
    CompileError, CompileErrorKind, Context, DateTime, DefaultZone, EvalContext, Evaluated, Expr,
    LimitExceeded, Limits, MAX_WARNINGS, Names, Now, StepBudget, TemporalError, Value, Variables,
    Warning, WarningKind, juel,
};
use agata_model::diagnostics::quote;
use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::identifier::{self, IdentifierError};
use agata_model::model::{
    Behavior, MAX_MESSAGE_NAME, MapKey, MappingValue, RepeatingTimerDef, TimerDef,
};
use agata_model::{Code, CompiledProcess, Diagnostic, Severity};
use jiff::Timestamp;

use crate::Clock;
pub use crate::cron::CronError;
use crate::cycle::Cycle;
pub use crate::cycle::CycleError;
use crate::due_date;
use crate::retry::{RetryCycle, RetryCycleError};

/// How to compile and evaluate the expressions of a process.
///
/// The caps apply to one process, or to all processes that are given to
/// [`compile_processes`] together, such as those of one document.
#[derive(Debug, Clone)]
pub struct ExprOptions {
    /// Limits for each FEEL expression (ADR-0037).
    pub limits: Limits,
    /// Total length in bytes of the FEEL and JUEL sources of the process and
    /// of the FEEL texts made from JUEL. When it is reached, `feel-limit` is
    /// reported and nothing more is compiled.
    pub max_total_source: usize,
    /// Work to resolve names while compiling, for all of these expressions
    /// together, counted like [`Limits::max_name_work`]; 64 MiB by default.
    /// Behind it, nothing more is compiled either.
    pub max_total_name_work: u64,
    /// Errors and warnings reported before `too-many-diagnostics`. If there
    /// are more, errors are kept before warnings.
    pub max_diagnostics: usize,
    /// The zone of `now()` and `today()`, and of dates without an offset or
    /// zone; UTC by default (ADR-0042).
    pub default_zone: DefaultZone,
    /// Longest identifier in bytes; by default as long as the parser allows
    /// for a literal.
    pub max_identifier_len: usize,
    /// Most entries of an identifier list; by default as many as the parser
    /// allows for a literal one.
    pub max_list_items: usize,
    /// Largest value that is stored in a variable, counted like
    /// [`Limits::max_value_weight`] with numbers written out; 16 MiB by
    /// default (ADR-0048). Shared parts count every time.
    /// The keys of one map are not longer than this together either.
    pub max_variable_size: usize,
    /// Whether JUEL without a safe translation to FEEL is an error instead of
    /// a warning; off by default (ADR-0039).
    pub strict_expressions: bool,
    /// Evaluation steps of all expressions of one command together, see
    /// [`Evaluation`]; 5,000,000 by default (ADR-0059). The cycles of all boundary events
    /// of a deployment may use as many when they are checked.
    pub max_command_steps: u64,
}

impl Default for ExprOptions {
    fn default() -> Self {
        let model = agata_model::Limits::default();
        Self {
            limits: Limits::default(),
            max_total_source: 1024 * 1024,
            max_total_name_work: 64 * 1024 * 1024,
            max_diagnostics: 200,
            default_zone: DefaultZone::default(),
            max_identifier_len: model.max_name_len,
            max_list_items: model.max_list_items,
            max_variable_size: 16 * 1024 * 1024,
            strict_expressions: false,
            max_command_steps: 5_000_000,
        }
    }
}

/// The longest evaluated name of a task in bytes. A longer one is cut (ADR-0073).
pub const MAX_NAME_LEN: usize = 1024;

/// What looking for the first time of a cycle takes from [`Evaluation::budget`]. The check of
/// all boundary events of a deployment has its own budget, see [`CompileBudget`]. A cron
/// expression that comes rarely needs many looks at the calendar. 1,000 processes, as many as
/// a deployment has, get along with the default budget.
const CYCLE_STEPS: u64 = 2_000;

/// The names of all tasks of a command have their own steps: this part of
/// [`ExprOptions::max_command_steps`], in addition to it (ADR-0073).
const NAME_STEPS_PART: u64 = 10;

/// The compiled form of one expression, to inspect or show it. To evaluate it,
/// use the functions of [`CompiledExpressions`]: an [`Expr`] that is evaluated
/// directly has its own step limit, but takes nothing from an [`Evaluation`].
#[derive(Debug, Clone)]
pub enum CompiledExpression {
    /// A constant string. Also the name of a user task that looks like an expression but
    /// is none, so that it is only text (ADR-0073).
    Literal(String),
    Feel(Expr),
    /// JUEL as FEEL (ADR-0039).
    Juel {
        /// For people, such as in a migration report, and to store the
        /// translation (ADR-0063). It contains strings of the model, so escape
        /// it where it is shown.
        feel: String,
        expr: juel::Expr,
    },
    /// JUEL without a safe translation; `juel-untranslatable` was reported.
    NotTranslated,
    /// FEEL or JUEL that was not checked, because
    /// [`ExprOptions::max_total_source`] was reached.
    Skipped,
    /// An expression with a mistake; [`compile_expressions`] reported it.
    Failed,
}

/// How a warning begins if a name is no expression (ADR-0073).
const NAME_STAYS: &str = "the name of the task stays as it is written";

/// What to write instead of a method call in a timer (ADR-0085 point 4).
const TIMER_PROPOSAL: &str =
    "write a duration such as P1D, or a FEEL expression, which begins with '='";

/// The same for the name of a message.
const MESSAGE_PROPOSAL: &str = "write a text, or a FEEL expression, which begins with '='";

/// One entry per [`CompiledProcess::expressions`], indexed by [`ExprId`].
#[derive(Debug, Clone)]
pub struct CompiledExpressions {
    entries: Vec<CompiledExpression>,
    limits: Limits,
    default_zone: DefaultZone,
    max_identifier_len: usize,
    max_list_items: usize,
    max_variable_size: usize,
}

/// About how many bytes a block of `bytes` takes on the heap, with the
/// bookkeeping of a common allocator on 64-bit systems.
pub(crate) fn heap_block(bytes: usize) -> usize {
    if bytes == 0 {
        return 0;
    }
    bytes.saturating_add(8).next_multiple_of(16).max(32)
}

/// What the evaluations of one command share: the clock and the steps that they
/// may take together (ADR-0059). Create one per command.
///
/// Converting a text to an identifier, a priority, a date or a key takes one
/// step per 64 bytes. A literal takes no other steps.
pub struct Evaluation<'a> {
    pub clock: &'a dyn Clock,
    pub budget: StepBudget,
    /// Only for [`CompiledExpressions::name`]. A name must not stop a process, so it
    /// takes nothing from the steps that the process needs (ADR-0073).
    pub names: StepBudget,
}

impl<'a> Evaluation<'a> {
    /// With a budget of [`ExprOptions::max_command_steps`], and a tenth of it for names.
    pub fn new(clock: &'a dyn Clock, options: &ExprOptions) -> Self {
        Self {
            clock,
            budget: StepBudget::new(options.max_command_steps),
            names: StepBudget::new(options.max_command_steps / NAME_STEPS_PART),
        }
    }
}

/// The result of a typed target.
#[derive(Debug, Clone, PartialEq)]
pub struct Typed<T> {
    pub value: T,
    /// Kept also on success, as for a [`Condition`].
    pub warnings: Vec<Warning>,
}

/// When the timer of a start event or a boundary event fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerTimes {
    /// `None` if a cycle is over before it has begun.
    pub first: Option<Timestamp>,
    /// The text of a `timeCycle`, which counts from the time of the evaluation.
    pub cycle: Option<String>,
}

/// The result of a gateway condition.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub holds: bool,
    /// Kept also on success: with `order.totl = 1`, a warning is the only sign
    /// of the mistake (ADR-0060).
    pub warnings: Vec<Warning>,
}

/// Why an expression has no usable result.
///
/// The `Display` messages contain neither values nor expression text.
/// The warnings contain names from the expression. For JUEL, their spans are
/// in the FEEL text, see [`CompiledExpression::Juel`].
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum ExprError {
    /// The result has a type that is not accepted here.
    #[error("expected a {expected}, but got {found}")]
    WrongType {
        /// FEEL type names.
        expected: &'static str,
        found: &'static str,
        /// Why parts of the expression became `null`.
        warnings: Vec<Warning>,
    },
    /// The result, or an entry of it, is not an identifier.
    #[error("{problem}")]
    Identifier {
        problem: IdentifierError,
        warnings: Vec<Warning>,
    },
    /// The entries of a field are more than the limit.
    #[error("the list has more than {max} entries")]
    TooManyEntries { max: usize, warnings: Vec<Warning> },
    /// The keys of a map are longer than [`ExprOptions::max_variable_size`]
    /// together.
    #[error("the keys of the map are longer than {max} bytes in total")]
    KeysTooLarge { max: usize, warnings: Vec<Warning> },
    /// Two keys of a map are the same.
    #[error("the map has the same key twice")]
    DuplicateKey { warnings: Vec<Warning> },
    /// A number or text that is not a priority.
    #[error("the priority is not a whole number from {} to {}", i32::MIN, i32::MAX)]
    InvalidPriority { warnings: Vec<Warning> },
    /// A number or text that is not a version.
    #[error("the version is not a whole number from 1 to {}", i32::MAX)]
    InvalidVersion { warnings: Vec<Warning> },
    /// A text or date that names no instant Agata can store.
    #[error("{problem}")]
    InvalidDate {
        problem: TemporalError,
        warnings: Vec<Warning>,
    },
    /// A text that is not a [`RetryCycle`].
    #[error("the retry cycle is not valid: {problem}")]
    InvalidRetryCycle {
        problem: RetryCycleError,
        warnings: Vec<Warning>,
    },
    /// A text that says no repetitions of a timer.
    #[error("{problem}")]
    InvalidCycle {
        problem: Box<CycleError>,
        warnings: Vec<Warning>,
    },
    /// JUEL without a translation to FEEL (ADR-0039).
    #[error("the JUEL expression has no translation to FEEL")]
    NotTranslated,
    /// [`ExprOptions::max_total_source`] was reached before the expression.
    #[error("the expression was not compiled, because the expressions are too long in total")]
    Skipped,
    /// A condition, an expression from JUEL or a field that is `null` reads a
    /// variable that does not exist (ADR-0053, ADR-0060, ADR-0061). Holds the
    /// warning about the first one; the other warnings of the evaluation are not
    /// kept.
    #[error("the expression reads a variable that does not exist")]
    UnknownVariable(Box<Warning>),
    /// An operation of a JUEL expression has no result (ADR-0053). The other
    /// warnings of the evaluation are not kept.
    #[error("an operation of the JUEL expression has no result")]
    Failed(Box<Warning>),
    /// [`compile_expressions`] reported a mistake in the expression.
    #[error("the expression has a mistake and was not compiled")]
    NotCompiled,
    /// One of the [`Limits`] (ADR-0037) or the budget of the command (ADR-0059)
    /// was exceeded.
    #[error(transparent)]
    Limit(#[from] LimitExceeded),
    /// The time of the clock cannot be expressed in the default zone. This is
    /// defensive: no `Timestamp` of a [`Clock`] is known to cause it.
    #[error("the current time is out of range")]
    Clock(#[source] TemporalError),
    /// The ID belongs to another process.
    #[error("the process has no expression number {}", .0.0)]
    NoSuchExpression(ExprId),
}

/// Why the keys of a map cannot be used, and which entry is the reason.
#[derive(Debug, Clone, thiserror::Error)]
#[error("entry {} of the map: {error}", .index + 1)]
pub struct MapKeyError {
    /// The position in the entries of the map, from 0.
    pub index: usize,
    pub error: ExprError,
}

impl ExprError {
    /// The warnings of the evaluation; empty if it did not get that far.
    pub fn warnings(&self) -> &[Warning] {
        match self {
            Self::WrongType { warnings, .. }
            | Self::Identifier { warnings, .. }
            | Self::TooManyEntries { warnings, .. }
            | Self::KeysTooLarge { warnings, .. }
            | Self::DuplicateKey { warnings }
            | Self::InvalidPriority { warnings }
            | Self::InvalidVersion { warnings }
            | Self::InvalidDate { warnings, .. }
            | Self::InvalidCycle { warnings, .. } => warnings,
            Self::UnknownVariable(warning) | Self::Failed(warning) => std::slice::from_ref(warning),
            _ => &[],
        }
    }
}

impl CompiledExpressions {
    /// The entry for `id`, or `None` if `id` is out of range.
    pub fn get(&self, id: ExprId) -> Option<&CompiledExpression> {
        self.entries.get(id.0 as usize)
    }

    /// All entries, in the order of their [`ExprId`].
    pub fn iter(&self) -> impl Iterator<Item = &CompiledExpression> {
        self.entries.iter()
    }

    /// Whether [`compile_expressions`] has found that this name is only text.
    pub(crate) fn is_text(&self, id: ExprId) -> bool {
        matches!(self.get(id), Some(CompiledExpression::Literal(_)))
    }

    /// Forgets the text of an expression that nothing uses.
    pub(crate) fn clear(&mut self, id: ExprId) {
        if let Some(entry) = self.entries.get_mut(id.0 as usize) {
            *entry = CompiledExpression::Literal(String::new());
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// About how many bytes the entries have on the heap.
    pub(crate) fn heap_size(&self) -> usize {
        let of_entry = |entry: &CompiledExpression| match entry {
            CompiledExpression::Literal(text) => heap_block(text.len()),
            CompiledExpression::Feel(expr) => expr.heap_size(),
            CompiledExpression::Juel { feel, expr } => heap_block(feel.len()) + expr.heap_size(),
            CompiledExpression::NotTranslated
            | CompiledExpression::Skipped
            | CompiledExpression::Failed => 0,
        };
        heap_block(size_of_val(self.entries.as_slice()))
            + self.entries.iter().map(of_entry).sum::<usize>()
    }

    /// Evaluates a gateway condition (ADR-0036 point 3).
    ///
    /// # Errors
    ///
    /// [`ExprError::UnknownVariable`] if it reads one, whatever the result.
    /// Names that may be a missing key are not found, see
    /// [`Evaluated::unknown_variable`]. [`ExprError::WrongType`] for any other
    /// result but `true` and `false`; the other variants if there is no result
    /// at all.
    pub fn condition(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Condition, ExprError> {
        let Evaluated {
            value,
            warnings,
            unknown_variable,
        } = self.evaluate(id, variables, evaluation)?;
        if let Some(warning) = unknown_variable {
            return Err(ExprError::UnknownVariable(Box::new(warning)));
        }
        match value {
            Value::Boolean(holds) => Ok(Condition { holds, warnings }),
            other => Err(wrong_type("boolean", &other, warnings)),
        }
    }

    /// Evaluates the source of an input or output mapping (ENG-13). Any
    /// result is accepted, also `null`, and its warnings are kept.
    /// [`VariableValue::from_value`](crate::variable::VariableValue::from_value)
    /// turns it into a variable.
    ///
    /// # Errors
    ///
    /// Only if there is no result at all.
    pub fn value(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Evaluated, ExprError> {
        self.evaluate(id, variables, evaluation)
    }

    /// Evaluates an identifier that is required, such as a topic or a tenant.
    /// It passes the same rule as a literal one ([`identifier::check`]).
    /// Literals go through here too.
    ///
    /// An evaluated value is untrusted data: the rule says nothing about what
    /// it may name. The caller must authorize a tenant before any lookup.
    ///
    /// # Errors
    ///
    /// [`ExprError::WrongType`] for any result but a string,
    /// [`ExprError::Identifier`] for a string that breaks the rule; the other
    /// variants if there is no result at all.
    pub fn identifier(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<String>, ExprError> {
        let evaluated = self.evaluate(id, variables, evaluation)?;
        self.to_identifier(evaluated, &mut evaluation.budget)
    }

    /// An [`identifier`](Self::identifier) that may be missing: an assignee, a
    /// form key or a form reference. `null` is `None` (ADR-0061).
    ///
    /// # Errors
    ///
    /// As [`identifier`](Self::identifier). For `null`,
    /// [`ExprError::UnknownVariable`] if the expression reads one, and
    /// [`ExprError::WrongType`] if there is any other warning. In JUEL, a
    /// missing key or position is no error: the result is `None` with its
    /// warnings.
    pub fn optional_identifier(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Option<String>>, ExprError> {
        let evaluated = self.evaluate(id, variables, evaluation)?;
        unless_null(evaluated, self.missing_key(id), |evaluated| {
            self.to_identifier(evaluated, &mut evaluation.budget)
        })
    }

    /// Evaluates the name of a task (ADR-0073), with the steps for names. It is for
    /// people and can have any characters. A value that is no text is written as by the
    /// function `string`, a text above [`MAX_NAME_LEN`] is cut and ends with `…`, and
    /// `null` or a blank text is `None`.
    ///
    /// # Errors
    ///
    /// If there is no result, or `null` with a warning as for
    /// [`optional_identifier`](Self::optional_identifier).
    pub fn name(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Option<String>>, ExprError> {
        const MARK: char = '…';
        let instant = evaluation.clock.now();
        let evaluated = self.evaluate_at(id, variables, instant, &mut evaluation.names)?;
        let mut name = unless_null(evaluated, self.missing_key(id), |evaluated| {
            let Evaluated {
                value, warnings, ..
            } = evaluated;
            let Some((mut text, is_cut)) = value.short_text(MAX_NAME_LEN) else {
                return Err(wrong_type("string", &value, warnings));
            };
            if is_cut {
                text.truncate(text.floor_char_boundary(MAX_NAME_LEN - MARK.len_utf8()));
                text.push(MARK);
            }
            // PostgreSQL has no such character in a text.
            if text.contains('\0') {
                text = text.replace('\0', " ");
            }
            text.shrink_to_fit();
            Ok(Typed {
                value: text,
                warnings,
            })
        })?;
        name.value = name.value.filter(|text| !text.trim().is_empty());
        Ok(name)
    }

    fn to_identifier(
        &self,
        evaluated: Evaluated,
        budget: &mut StepBudget,
    ) -> Result<Typed<String>, ExprError> {
        to_identifier(evaluated, self.max_identifier_len, budget)
    }

    /// Evaluates the candidates of one field, which has one expression per
    /// entry of the model. Each may name several: a list of strings, or a
    /// string that is split at commas, as Camunda 7 does. Every entry passes
    /// the rule of [`identifier`](Self::identifier), and all of them share
    /// [`ExprOptions::max_list_items`]. An empty list names nobody. The clock
    /// is read once.
    ///
    /// The limits are per field: at most `max_list_items` expressions, at most
    /// `max_list_items * (max_identifier_len + 1)` bytes in one string
    /// (surrounding spaces count), and the warnings of at most one evaluation,
    /// [`MAX_WARNINGS`] and a [`WarningKind::Truncated`] one.
    ///
    /// # Errors
    ///
    /// As [`identifier`](Self::identifier), and
    /// [`ExprError::TooManyEntries`]. If a result is not accepted, the error
    /// carries the warnings of the expressions up to it; if there is no result
    /// at all, the warnings of the expressions before it are lost.
    pub fn identifier_list(
        &self,
        ids: &[ExprId],
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Vec<String>>, ExprError> {
        let max = self.max_list_items;
        let mut warnings = FieldWarnings::default();
        if ids.len() > max {
            return Err(EntryError::TooMany.into_error(max, warnings.finish()));
        }
        let instant = evaluation.clock.now();
        let mut entries = Vec::new();
        for &id in ids {
            let evaluated = self.evaluate_at(id, variables, instant, &mut evaluation.budget)?;
            warnings.extend(evaluated.warnings);
            if let Err(problem) =
                self.add_entries(&evaluated.value, &mut evaluation.budget, &mut entries)
            {
                return Err(problem.into_error(max, warnings.finish()));
            }
        }
        Ok(Typed {
            value: entries,
            warnings: warnings.finish(),
        })
    }

    /// Appends the identifiers that `value` names to `entries`, which never
    /// gets longer than `max_list_items`.
    fn add_entries(
        &self,
        value: &Value,
        budget: &mut StepBudget,
        entries: &mut Vec<String>,
    ) -> Result<(), EntryError> {
        let mut add = |text: &str| {
            if entries.len() >= self.max_list_items {
                return Err(EntryError::TooMany);
            }
            let checked =
                identifier::check(text, self.max_identifier_len).map_err(EntryError::Identifier)?;
            entries.push(checked.to_owned());
            Ok(())
        };
        match value {
            Value::String(text) => {
                let max_bytes = self
                    .max_list_items
                    .saturating_mul(self.max_identifier_len.saturating_add(1));
                if text.len() > max_bytes {
                    return Err(EntryError::TooMany);
                }
                budget.pay_text(text).map_err(EntryError::Limit)?;
                // Lazy: an error from `add` ends the splitting.
                let mut parts = text
                    .split(',')
                    .filter(|part| !part.trim().is_empty())
                    .peekable();
                if parts.peek().is_none() {
                    return Err(EntryError::Identifier(IdentifierError::Empty));
                }
                parts.try_for_each(add)
            }
            Value::List(list) => list.items().iter().try_for_each(|item| match item {
                Value::String(text) => {
                    budget.pay_text(text).map_err(EntryError::Limit)?;
                    add(text)
                }
                other => Err(EntryError::WrongType(other.type_name())),
            }),
            other => Err(EntryError::WrongType(other.type_name())),
        }
    }

    /// Evaluates the keys of one map of a mapping (ENG-13), in the order of its
    /// `entries`. An evaluated key passes the same rule as a literal one
    /// ([`identifier::check_exact`]): white space around it stays, as in
    /// Camunda 7. The clock is read once.
    ///
    /// Camunda 7 keeps a number as a key of its own type, and silently drops an
    /// entry if its key becomes equal to another one. Both are errors here.
    ///
    /// The keys share the budget of the command. Each is at most
    /// `max_identifier_len` bytes long, and all of them together
    /// [`ExprOptions::max_variable_size`], literal ones included. The warnings
    /// are limited to those of one evaluation.
    ///
    /// # Errors
    ///
    /// As [`identifier`](Self::identifier), and [`ExprError::KeysTooLarge`] and
    /// [`ExprError::DuplicateKey`]. The first error ends the evaluation. If a
    /// result is not accepted, the error carries the warnings of the keys up to
    /// it; if there is no result at all, the warnings of the keys before it are
    /// lost.
    pub fn map_keys(
        &self,
        entries: &[(MapKey, MappingValue)],
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Vec<String>>, MapKeyError> {
        let instant = evaluation.clock.now();
        let mut warnings = FieldWarnings::default();
        // Each key with its position.
        let mut seen = HashMap::new();
        let mut bytes_left = self.max_variable_size;
        for (index, (key, _)) in entries.iter().enumerate() {
            self.map_key(
                key,
                variables,
                instant,
                &mut evaluation.budget,
                &mut warnings,
            )
            .and_then(|key| {
                let mut warnings = || std::mem::take(&mut warnings).finish();
                let max = self.max_variable_size;
                match bytes_left.checked_sub(key.len()) {
                    Some(left) => bytes_left = left,
                    None => {
                        let warnings = warnings();
                        return Err(ExprError::KeysTooLarge { max, warnings });
                    }
                }
                match seen.insert(key, index) {
                    None => Ok(()),
                    Some(_) => Err(ExprError::DuplicateKey {
                        warnings: warnings(),
                    }),
                }
            })
            .map_err(|error| MapKeyError { index, error })?;
        }
        let mut keys = vec![String::new(); seen.len()];
        for (key, index) in seen {
            keys[index] = key;
        }
        Ok(Typed {
            value: keys,
            warnings: warnings.finish(),
        })
    }

    /// One key of a map. Its warnings are added to `warnings`, or all of them
    /// are moved to the error.
    fn map_key(
        &self,
        key: &MapKey,
        variables: &dyn Variables,
        instant: Timestamp,
        budget: &mut StepBudget,
        warnings: &mut FieldWarnings,
    ) -> Result<String, ExprError> {
        let value;
        let text: &str = match key {
            MapKey::Literal(text) => text,
            MapKey::Expr(id) => {
                let evaluated = self.evaluate_at(*id, variables, instant, budget)?;
                warnings.extend(evaluated.warnings);
                value = evaluated.value;
                match &value {
                    Value::String(text) => text,
                    other => {
                        let warnings = std::mem::take(warnings).finish();
                        return Err(wrong_type("string", other, warnings));
                    }
                }
            }
        };
        match identifier::check_exact(text, self.max_identifier_len) {
            Ok(()) => {
                budget.pay_text(text)?;
                Ok(text.to_owned())
            }
            Err(problem) => Err(ExprError::Identifier {
                problem,
                warnings: std::mem::take(warnings).finish(),
            }),
        }
    }

    /// Evaluates a priority: a whole number, or a text of one, that fits the
    /// `integer` columns of the database. `null` is `None` (ADR-0061).
    ///
    /// # Errors
    ///
    /// [`ExprError::WrongType`] for any other result but a number and a string,
    /// [`ExprError::InvalidPriority`] for one that is no such number; the
    /// other variants if there is no result at all. `null` with a warning is an
    /// error as for [`optional_identifier`](Self::optional_identifier).
    pub fn priority(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Option<i32>>, ExprError> {
        let evaluated = self.evaluate(id, variables, evaluation)?;
        unless_null(
            evaluated,
            self.missing_key(id),
            |evaluated| match whole_number(evaluated, &mut evaluation.budget)? {
                (Some(value), warnings) => Ok(Typed { value, warnings }),
                (None, warnings) => Err(ExprError::InvalidPriority { warnings }),
            },
        )
    }

    /// Evaluates the version of a form: like a [`priority`](Self::priority), but
    /// from 1 on and never `null`.
    ///
    /// # Errors
    ///
    /// [`ExprError::WrongType`] for any result but a number and a string,
    /// [`ExprError::InvalidVersion`] for one that is no such number; the other
    /// variants if there is no result at all.
    pub fn version(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<i32>, ExprError> {
        let evaluated = self.evaluate(id, variables, evaluation)?;
        match whole_number(evaluated, &mut evaluation.budget)? {
            (Some(value), warnings) if value >= 1 => Ok(Typed { value, warnings }),
            (_, warnings) => Err(ExprError::InvalidVersion { warnings }),
        }
    }

    /// Evaluates a due or follow-up date: a date and time, a date, or their
    /// ISO 8601 text. A date is its midnight, and a value without an offset
    /// or zone is in the default zone (ADR-0042). `null` is `None` (ADR-0061).
    ///
    /// Only here, the text can also be a duration such as `P3D`, which counts from
    /// the time of the clock on the calendar of the default zone, have an offset such
    /// as `+0100` or `+01`, or a time without seconds (ADR-0047 point 6).
    ///
    /// # Errors
    ///
    /// [`ExprError::WrongType`] for a result of another type,
    /// [`ExprError::InvalidDate`] for a text that is no date, or a date before
    /// year 1 (UTC) or after [`Timestamp::MAX`]; the other variants if there
    /// is no result at all. `null` with a warning is an error as for
    /// [`optional_identifier`](Self::optional_identifier).
    pub fn timestamp(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Option<Timestamp>>, ExprError> {
        let instant = evaluation.clock.now();
        let budget = &mut evaluation.budget;
        let evaluated = self.evaluate_at(id, variables, instant, budget)?;
        unless_null(evaluated, self.missing_key(id), |evaluated| {
            self.to_timestamp(evaluated, instant, budget)
        })
    }

    /// Evaluates the name of a message (ADR-0078), which is an identifier of at most
    /// [`MAX_MESSAGE_NAME`] bytes.
    ///
    /// # Errors
    ///
    /// As for [`identifier`](Self::identifier); [`ExprError::UnknownVariable`] if the result
    /// is `null` because a variable does not exist.
    pub fn message_name(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<String>, ExprError> {
        let mut evaluated = self.evaluate(id, variables, evaluation)?;
        if let (Value::Null, Some(warning)) = (&evaluated.value, evaluated.unknown_variable.take())
        {
            return Err(ExprError::UnknownVariable(Box::new(warning)));
        }
        let max = MAX_MESSAGE_NAME.min(self.max_identifier_len);
        to_identifier(evaluated, max, &mut evaluation.budget)
    }

    /// Evaluates when a timer fires, which can be in the past (ADR-0077 point 3).
    ///
    /// A date and time is one in both kinds of timers. A text has the forms of
    /// [`timestamp`](Self::timestamp), but only a duration is one in a `timeDuration`.
    /// Only there, the result can be a duration of FEEL.
    ///
    /// # Errors
    ///
    /// As for [`timestamp`](Self::timestamp). `null` is an error, too: nothing would
    /// ever fire.
    pub fn timer(
        &self,
        timer: &TimerDef,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Timestamp>, ExprError> {
        let instant = evaluation.clock.now();
        let budget = &mut evaluation.budget;
        let mut evaluated = self.evaluate_at(timer.expression(), variables, instant, budget)?;
        if let (Value::Null, Some(warning)) = (&evaluated.value, evaluated.unknown_variable.take())
        {
            return Err(ExprError::UnknownVariable(Box::new(warning)));
        }
        let date_time = match (&evaluated.value, timer) {
            (Value::String(text), TimerDef::Duration(_)) => {
                budget.pay_text(text)?;
                due_date::read_duration(text, &self.now(instant)?)
            }
            (
                duration @ (Value::DaysTimeDuration(_) | Value::YearsMonthsDuration(_)),
                TimerDef::Duration(_),
            ) => {
                let end = self.now(instant)?.after(duration);
                end.ok_or(TemporalError::OutOfRange)
            }
            (Value::DateTime(_) | Value::Date(_), _) | (_, TimerDef::Date(_)) => {
                return self.to_timestamp(evaluated, instant, budget);
            }
            (other, TimerDef::Duration(_)) => {
                return Err(wrong_type("duration", other, evaluated.warnings));
            }
        };
        self.to_instant(date_time, evaluated.warnings)
    }

    /// Evaluates when a timer starts a process (ADR-0077 point 8). There is no instance
    /// yet, so the expression sees no variables.
    ///
    /// # Errors
    ///
    /// As for [`timer`](Self::timer), and [`ExprError::InvalidCycle`] for a text that is no
    /// cycle and no cron expression, or for cron that never comes.
    pub fn start_timer(
        &self,
        timer: &RepeatingTimerDef,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<TimerTimes>, ExprError> {
        self.repeating_timer(timer, &Context::new([]), evaluation, true)
    }

    /// Evaluates when a boundary event fires. What a literal cycle should say in another
    /// way is no warning here: the deployment has warned.
    ///
    /// # Errors
    ///
    /// As for [`start_timer`](Self::start_timer).
    pub fn boundary_timer(
        &self,
        timer: &RepeatingTimerDef,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<TimerTimes>, ExprError> {
        let text = self.get(timer.expression());
        let is_literal = matches!(text, Some(CompiledExpression::Literal(_)));
        self.repeating_timer(timer, variables, evaluation, !is_literal)
    }

    fn repeating_timer(
        &self,
        timer: &RepeatingTimerDef,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
        warns: bool,
    ) -> Result<Typed<TimerTimes>, ExprError> {
        let once = match timer {
            RepeatingTimerDef::Date(time) => TimerDef::Date(*time),
            RepeatingTimerDef::Duration(time) => TimerDef::Duration(*time),
            RepeatingTimerDef::Cycle(time) => {
                return self.cycle(*time, variables, evaluation, warns);
            }
        };
        let Typed { value, warnings } = self.timer(&once, variables, evaluation)?;
        let value = TimerTimes {
            first: Some(value),
            cycle: None,
        };
        Ok(Typed { value, warnings })
    }

    fn cycle(
        &self,
        time: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
        warns: bool,
    ) -> Result<Typed<TimerTimes>, ExprError> {
        let instant = evaluation.clock.now();
        let budget = &mut evaluation.budget;
        let Evaluated {
            value,
            mut warnings,
            unknown_variable,
        } = self.evaluate_at(time, variables, instant, budget)?;
        let text = match (&value, unknown_variable) {
            (Value::String(text), _) => text.trim(),
            (Value::Null, Some(warning)) => {
                return Err(ExprError::UnknownVariable(Box::new(warning)));
            }
            (other, _) => return Err(wrong_type("string", other, warnings)),
        };
        budget.pay_text(text)?;
        budget.pay(CYCLE_STEPS)?;
        let times = Cycle::read(text, instant, &self.default_zone)
            .and_then(|cycle| Ok((cycle.first(instant)?, cycle)));
        let (first, cycle) = match times {
            Ok(times) => times,
            Err(problem) => {
                let problem = Box::new(problem);
                return Err(ExprError::InvalidCycle { problem, warnings });
            }
        };
        if warns {
            warnings.extend(cycle.warnings().map(|warning| Warning {
                kind: WarningKind::NoResult,
                span: 0..0,
                message: warning.to_owned(),
            }));
        }
        let cycle = Some(text.to_owned());
        let value = TimerTimes { first, cycle };
        Ok(Typed { value, warnings })
    }

    /// Evaluates the retry cycle of a job (ADR-0066). `null` is `None` (ADR-0061).
    /// What [`RetryCycle::changes`] has for the result of an expression is a
    /// warning; the deployment warns of a literal.
    ///
    /// # Errors
    ///
    /// [`ExprError::WrongType`] for any other result but a string,
    /// [`ExprError::InvalidRetryCycle`] for a string that is none; the other variants
    /// if there is no result at all. `null` with a warning is an error, also for a
    /// missing key in JUEL.
    pub fn retry_cycle(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Typed<Option<RetryCycle>>, ExprError> {
        let is_literal = matches!(self.get(id), Some(CompiledExpression::Literal(_)));
        let evaluated = self.evaluate(id, variables, evaluation)?;
        unless_null(evaluated, MissingKey::Error, |evaluated| {
            let Evaluated {
                value,
                mut warnings,
                ..
            } = evaluated;
            let Value::String(text) = &value else {
                return Err(wrong_type("string", &value, warnings));
            };
            evaluation.budget.pay_text(text)?;
            match text.parse::<RetryCycle>() {
                Ok(value) => {
                    if !is_literal {
                        warnings.extend(value.changes().map(|change| Warning {
                            kind: WarningKind::NoResult,
                            span: 0..0,
                            message: format!("failedJobRetryTimeCycle: {change}"),
                        }));
                    }
                    Ok(Typed { value, warnings })
                }
                Err(problem) => Err(ExprError::InvalidRetryCycle { problem, warnings }),
            }
        })
    }

    fn to_timestamp(
        &self,
        Evaluated {
            value, warnings, ..
        }: Evaluated,
        instant: Timestamp,
        budget: &mut StepBudget,
    ) -> Result<Typed<Timestamp>, ExprError> {
        let date_time = match &value {
            Value::DateTime(date_time) => Ok(date_time.clone()),
            Value::Date(date) => Ok(date.midnight()),
            Value::String(text) => {
                budget.pay_text(text)?;
                due_date::read(text, &self.now(instant)?)
            }
            other => return Err(wrong_type("date and time", other, warnings)),
        };
        self.to_instant(date_time, warnings)
    }

    fn to_instant(
        &self,
        date_time: Result<DateTime, TemporalError>,
        warnings: Vec<Warning>,
    ) -> Result<Typed<Timestamp>, ExprError> {
        let timestamp = date_time.and_then(|date_time| {
            date_time
                .unix_time(&self.default_zone)
                .and_then(|(seconds, nanos)| Timestamp::new(seconds, nanos).ok())
                .filter(|timestamp| *timestamp >= YEAR_ONE)
                .ok_or(TemporalError::OutOfRange)
        });
        match timestamp {
            Ok(value) => Ok(Typed { value, warnings }),
            Err(problem) => Err(ExprError::InvalidDate { problem, warnings }),
        }
    }

    /// What a missing key means in a task field with the expression `id`.
    fn missing_key(&self, id: ExprId) -> MissingKey {
        match self.get(id) {
            Some(CompiledExpression::Juel { .. }) => MissingKey::NotSet,
            _ => MissingKey::Error,
        }
    }

    /// Evaluates `id`. The clock is read once, so `now()` cannot change
    /// during the evaluation.
    fn evaluate(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        evaluation: &mut Evaluation<'_>,
    ) -> Result<Evaluated, ExprError> {
        self.evaluate_at(
            id,
            variables,
            evaluation.clock.now(),
            &mut evaluation.budget,
        )
    }

    fn evaluate_at(
        &self,
        id: ExprId,
        variables: &dyn Variables,
        instant: Timestamp,
        budget: &mut StepBudget,
    ) -> Result<Evaluated, ExprError> {
        match self.get(id).ok_or(ExprError::NoSuchExpression(id))? {
            CompiledExpression::Literal(text) => Ok(Evaluated {
                value: Value::from(text.as_str()),
                warnings: Vec::new(),
                unknown_variable: None,
            }),
            CompiledExpression::Feel(expr) => {
                let now = self.now(instant)?;
                Ok(expr.evaluate_within(&self.context(variables, &now), budget)?)
            }
            CompiledExpression::Juel { expr, .. } => {
                let now = self.now(instant)?;
                let cx = self.context(variables, &now);
                let result = expr.evaluate_within(&cx, budget);
                result.map_err(|error| match error {
                    juel::EvalError::Limit(limit) => ExprError::Limit(limit),
                    juel::EvalError::Failed(warning) => match warning.kind {
                        WarningKind::UnknownVariable => ExprError::UnknownVariable(warning),
                        _ => ExprError::Failed(warning),
                    },
                })
            }
            CompiledExpression::NotTranslated => Err(ExprError::NotTranslated),
            CompiledExpression::Skipped => Err(ExprError::Skipped),
            CompiledExpression::Failed => Err(ExprError::NotCompiled),
        }
    }

    fn now(&self, instant: Timestamp) -> Result<Now, ExprError> {
        Now::new(
            instant.as_second(),
            instant.subsec_nanosecond(),
            &self.default_zone,
        )
        .map_err(ExprError::Clock)
    }

    fn context<'a>(&'a self, variables: &'a dyn Variables, now: &'a Now) -> EvalContext<'a> {
        EvalContext {
            variables,
            limits: &self.limits,
            now,
        }
    }
}

/// 0001-01-01T00:00:00Z, the earliest date that is accepted (ADR-0047).
const YEAR_ONE: Timestamp = Timestamp::constant(-62_135_596_800, 0);

/// The warnings of several evaluations, limited like those of one.
#[derive(Default)]
struct FieldWarnings {
    kept: Vec<Warning>,
    /// Appended at the end, if any warning was dropped.
    truncated: Option<Warning>,
}

impl FieldWarnings {
    fn extend(&mut self, warnings: Vec<Warning>) {
        for warning in warnings {
            if warning.kind != WarningKind::Truncated && self.kept.len() < MAX_WARNINGS {
                self.kept.push(warning);
            } else {
                self.truncated.get_or_insert_with(|| Warning {
                    kind: WarningKind::Truncated,
                    span: warning.span,
                    message: "there are more warnings".to_owned(),
                });
            }
        }
    }

    fn finish(mut self) -> Vec<Warning> {
        self.kept.extend(self.truncated);
        self.kept
    }
}

/// Why a value adds no entries to a list of identifiers.
enum EntryError {
    TooMany,
    WrongType(&'static str),
    Identifier(IdentifierError),
    Limit(LimitExceeded),
}

impl EntryError {
    fn into_error(self, max: usize, warnings: Vec<Warning>) -> ExprError {
        match self {
            Self::TooMany => ExprError::TooManyEntries { max, warnings },
            Self::WrongType(found) => ExprError::WrongType {
                expected: "string or a list of strings",
                found,
                warnings,
            },
            Self::Identifier(problem) => ExprError::Identifier { problem, warnings },
            Self::Limit(limit) => ExprError::Limit(limit),
        }
    }
}

/// What a field is if it is `null` because of a missing key (ADR-0061 point 3).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MissingKey {
    /// As in Camunda 7.
    NotSet,
    /// Probably a typo.
    Error,
}

/// The result of a field that may be missing (ADR-0061): `None` for `null`, or
/// what `convert` makes of it. A `null` that comes from a mistake is an error:
/// every operation without a result leaves a warning.
fn unless_null<T>(
    mut evaluated: Evaluated,
    missing_key: MissingKey,
    convert: impl FnOnce(Evaluated) -> Result<Typed<T>, ExprError>,
) -> Result<Typed<Option<T>>, ExprError> {
    if matches!(evaluated.value, Value::Null) {
        if let Some(warning) = evaluated.unknown_variable.take() {
            return Err(ExprError::UnknownVariable(Box::new(warning)));
        }
        // Dropped warnings may be about anything, so `Truncated` is a mistake too.
        let is_mistake = |warning: &Warning| {
            missing_key == MissingKey::Error || warning.kind != WarningKind::UnknownKey
        };
        if !evaluated.warnings.iter().any(is_mistake) {
            return Ok(Typed {
                value: None,
                warnings: evaluated.warnings,
            });
        }
    }
    convert(evaluated).map(|Typed { value, warnings }| Typed {
        value: Some(value),
        warnings,
    })
}

/// The whole number that a number or a text is, or `None` if it does not fit
/// an `integer` column, and the warnings.
fn whole_number(
    Evaluated {
        value, warnings, ..
    }: Evaluated,
    budget: &mut StepBudget,
) -> Result<(Option<i32>, Vec<Warning>), ExprError> {
    let number = match &value {
        Value::Number(number) => number.to_i64().and_then(|n| i32::try_from(n).ok()),
        Value::String(text) => {
            budget.pay_text(text)?;
            text.trim().parse().ok()
        }
        other => return Err(wrong_type("number", other, warnings)),
    };
    Ok((number, warnings))
}

fn wrong_type(expected: &'static str, found: &Value, warnings: Vec<Warning>) -> ExprError {
    ExprError::WrongType {
        expected,
        found: found.type_name(),
        warnings,
    }
}

/// Compiles every expression of `process`.
///
/// The diagnostics are in document order. With any error among them, the
/// process must not be deployed. The warnings are about JUEL (ADR-0039).
pub fn compile_expressions(
    process: &CompiledProcess,
    options: &ExprOptions,
) -> (CompiledExpressions, Vec<Diagnostic>) {
    let mut compiler = Compiler::new(options);
    (compiler.compile(process), compiler.report.finish())
}

/// Compiles every expression of the processes of one document, which share the
/// limits of `options` (ADR-0046). There is one table for each process.
///
/// The diagnostics are in document order. With any error among them, the
/// document must not be deployed. The warnings are about JUEL (ADR-0039).
pub fn compile_processes(
    processes: &[CompiledProcess],
    options: &ExprOptions,
) -> (Vec<CompiledExpressions>, Vec<Diagnostic>) {
    compile_within(processes, options, &mut CompileBudget::new(options))
}

/// What the expressions of several documents may still need together.
#[derive(Clone, Copy)]
pub(crate) struct CompileBudget {
    /// Bytes of source. `None` once a limit is reached: nothing more is compiled.
    source: Option<usize>,
    name_work: u64,
    /// Steps for the first times of the cycles of boundary events. `None` once they are
    /// used up: nothing more is looked for.
    cycle_steps: Option<u64>,
}

impl CompileBudget {
    pub(crate) fn new(options: &ExprOptions) -> Self {
        Self {
            source: Some(options.max_total_source),
            name_work: options.max_total_name_work,
            cycle_steps: Some(options.max_command_steps),
        }
    }
}

/// [`compile_processes`] for one of several documents that share a budget. Only
/// the expression that uses it up is reported.
pub(crate) fn compile_within(
    processes: &[CompiledProcess],
    options: &ExprOptions,
    budget: &mut CompileBudget,
) -> (Vec<CompiledExpressions>, Vec<Diagnostic>) {
    let mut compiler = Compiler::new(options);
    compiler.budget = *budget;
    let compiled = processes.iter().map(|p| compiler.compile(p)).collect();
    *budget = compiler.budget;
    (compiled, compiler.report.finish())
}

/// Compiles the expressions of a process that was deployed earlier. An
/// expression from JUEL gets its stored translation, one for each expression of
/// the process, and is not translated again (ADR-0063).
///
/// A diagnostic is about an expression that this version or the limits of
/// `options` for one expression refuse. Only evaluating it is an error. The limit
/// for all of them was checked at the deployment: here it would refuse some
/// expressions of a running process, depending on the node.
pub(crate) fn load_expressions(
    process: &CompiledProcess,
    translations: &[Option<String>],
    options: &ExprOptions,
) -> (CompiledExpressions, Vec<Diagnostic>) {
    let mut compiler = Compiler::new(options);
    compiler.budget = CompileBudget {
        source: Some(usize::MAX),
        name_work: u64::MAX,
        cycle_steps: Some(u64::MAX),
    };
    compiler.is_deployment = false;
    let expressions = compiler.table(process, |compiler, index, expression| {
        match translations.get(index) {
            Some(Some(feel)) => compiler.stored(process, expression, feel),
            _ => CompiledExpression::NotTranslated,
        }
    });
    (expressions, compiler.report.finish())
}

fn to_identifier(
    Evaluated {
        value, warnings, ..
    }: Evaluated,
    max_len: usize,
    budget: &mut StepBudget,
) -> Result<Typed<String>, ExprError> {
    match value {
        Value::String(text) => {
            budget.pay_text(&text)?;
            match identifier::check(&text, max_len) {
                Ok(checked) => Ok(Typed {
                    value: checked.to_owned(),
                    warnings,
                }),
                Err(problem) => Err(ExprError::Identifier { problem, warnings }),
            }
        }
        other => Err(wrong_type("string", &other, warnings)),
    }
}

/// What to write instead of JUEL without a translation, in a field that is new since M5 and
/// so always needs one (ADR-0085): when a timer fires, and the name of a message.
fn proposal(process: &CompiledProcess, expression: &Expression) -> Option<&'static str> {
    let Owner::Element(idx) = expression.owner else {
        return None;
    };
    let behavior = &process.get_element(idx)?.behavior;
    let is = |id: ExprId| {
        let found = process.get_expression(id);
        found.is_some_and(|found| std::ptr::eq(found, expression))
    };
    if behavior.time().is_some_and(is) {
        return Some(TIMER_PROPOSAL);
    }
    let message = behavior.message().is_some_and(|message| is(message.name));
    message.then_some(MESSAGE_PROPOSAL)
}

struct Compiler<'a> {
    options: &'a ExprOptions,
    names: Names,
    report: Report,
    budget: CompileBudget,
    /// Whether this is a deployment, where a name that does not compile becomes text. A
    /// name that was deployed stays an expression, which another node may know.
    is_deployment: bool,
}

impl<'a> Compiler<'a> {
    fn new(options: &'a ExprOptions) -> Self {
        Self {
            options,
            // A name in a process model is one identifier (ADR-0038 point 1).
            names: Names::default(),
            report: Report::new(options.max_diagnostics),
            budget: CompileBudget::new(options),
            is_deployment: true,
        }
    }

    fn compile(&mut self, process: &CompiledProcess) -> CompiledExpressions {
        self.check_retry_cycles(process);
        self.check_timers(process);
        self.table(process, |compiler, _, expression| {
            compiler.juel(process, expression)
        })
    }

    /// Reports literal retry cycles that no job could have (JOB-5), and what is changed
    /// in the others. Without an async boundary or a timer, an element has no job, and
    /// nobody would notice the mistake.
    fn check_retry_cycles(&mut self, process: &CompiledProcess) {
        for element in &process.elements {
            let id = element.retry_time_cycle;
            let Some(expression) = id.and_then(|id| process.get_expression(id)) else {
                continue;
            };
            if expression.dialect != Dialect::Literal {
                continue;
            }
            match expression.source.parse::<RetryCycle>() {
                Ok(cycle) => {
                    let kind = (Severity::Warning, Code::InvalidAttribute);
                    for change in cycle.changes() {
                        let message = format!("failedJobRetryTimeCycle: {change}");
                        self.report.add(process, expression, kind, &message, 0);
                    }
                }
                Err(problem) => {
                    let has_job = element.asynchrony.before
                        || element.asynchrony.after
                        || element.behavior.time().is_some();
                    let severity = if has_job {
                        Severity::Error
                    } else {
                        Severity::Warning
                    };
                    let kind = (severity, Code::InvalidAttribute);
                    let message = format!("failedJobRetryTimeCycle is not valid: {problem}");
                    self.report.add(process, expression, kind, &message, 0);
                }
            }
        }
    }

    /// Reports literal times that no timer could have. Whether a duration is beyond the
    /// calendar depends on the day, so that is seen from a fixed one.
    fn check_timers(&mut self, process: &CompiledProcess) {
        let day = Timestamp::constant(1_767_225_600, 0);
        let Ok(now) = Now::new(day.as_second(), 0, &self.options.default_zone) else {
            return;
        };
        for element in &process.elements {
            let Some(expression) = element.behavior.time() else {
                continue;
            };
            let expression = process.get_expression(expression);
            let Some(expression) = expression.filter(|e| e.dialect == Dialect::Literal) else {
                continue;
            };
            let text = &expression.source;
            let is_date = |text| due_date::read(text, &now).map(drop);
            let is_duration = |text| due_date::read_duration(text, &now).map(drop);
            let date = "a date and time such as 2027-01-31T09:00:00";
            let duration = "a duration such as PT15M or P1D";
            let (problem, proposal) =
                match (element.behavior.timer(), element.behavior.repeating_timer()) {
                    (Some(TimerDef::Date(_)), _) | (_, Some(RepeatingTimerDef::Date(_))) => (
                        is_date(text).err().map(|e| format!("<timeDate> is {e}")),
                        date,
                    ),
                    (Some(TimerDef::Duration(_)), _)
                    | (_, Some(RepeatingTimerDef::Duration(_))) => {
                        let problem = is_duration(text).err();
                        (problem.map(|e| format!("<timeDuration> is {e}")), duration)
                    }
                    (_, Some(RepeatingTimerDef::Cycle(_))) => {
                        let cycle = Cycle::read(text, day, &self.options.default_zone);
                        // The deployment evaluates that of a start event, within its budget,
                        // and so it sees there what else is wrong.
                        let cycle = cycle.and_then(|cycle| {
                            if element.behavior.boundary().is_some() {
                                if self.charge_cycle(process, expression) {
                                    cycle.first(day)?;
                                }
                                let kind = (Severity::Warning, Code::InvalidAttribute);
                                for warning in cycle.warnings() {
                                    let message = format!("<timeCycle>: {warning}");
                                    self.report.add(process, expression, kind, &message, 0);
                                }
                            }
                            Ok(())
                        });
                        let problem = cycle
                            .err()
                            .map(|e| format!("<timeCycle> is not valid: {e}"));
                        (
                            problem,
                            "a cycle such as R/PT15M, or cron such as 0 0 9 * * MON-FRI",
                        )
                    }
                    (None, None) => continue,
                };
            if let Some(problem) = problem {
                let message = format!("{problem}: write {proposal}");
                let kind = (Severity::Error, Code::InvalidAttribute);
                self.report.add(process, expression, kind, &message, 0);
            }
        }
    }

    /// Takes the steps for the first time of a cycle, before it is looked for. The
    /// expression that exceeds them is reported, and nothing is looked for from then on.
    fn charge_cycle(&mut self, process: &CompiledProcess, expression: &Expression) -> bool {
        let Some(left) = self.budget.cycle_steps else {
            return false;
        };
        self.budget.cycle_steps = left.checked_sub(CYCLE_STEPS);
        if self.budget.cycle_steps.is_none() {
            let message = format!(
                "the cycles of the boundary events need more than {} steps in total: the first times of this one and the rest are not checked",
                self.options.max_command_steps
            );
            let kind = (Severity::Error, Code::FeelLimit);
            self.report.add(process, expression, kind, &message, 0);
        }
        self.budget.cycle_steps.is_some()
    }

    /// One entry for each expression. `juel` makes those from JUEL.
    fn table(
        &mut self,
        process: &CompiledProcess,
        juel: impl Fn(&mut Self, usize, &Expression) -> CompiledExpression,
    ) -> CompiledExpressions {
        let entries = process
            .expressions
            .iter()
            .enumerate()
            .map(|(index, expression)| match expression.dialect {
                Dialect::Literal => CompiledExpression::Literal(expression.source.clone()),
                Dialect::Juel => juel(self, index, expression),
                Dialect::Feel => self.feel(process, expression),
            })
            .collect();
        CompiledExpressions {
            entries,
            limits: self.options.limits.clone(),
            default_zone: self.options.default_zone.clone(),
            max_identifier_len: self.options.max_identifier_len,
            max_list_items: self.options.max_list_items,
            max_variable_size: self.options.max_variable_size,
        }
    }

    fn feel(&mut self, process: &CompiledProcess, expression: &Expression) -> CompiledExpression {
        if !self.charge(process, expression, expression.source.len()) {
            return CompiledExpression::Skipped;
        }
        let limits = &self.options.limits;
        let before = self.budget.name_work;
        let work = &mut self.budget.name_work;
        match agata_feel::compile_within(&expression.source, &self.names, limits, work) {
            Ok(compiled) => CompiledExpression::Feel(compiled),
            Err(mut error) => {
                // The shared budget was the smaller limit, so this can be its end.
                if error.kind == CompileErrorKind::Limit && before < limits.max_name_work {
                    self.budget.source = None;
                    error.message.push_str(": the rest are not checked");
                }
                // The end of the shared budget must be an error: nothing after it is checked.
                if self.budget.source.is_some() && self.is_new_name(process, expression) {
                    let code = compile_error_code(&error);
                    let at = error.span.start;
                    return self.text(process, expression, code, &error.message, at);
                }
                self.failed(process, expression, &error, error.span.start)
            }
        }
    }

    /// Whether the expression is the name of a user task that is deployed now.
    fn is_new_name(&self, process: &CompiledProcess, expression: &Expression) -> bool {
        let Owner::Element(idx) = expression.owner else {
            return false;
        };
        let name = process.get_element(idx).and_then(|e| match &e.behavior {
            Behavior::UserTask(task) => process.get_expression(task.name?),
            _ => None,
        });
        self.is_deployment && name.is_some_and(|name| std::ptr::eq(name, expression))
    }

    /// A name that looks like an expression but is none, such as `=== Review ===`. It is no
    /// reason to refuse a model (ADR-0073).
    fn text(
        &mut self,
        process: &CompiledProcess,
        expression: &Expression,
        code: Code,
        problem: &str,
        at: usize,
    ) -> CompiledExpression {
        let message = format!("{NAME_STAYS}: {problem}");
        let kind = (Severity::Warning, code);
        self.report.add(process, expression, kind, &message, at);
        CompiledExpression::Literal(expression.source.clone())
    }

    /// Reports a mistake at byte `at` of the source.
    fn failed(
        &mut self,
        process: &CompiledProcess,
        expression: &Expression,
        error: &CompileError,
        at: usize,
    ) -> CompiledExpression {
        let kind = (Severity::Error, compile_error_code(error));
        self.report
            .add(process, expression, kind, &error.message, at);
        CompiledExpression::Failed
    }

    /// The translation `feel` that was stored for the expression.
    fn stored(
        &mut self,
        process: &CompiledProcess,
        expression: &Expression,
        feel: &str,
    ) -> CompiledExpression {
        match juel::Expr::compile(feel, &self.options.limits) {
            Ok(expr) => CompiledExpression::Juel {
                feel: feel.to_owned(),
                expr,
            },
            // Its position is one in the translation.
            Err(error) => self.failed(process, expression, &error, 0),
        }
    }

    fn juel(&mut self, process: &CompiledProcess, expression: &Expression) -> CompiledExpression {
        if !self.charge(process, expression, expression.source.len()) {
            return CompiledExpression::Skipped;
        }
        match juel::translate(&expression.source, &self.options.limits) {
            Ok(translation) => {
                if !self.charge(process, expression, translation.feel.len()) {
                    return CompiledExpression::Skipped;
                }
                if translation.formats_text {
                    self.report.add(
                        process,
                        expression,
                        (Severity::Warning, Code::JuelTextFormat),
                        "dates and some numbers look different in text than in Camunda 7",
                        0,
                    );
                }
                CompiledExpression::Juel {
                    // Kept for as long as the definition, see `heap_size`.
                    feel: translation.feel.into_boxed_str().into_string(),
                    expr: translation.expr,
                }
            }
            Err(error) => {
                // This expression was checked, so the next one reports the limit.
                self.budget.source = self
                    .budget
                    .source
                    .map(|left| left.saturating_sub(error.written));
                if error.reason == juel::Reason::Limit && self.is_new_name(process, expression) {
                    let at = error.span.start;
                    return self.text(process, expression, Code::FeelLimit, &error.message, at);
                }
                let proposal = proposal(process, expression);
                let (severity, code, entry) = self.untranslated(error.reason, proposal.is_some());
                let message = match (error.reason, proposal) {
                    (juel::Reason::Internal, _) => {
                        format!("a mistake in Agata: {}", error.message)
                    }
                    (_, Some(proposal)) if code == Code::JuelUntranslatable => {
                        format!("{}: {proposal}", error.message)
                    }
                    _ => error.message,
                };
                let kind = (severity, code);
                self.report
                    .add(process, expression, kind, &message, error.span.start);
                entry
            }
        }
    }

    /// How to report JUEL without a translation, and its entry in the table.
    /// Syntax errors and limits do not depend on the options (ADR-0054). A field that is
    /// new since M5 is always `strict` (ADR-0085).
    fn untranslated(
        &self,
        reason: juel::Reason,
        strict: bool,
    ) -> (Severity, Code, CompiledExpression) {
        match reason {
            juel::Reason::Syntax => (
                Severity::Error,
                Code::JuelSyntax,
                CompiledExpression::Failed,
            ),
            juel::Reason::Limit => (Severity::Error, Code::FeelLimit, CompiledExpression::Failed),
            _ => {
                let severity = if strict || self.options.strict_expressions {
                    Severity::Error
                } else {
                    Severity::Warning
                };
                (
                    severity,
                    Code::JuelUntranslatable,
                    CompiledExpression::NotTranslated,
                )
            }
        }
    }

    /// Takes `bytes` from the total length that is left. The expression that
    /// exceeds it is reported, and nothing is compiled from then on.
    fn charge(&mut self, process: &CompiledProcess, expression: &Expression, bytes: usize) -> bool {
        let Some(left) = self.budget.source else {
            return false;
        };
        self.budget.source = left.checked_sub(bytes);
        if self.budget.source.is_none() {
            let message = format!(
                "the expressions and their translations exceed {} bytes in total: this one and the rest are not checked",
                self.options.max_total_source
            );
            let kind = (Severity::Error, Code::FeelLimit);
            self.report.add(process, expression, kind, &message, 0);
        }
        self.budget.source.is_some()
    }
}

/// The stable code of a mistake that [`agata_feel::compile`] reports.
pub fn compile_error_code(error: &CompileError) -> Code {
    match error.kind {
        CompileErrorKind::UnknownFunction => Code::FeelUnknownFunction,
        CompileErrorKind::WrongArguments => Code::FeelWrongArguments,
        CompileErrorKind::Unsupported => Code::FeelUnsupported,
        CompileErrorKind::Limit => Code::FeelLimit,
        // `CompileErrorKind` may grow.
        _ => Code::FeelSyntax,
    }
}

/// The stable code of a warning of an evaluation. The strings are public API,
/// like those of [`Code`]: one may be added, never renamed.
pub fn warning_code(kind: WarningKind) -> &'static str {
    match kind {
        WarningKind::UnknownVariable => "feel-unknown-variable",
        WarningKind::UnknownKey => "feel-unknown-key",
        WarningKind::TypeMismatch => "feel-type-mismatch",
        WarningKind::NoResult => "feel-no-result",
        WarningKind::Truncated => Code::TooManyDiagnostics.as_str(),
        // `WarningKind` may grow.
        _ => "feel-warning",
    }
}

/// At most `max` diagnostics: the first errors in document order, then the
/// first warnings.
struct Report {
    max: usize,
    /// Keyed by whether it is a warning, line, column and order of arrival.
    first: BTreeMap<(bool, u32, u32, usize), Diagnostic>,
    count: usize,
    /// How many of `count` are errors.
    errors: usize,
}

impl Report {
    fn new(max: usize) -> Self {
        Self {
            max,
            first: BTreeMap::new(),
            count: 0,
            errors: 0,
        }
    }

    /// Adds a diagnostic at byte `at` of the source of `expression`.
    fn add(
        &mut self,
        process: &CompiledProcess,
        expression: &Expression,
        (severity, code): (Severity, Code),
        message: &str,
        at: usize,
    ) {
        // Approximate (ADR-0023) if the document writes the source with XML
        // escapes, splits it with CDATA sections or comments, or has it in an
        // attribute with line breaks or `&#10;`.
        let start = (expression.line, expression.column);
        let (line, column) = position(&expression.source, start, at);
        let is_error = severity == Severity::Error;
        let key = (!is_error, line, column, self.count);
        self.count += 1;
        self.errors += usize::from(is_error);
        let full = self.first.len() >= self.max;
        if full
            && self
                .first
                .last_key_value()
                .is_none_or(|(last, _)| key > *last)
        {
            return;
        }
        let element_id = match expression.owner {
            Owner::Process => Some(process.key.clone()),
            Owner::Element(idx) => process.get_element(idx).map(|e| e.id.clone()),
            Owner::Flow(idx) => process.get_flow(idx).map(|f| f.id.clone()),
        };
        self.first.insert(
            key,
            Diagnostic {
                severity,
                code,
                message: quote(message),
                element_id,
                line: Some(line),
                column: Some(column),
            },
        );
        if full {
            self.first.pop_last();
        }
    }

    fn finish(self) -> Vec<Diagnostic> {
        let dropped = self.count > self.first.len();
        // Errors are dropped last, so a missing one never looks like a warning.
        let severity = if self.errors > self.max {
            Severity::Error
        } else {
            Severity::Warning
        };
        let mut first: Vec<_> = self.first.into_iter().collect();
        first.sort_by_key(|((_, line, column, order), _)| (*line, *column, *order));
        let mut diagnostics: Vec<_> = first.into_iter().map(|(_, d)| d).collect();
        if dropped {
            diagnostics.push(Diagnostic {
                severity,
                code: Code::TooManyDiagnostics,
                message: "there are more problems, and only some are listed".to_owned(),
                element_id: None,
                line: None,
                column: None,
            });
        }
        diagnostics
    }
}

/// Line and UTF-16 column of byte `at` of `source`, which starts at `start`.
pub fn position(source: &str, start: (u32, u32), at: usize) -> (u32, u32) {
    let mut at = at.min(source.len());
    while !source.is_char_boundary(at) {
        at -= 1;
    }
    let (mut line, mut column) = start;
    for c in source[..at].chars() {
        if c == '\n' {
            line = line.saturating_add(1);
            column = 1;
        } else {
            column = column.saturating_add(if c.len_utf16() == 2 { 2 } else { 1 });
        }
    }
    (line, column)
}
