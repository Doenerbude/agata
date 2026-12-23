//! JUEL, the expression language of Camunda 7 models (ENG-21, ADR-0039).

#[cfg_attr(not(test), expect(dead_code, reason = "the translator reads the tree"))]
mod lexer;
#[cfg_attr(not(test), expect(dead_code, reason = "the translator reads the tree"))]
mod parser;

use std::ops::Range;

use crate::eval::{self, EvalContext, Evaluated, Mode, Warning};
use crate::limits::LimitExceeded;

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

    /// Evaluates the expression. The only warnings are about keys and positions
    /// that do not exist, which give `null` in JUEL too.
    pub fn evaluate(&self, cx: &EvalContext<'_>) -> Result<Evaluated, EvalError> {
        self.0.run(cx, Mode::Juel)
    }
}

/// Why a JUEL expression has no translation, and where: the first reason in the
/// source.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Untranslated {
    pub reason: Reason,
    /// Byte range of the construct in the JUEL source.
    pub span: Range<usize>,
    pub message: String,
}

impl Untranslated {
    fn new(reason: Reason, span: Range<usize>, message: impl Into<String>) -> Self {
        Self {
            reason,
            span,
            message: message.into(),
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
    /// A name with `$`, or one that is a keyword in FEEL.
    Name,
    /// `a + b`, where FEEL could join two strings.
    Addition,
    /// A number that JUEL cannot hold.
    Number,
}
