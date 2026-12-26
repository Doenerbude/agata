//! JUEL, the expression language of Camunda 7 models (ENG-21, ADR-0039).
//!
//! [`translate`] turns an expression into FEEL text, or says what stands in the
//! way:
//!
//! ```
//! use agata_feel::Limits;
//! use agata_feel::juel::{Reason, translate};
//!
//! let limits = Limits::default();
//! let translation = translate("${amount < 1000}", &limits).unwrap();
//! assert_eq!(translation.feel, "amount < 1000");
//!
//! let e = translate("${payments.charge(order)}", &limits).unwrap_err();
//! assert_eq!((e.reason, e.span), (Reason::MethodCall, 11..17));
//! ```

mod lexer;
mod parser;
#[cfg(test)]
mod tests;
mod translate;

use std::ops::Range;

use crate::eval::{self, EvalContext, Evaluated, Mode, Warning};
use crate::limits::{LimitExceeded, Limits};
use crate::names::Names;
use crate::parser::{CompileError, CompileErrorKind, compile};
use crate::steps::StepBudget;

/// A JUEL expression as FEEL.
#[derive(Debug, Clone)]
pub struct Translation {
    /// The FEEL text, at most `Limits::max_source_len` bytes. To be shown only:
    /// `expr` also has the rules for `null` (ADR-0053).
    pub feel: String,
    /// Whether the expression puts values into text, as `Order ${id}` does.
    /// Dates and some numbers can then look different than in Camunda 7.
    pub formats_text: bool,
    pub expr: Expr,
}

/// Translates a whole expression source: `${…}` or `#{…}`, alone or in text.
/// Text without them is a string.
pub fn translate(source: &str, limits: &Limits) -> Result<Translation, Untranslated> {
    let parts = parser::parse(source, limits)?;
    let error = |reason, message, written| Untranslated {
        written,
        ..Untranslated::new(reason, 0..source.len(), message)
    };
    let feel = translate::feel(&parts, limits.max_source_len).map_err(|translate::TooLong| {
        let message = format!(
            "the translation to FEEL is longer than {} bytes",
            limits.max_source_len
        );
        error(Reason::Limit, message, limits.max_source_len)
    })?;
    let expr = Expr::compile(&feel, limits).map_err(|e| {
        let reason = match e.kind {
            CompileErrorKind::Limit => Reason::Limit,
            _ => Reason::Internal,
        };
        let message = format!("the translation to FEEL is rejected: {e}");
        error(reason, message, feel.len())
    })?;
    let has_values = parts
        .iter()
        .any(|part| matches!(part, parser::Part::Value(_)));
    Ok(Translation {
        feel,
        formats_text: has_values && parts.len() > 1,
        expr,
    })
}

/// A compiled expression that comes from JUEL.
///
/// It is FEEL, but `null` behaves as in Camunda 7, and every other operation
/// without a result is an error (ADR-0053). The text does not show this: the
/// same text can give another result as a [`crate::Expr`].
#[derive(Debug, Clone)]
pub struct Expr(eval::Expr);

/// Why an expression from JUEL has no result.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvalError {
    #[error(transparent)]
    Limit(#[from] LimitExceeded),
    /// An operation without a result. Its span is one in the FEEL text, and its
    /// message never holds a value.
    #[error("{}", .0.message)]
    Failed(Box<Warning>),
}

impl Expr {
    /// `feel` must be the compiled translation of a JUEL expression.
    pub fn new(feel: eval::Expr) -> Self {
        Self(feel)
    }

    /// Compiles the FEEL text of a [`Translation`] that was stored, without
    /// translating its source again (ADR-0063).
    pub fn compile(feel: &str, limits: &Limits) -> Result<Self, CompileError> {
        compile(feel, &Names::default(), limits).map(Self)
    }

    /// See [`crate::Expr::heap_size`].
    pub fn heap_size(&self) -> usize {
        self.0.heap_size()
    }

    /// Evaluates the expression. The only warnings are about keys and positions
    /// that do not exist, which give `null` in JUEL too.
    pub fn evaluate(&self, cx: &EvalContext<'_>) -> Result<Evaluated, EvalError> {
        self.evaluate_within(cx, &mut StepBudget::new(cx.limits.max_steps))
    }

    /// [`Self::evaluate`] with a budget that several evaluations share, as in
    /// [`crate::Expr::evaluate_within`].
    pub fn evaluate_within(
        &self,
        cx: &EvalContext<'_>,
        budget: &mut StepBudget,
    ) -> Result<Evaluated, EvalError> {
        self.0.run(cx, Mode::Juel, budget)
    }
}

/// Why a JUEL expression has no translation, and where. If there are several
/// reasons, this is one of them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Untranslated {
    pub reason: Reason,
    /// Byte range of the construct in the JUEL source.
    pub span: Range<usize>,
    pub message: String,
    /// Bytes of FEEL text that were written before it was rejected, at most
    /// `Limits::max_source_len`. A caller with a limit over several expressions
    /// can count them.
    pub written: usize,
}

impl Untranslated {
    fn new(reason: Reason, span: Range<usize>, message: impl Into<String>) -> Self {
        Self {
            reason,
            span,
            message: message.into(),
            written: 0,
        }
    }
}

/// What ADR-0039 does not translate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Reason {
    /// Camunda 7 rejects the expression too.
    Syntax,
    /// The source or the FEEL text is too long or nested too deeply.
    Limit,
    /// `payments.charge(order)`
    MethodCall,
    /// `execution`, `task` and other names that are no variables.
    EngineObject,
    /// Every function except `now()`.
    Function,
    /// `%` and `mod`
    Remainder,
    /// `list[i]`
    ComputedIndex,
    /// A name with `$` or an invisible character, or one that is a keyword in
    /// FEEL.
    Name,
    /// `a + b`, where FEEL could join two strings.
    Addition,
    /// A number that JUEL cannot hold, also as a position.
    Number,
    /// The translation is no valid FEEL: a mistake in Agata.
    Internal,
}
