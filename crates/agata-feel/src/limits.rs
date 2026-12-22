//! Resource limits for untrusted expressions (ADR-0037, NFR-15).

/// Limits for compiling and evaluating one expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Source length in bytes.
    pub max_source_len: usize,
    /// Height of the syntax tree.
    pub max_nesting: u32,
    /// Evaluation steps. Operations on strings and lists pay for their size.
    pub max_steps: u64,
    /// Nesting of a list or context, including input variables.
    pub max_value_depth: u32,
    /// Logical size in bytes of a string, list or context that the
    /// expression builds. Shared parts count every time.
    pub max_value_weight: u64,
    /// Work to resolve names with spaces or operator characters while
    /// compiling, in bytes of the known names that are looked at (ADR-0046).
    pub max_name_work: u64,
    /// Size in bytes of a compiled regular expression, and of its source. Its
    /// groups and classes may not be nested too deeply either.
    pub max_regex_size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_source_len: 64 * 1024,
            max_nesting: 64,
            max_steps: 1_000_000,
            max_value_depth: 128,
            max_value_weight: 4 * 1024 * 1024,
            max_name_work: 4 * 1024 * 1024,
            max_regex_size: 10 * 1024 * 1024,
        }
    }
}

/// An evaluation was stopped because it exceeded one of the [`Limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LimitExceeded {
    #[error("the expression needs too many evaluation steps")]
    Steps,
    #[error("a value is nested too deeply")]
    ValueDepth,
    #[error("the expression builds a value that is too large")]
    ValueWeight,
    #[error("a regular expression is too large or nested too deeply")]
    RegexSize,
}

/// Takes `steps` from those that are left.
pub(crate) fn pay(steps_left: &mut u64, steps: usize) -> Result<(), LimitExceeded> {
    *steps_left = steps_left
        .checked_sub(steps as u64)
        .ok_or(LimitExceeded::Steps)?;
    Ok(())
}
