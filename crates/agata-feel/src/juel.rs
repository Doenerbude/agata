//! JUEL, the expression language of Camunda 7 models (ENG-21, ADR-0039).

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
