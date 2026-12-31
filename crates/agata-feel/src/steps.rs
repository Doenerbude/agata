//! The steps an evaluation may still take, and comparisons, which pay for what
//! they look at (ADR-0037). The `==` of [`Value`] costs nothing, so neither the
//! evaluator nor a built-in function uses it.

use std::cmp::Ordering;

use crate::juel::EvalError;
use crate::limits::LimitExceeded;
use crate::temporal;
use crate::value::{Bound, Value};

/// Bytes of a name, key or text that one step pays for hashing and comparing.
/// Loops repeat this work without limit, so long ones are not free.
const BYTES_PER_STEP: usize = 64;

/// Keys that one step pays for in the search of a context. In a large one, each
/// of them has to be fetched from memory.
const COMPARISONS_PER_STEP: usize = 4;

/// The evaluation steps that several evaluations may take together, such as
/// those of one engine command (ADR-0059). [`Limits::max_steps`] still applies
/// to each of them.
///
/// [`Limits::max_steps`]: crate::Limits::max_steps
#[derive(Debug)]
pub struct StepBudget(u64);

impl StepBudget {
    pub fn new(steps: u64) -> Self {
        Self(steps)
    }

    /// The steps that are left.
    pub fn left(&self) -> u64 {
        self.0
    }

    /// Takes the price of reading `text` once, one step per 64 bytes, for work
    /// outside of an evaluation. Call it before the work.
    ///
    /// # Errors
    ///
    /// [`LimitExceeded::Budget`] if fewer steps are left.
    pub fn pay_text(&mut self, text: &str) -> Result<(), LimitExceeded> {
        self.pay((text.len() / BYTES_PER_STEP) as u64)
    }

    /// Takes so many steps for work outside of an evaluation. Call it before the work.
    ///
    /// # Errors
    ///
    /// [`LimitExceeded::Budget`] if fewer steps are left.
    pub fn pay(&mut self, steps: u64) -> Result<(), LimitExceeded> {
        let left = self.0.checked_sub(steps);
        self.0 = left.unwrap_or(0);
        left.map(|_| ()).ok_or(LimitExceeded::Budget)
    }

    /// Runs an evaluation with at most `max` steps and takes what it used.
    pub(crate) fn run<T>(
        &mut self,
        max: u64,
        evaluation: impl FnOnce(&mut Steps) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        let granted = max.min(self.0);
        let mut steps = Steps::new(granted);
        let result = evaluation(&mut steps);
        self.0 -= granted - steps.0;
        match result {
            Err(EvalError::Limit(LimitExceeded::Steps)) if granted < max => {
                Err(LimitExceeded::Budget.into())
            }
            result => result,
        }
    }
}

type Other = fn(&Value, &Value) -> Answer;

/// The steps that are left.
pub(crate) struct Steps(u64);

impl Steps {
    pub(crate) fn new(max: u64) -> Self {
        Self(max)
    }

    /// Takes `steps` from those that are left.
    pub(crate) fn pay(&mut self, steps: usize) -> Result<(), LimitExceeded> {
        let left = self.0.checked_sub(steps as u64);
        // Who reaches the limit has used all of it.
        self.0 = left.unwrap_or(0);
        left.map(|_| ()).ok_or(LimitExceeded::Steps)
    }

    pub(crate) fn pay_name(&mut self, name: &str) -> Result<(), LimitExceeded> {
        self.pay(name.len() / BYTES_PER_STEP)
    }

    /// Pays for finding `key` among the sorted keys of a context with this many
    /// entries: for the search in a large one, and for a long key in each
    /// comparison. The step of the operation covers a small one.
    pub(crate) fn pay_lookup(&mut self, key: &str, entries: usize) -> Result<(), LimitExceeded> {
        let comparisons = (usize::BITS - entries.saturating_sub(1).leading_zeros()) as usize + 1;
        let bytes = (key.len() / BYTES_PER_STEP).saturating_mul(comparisons);
        self.pay(bytes.saturating_add(comparisons / COMPARISONS_PER_STEP))
    }

    /// Equality (DMN 1.3 table 42): `null` equals only `null`; other values
    /// of different types are not comparable.
    pub(crate) fn equal(&mut self, a: &Value, b: &Value) -> Result<Answer, LimitExceeded> {
        self.same(a, b, |a, b| match temporal::order(a, b) {
            Some(order) => order.map(Ordering::is_eq).map_err(NoAnswer::Undecided),
            None => Err(NoAnswer::Types),
        })
    }

    /// The function `is`: the same type and the same value, not only the same
    /// instant. It always has an answer.
    pub(crate) fn identical(&mut self, a: &Value, b: &Value) -> Result<bool, LimitExceeded> {
        // Two values of different types, or two temporal ones, which are small.
        let answer = self.same(a, b, |a, b| Ok(a == b))?;
        Ok(answer == Ok(true))
    }

    /// Compares by structure. `other` is for two temporal values and for values
    /// of different types, except `null`.
    fn same(&mut self, a: &Value, b: &Value, other: Other) -> Result<Answer, LimitExceeded> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Null, Value::Null) => Ok(true),
            (Value::Null, _) | (_, Value::Null) => Ok(false),
            (Value::Boolean(a), Value::Boolean(b)) => Ok(a == b),
            (Value::Number(a), Value::Number(b)) => Ok(a == b),
            (Value::String(a), Value::String(b)) => {
                // Texts of different lengths are different: nothing is read.
                if a.len() == b.len() {
                    self.pay(a.len() / BYTES_PER_STEP)?;
                }
                Ok(a == b)
            }
            (Value::List(a), Value::List(b)) => {
                if a.items().len() != b.items().len() {
                    return Ok(Ok(false));
                }
                let mut result = Ok(true);
                for (a, b) in a.items().iter().zip(b.items()) {
                    result = both(result, self.same(a, b, other)?);
                    if result == Ok(false) {
                        break;
                    }
                }
                result
            }
            (Value::Context(a), Value::Context(b)) => {
                if a.entries().len() != b.entries().len() {
                    return Ok(Ok(false));
                }
                let mut result = Ok(true);
                for (key, a) in a.entries() {
                    self.pay_lookup(key, b.entries().len())?;
                    let equal = match b.get(key) {
                        Some(b) => self.same(a, b, other)?,
                        None => Ok(false),
                    };
                    result = both(result, equal);
                    if result == Ok(false) {
                        break;
                    }
                }
                result
            }
            (Value::Range(a), Value::Range(b)) => {
                let start = self.same_bounds(a.start(), b.start(), other)?;
                let end = self.same_bounds(a.end(), b.end(), other)?;
                both(start, end)
            }
            _ => other(a, b),
        })
    }

    fn same_bounds(&mut self, a: &Bound, b: &Bound, other: Other) -> Result<Answer, LimitExceeded> {
        match (a, b) {
            (Bound::Unbounded, Bound::Unbounded) => Ok(Ok(true)),
            (Bound::Included(a), Bound::Included(b)) | (Bound::Excluded(a), Bound::Excluded(b)) => {
                self.same(a, b, other)
            }
            _ => Ok(Ok(false)),
        }
    }

    pub(crate) fn order(
        &mut self,
        a: &Value,
        b: &Value,
    ) -> Result<Answer<Ordering>, LimitExceeded> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Number(a), Value::Number(b)) => Ok(a.cmp(b)),
            (Value::String(a), Value::String(b)) => {
                self.pay(a.len().min(b.len()) / BYTES_PER_STEP)?;
                Ok(a.cmp(b))
            }
            _ => match temporal::order(a, b) {
                Some(order) => order.map_err(NoAnswer::Undecided),
                None => Err(NoAnswer::Types),
            },
        })
    }
}

/// The result of a comparison, or why there is none.
pub(crate) type Answer<T = bool> = Result<T, NoAnswer>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoAnswer {
    /// The types cannot be compared.
    Types,
    /// Two temporal values of one type cannot be compared; holds what to do.
    Undecided(&'static str),
}

/// `and` for answers. Of two reasons it keeps the one with advice.
pub(crate) fn both(a: Answer, b: Answer) -> Answer {
    match (a, b) {
        (Ok(false), _) | (_, Ok(false)) => Ok(false),
        (Ok(true), Ok(true)) => Ok(true),
        (Err(why @ NoAnswer::Undecided(_)), _) => Err(why),
        (_, Err(why)) | (Err(why), _) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lookup_pays_for_the_size_of_the_context() {
        let long = "k".repeat(BYTES_PER_STEP);
        for (key, entries, steps) in [
            ("k", 0, 0),
            ("k", 4, 0),
            ("k", 5, 1),
            ("k", 500_000, 5),
            ("k", usize::MAX, 16),
            (long.as_str(), 1, 1),
            (long.as_str(), 5, 5),
        ] {
            let mut left = Steps::new(100);
            left.pay_lookup(key, entries).unwrap();
            assert_eq!(100 - left.0, steps, "{} bytes in {entries}", key.len());
        }
    }
}
