//! What `for`, `some` and `every` go through. Ranges are not written out
//! (ADR-0037).

use crate::temporal::Date;
use crate::value::{Bound, List, Value};

/// The values of one domain that are still to come.
pub(crate) enum Cursor {
    Items(List, usize),
    /// Both ends included.
    Numbers {
        next: Option<i64>,
        last: i64,
        ascending: bool,
    },
    Days {
        next: Option<Date>,
        last: Date,
        ascending: bool,
    },
}

impl Cursor {
    /// A list or a range; `None` if `value` cannot be iterated. A range that
    /// runs downwards is invalid: only `a..b` counts down.
    pub(crate) fn over(value: &Value) -> Option<Self> {
        match value {
            Value::List(list) => Some(Self::Items(list.clone(), 0)),
            Value::Range(range) => {
                let (start, start_open) = closed(range.start())?;
                let (end, end_open) = closed(range.end())?;
                let downwards = match (start, end) {
                    (Value::Number(start), Value::Number(end)) => start > end,
                    (Value::Date(start), Value::Date(end)) => start.is_after(end),
                    _ => false,
                };
                if downwards {
                    return None;
                }
                Self::between(start, end, start_open, end_open)
            }
            _ => None,
        }
    }

    fn nothing() -> Self {
        Self::Items(List::new([]), 0)
    }

    /// From `start` to `end`, both whole numbers or both dates, upwards or
    /// downwards. An open end is left out.
    pub(crate) fn between(
        start: &Value,
        end: &Value,
        start_open: bool,
        end_open: bool,
    ) -> Option<Self> {
        match (start, end) {
            (Value::Number(start), Value::Number(end)) => {
                let (start, end) = (start.to_i64()?, end.to_i64()?);
                let ascending = start <= end;
                let step = if ascending { 1 } else { -1 };
                let first = if start_open {
                    start.checked_add(step)
                } else {
                    Some(start)
                };
                let last = if end_open {
                    end.checked_sub(step)
                } else {
                    Some(end)
                };
                let (Some(first), Some(last)) = (first, last) else {
                    return Some(Self::nothing());
                };
                // With open ends, the first may be past the last.
                let left = if ascending {
                    first <= last
                } else {
                    first >= last
                };
                Some(Self::Numbers {
                    next: left.then_some(first),
                    last,
                    ascending,
                })
            }
            (Value::Date(start), Value::Date(end)) => {
                let ascending = !start.is_after(end);
                let first = if start_open {
                    start.neighbor(ascending)
                } else {
                    Some(start.clone())
                };
                let last = if end_open {
                    end.neighbor(!ascending)
                } else {
                    Some(end.clone())
                };
                let Some(last) = last else {
                    return Some(Self::nothing());
                };
                let next = first.filter(|day| {
                    if ascending {
                        !day.is_after(&last)
                    } else {
                        !last.is_after(day)
                    }
                });
                Some(Self::Days {
                    next,
                    last,
                    ascending,
                })
            }
            _ => None,
        }
    }
}

/// The value of a bound, and whether it is left out.
fn closed(bound: &Bound) -> Option<(&Value, bool)> {
    match bound {
        Bound::Unbounded => None,
        Bound::Included(value) => Some((value, false)),
        Bound::Excluded(value) => Some((value, true)),
    }
}

impl Iterator for Cursor {
    type Item = Value;

    fn next(&mut self) -> Option<Value> {
        match self {
            Self::Items(list, at) => {
                let item = list.items().get(*at)?.clone();
                *at += 1;
                Some(item)
            }
            Self::Numbers {
                next,
                last,
                ascending,
            } => {
                let current = (*next)?;
                *next = (current != *last).then(|| current + if *ascending { 1 } else { -1 });
                Some(current.into())
            }
            Self::Days {
                next,
                last,
                ascending,
            } => {
                let current = next.take()?;
                if current != *last {
                    *next = current.neighbor(*ascending);
                }
                Some(current.into())
            }
        }
    }
}
