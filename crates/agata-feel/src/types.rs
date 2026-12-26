//! The types on the right of `instance of` (DMN 1.3 §10.3.2.9).

use std::sync::Arc;

use crate::limits::LimitExceeded;
use crate::steps::Steps;
use crate::value::{Context, Value};

/// A built-in type. Its height counts towards `Limits::max_nesting`. The parts
/// of `list`, `context` and `range` are `None` if they are not given.
#[derive(Debug, Clone)]
pub(crate) enum Type {
    /// Every value except `null`.
    Any,
    /// A type without parts, by the name [`Value::type_name`] gives it.
    Simple(&'static str),
    Null,
    List(Option<Box<Type>>),
    /// A context may have more entries than these.
    Context(Option<Entries>),
    Range(Option<Box<Type>>),
    /// No value is a function, so its parts do not matter.
    Function,
}

/// The keys of a context type and the types of their values.
pub(crate) type Entries = Vec<(Arc<str>, Type)>;

/// The types without parts that have the same name as their values.
pub(crate) const SIMPLE: &[&str] = &[
    "boolean",
    "number",
    "string",
    "date and time",
    "date",
    "time",
    "days and time duration",
    "years and months duration",
];

impl Type {
    /// Whether `value` is of this type. Pays a step for each value and entry
    /// it looks at, and for finding the keys.
    pub(crate) fn holds(&self, value: &Value, steps: &mut Steps) -> Result<bool, LimitExceeded> {
        steps.pay(1)?;
        Ok(match (self, value) {
            (Self::Null, value) => matches!(value, Value::Null),
            (_, Value::Null) => false,
            (Self::Any, _) => true,
            (Self::Simple(name), value) => value.type_name() == *name,
            (Self::List(None), Value::List(_))
            | (Self::Context(None), Value::Context(_))
            | (Self::Range(None), Value::Range(_)) => true,
            (Self::List(Some(element)), Value::List(list)) => {
                for item in list.items() {
                    if !element.holds_part(item, steps)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Self::Context(Some(entries)), Value::Context(context)) => {
                return entries_hold(entries, context, steps);
            }
            (Self::Range(Some(bound)), Value::Range(range)) => {
                for value in [range.start().value(), range.end().value()] {
                    if let Some(value) = value
                        && !bound.holds_part(value, steps)?
                    {
                        return Ok(false);
                    }
                }
                true
            }
            _ => false,
        })
    }

    /// Like [`Self::holds`] for an element, entry or bound, where `null` is of
    /// every type (TCK 0070).
    fn holds_part(&self, value: &Value, steps: &mut Steps) -> Result<bool, LimitExceeded> {
        if matches!(value, Value::Null) {
            steps.pay(1)?;
            return Ok(true);
        }
        self.holds(value, steps)
    }
}

fn entries_hold(
    entries: &[(Arc<str>, Type)],
    context: &Context,
    steps: &mut Steps,
) -> Result<bool, LimitExceeded> {
    for (key, entry) in entries {
        steps.pay_lookup(key, context.entries().len())?;
        match context.get(key) {
            Some(value) if entry.holds_part(value, steps)? => {}
            _ => return Ok(false),
        }
    }
    Ok(true)
}
