//! The steps an evaluation may still take, and comparisons, which pay for what
//! they look at (ADR-0037). The `==` of [`Value`] costs nothing, so neither the
//! evaluator nor a built-in function uses it.

use std::cmp::Ordering;

use crate::limits::LimitExceeded;
use crate::temporal;
use crate::value::{Bound, Value};

/// Bytes of a name or key that one step pays for hashing and comparing. Loops
/// repeat this work without limit, so long names are not free.
const NAME_BYTES_PER_STEP: usize = 64;

/// The steps that are left.
pub(crate) struct Steps(u64);

impl Steps {
    pub(crate) fn new(max: u64) -> Self {
        Self(max)
    }

    /// Takes `steps` from those that are left.
    pub(crate) fn pay(&mut self, steps: usize) -> Result<(), LimitExceeded> {
        self.0 = self
            .0
            .checked_sub(steps as u64)
            .ok_or(LimitExceeded::Steps)?;
        Ok(())
    }

    pub(crate) fn pay_name(&mut self, name: &str) -> Result<(), LimitExceeded> {
        self.pay(name.len() / NAME_BYTES_PER_STEP)
    }

    /// Equality (DMN 1.3 table 42): `null` equals only `null`; other values
    /// of different types are not comparable.
    pub(crate) fn equal(&mut self, a: &Value, b: &Value) -> Result<Answer, LimitExceeded> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Null, Value::Null) => Ok(true),
            (Value::Null, _) | (_, Value::Null) => Ok(false),
            (Value::Boolean(a), Value::Boolean(b)) => Ok(a == b),
            (Value::Number(a), Value::Number(b)) => Ok(a == b),
            (Value::String(a), Value::String(b)) => {
                self.pay(a.len().min(b.len()))?;
                Ok(a == b)
            }
            (Value::List(a), Value::List(b)) => {
                if a.items().len() != b.items().len() {
                    return Ok(Ok(false));
                }
                let mut result = Ok(true);
                for (a, b) in a.items().iter().zip(b.items()) {
                    result = both(result, self.equal(a, b)?);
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
                // A lookup compares the key with up to this many keys of `b`.
                let comparisons = b.entries().len().next_power_of_two().ilog2() as usize + 1;
                for (key, a) in a.entries() {
                    self.pay(key.len().saturating_mul(comparisons))?;
                    let equal = match b.get(key) {
                        Some(b) => self.equal(a, b)?,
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
                let start = self.equal_bounds(a.start(), b.start())?;
                let end = self.equal_bounds(a.end(), b.end())?;
                both(start, end)
            }
            _ => match temporal::order(a, b) {
                Some(order) => order.map(Ordering::is_eq).map_err(NoAnswer::Undecided),
                None => Err(NoAnswer::Types),
            },
        })
    }

    fn equal_bounds(&mut self, a: &Bound, b: &Bound) -> Result<Answer, LimitExceeded> {
        match (a, b) {
            (Bound::Unbounded, Bound::Unbounded) => Ok(Ok(true)),
            (Bound::Included(a), Bound::Included(b)) | (Bound::Excluded(a), Bound::Excluded(b)) => {
                self.equal(a, b)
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
                self.pay(a.len().min(b.len()))?;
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
