//! The function `string`. A string is itself and another scalar is its text.
//! Lists, contexts and ranges are written as FEEL literals.
//!
//! The recursion is as deep as the value is nested, which the evaluator has
//! limited to `max_value_depth`.

use super::{Call, Failure};
use crate::limits::LimitExceeded;
use crate::value::{Bound, Value};

pub(super) fn string(value: &Value, call: &mut Call<'_>) -> Result<Value, Failure> {
    Ok(match value {
        Value::Null => Value::Null,
        Value::String(_) => value.clone(),
        _ => {
            let mut writer = Writer {
                out: String::new(),
                call,
            };
            match scalar(value) {
                Some(text) => writer.paid(&text)?,
                None => writer.literal(value)?,
            }
            Value::String(writer.out.into())
        }
    })
}

/// The text of a scalar that is not a string. It is short: a number has at
/// most a few thousand digits.
fn scalar(value: &Value) -> Option<String> {
    Some(match value {
        Value::Boolean(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Date(d) => d.to_string(),
        Value::Time(t) => t.to_string(),
        Value::DateTime(d) => d.to_feel_text(),
        Value::DaysTimeDuration(d) => d.to_string(),
        Value::YearsMonthsDuration(d) => d.to_string(),
        Value::Null | Value::String(_) | Value::List(_) | Value::Context(_) | Value::Range(_) => {
            return None;
        }
    })
}

struct Writer<'a, 'c> {
    out: String,
    call: &'a mut Call<'c>,
}

impl Writer<'_, '_> {
    /// Appends text that has been paid for.
    fn push(&mut self, text: &str) -> Result<(), LimitExceeded> {
        self.call
            .check_string(self.out.len().saturating_add(text.len()))?;
        self.out.push_str(text);
        Ok(())
    }

    fn paid(&mut self, text: &str) -> Result<(), LimitExceeded> {
        self.call.pay(text.len())?;
        self.push(text)
    }

    fn literal(&mut self, value: &Value) -> Result<(), LimitExceeded> {
        self.call.pay(1)?;
        match value {
            Value::Null => self.push("null"),
            Value::String(text) => self.quoted(text),
            Value::List(list) => {
                self.push("[")?;
                for (i, item) in list.items().iter().enumerate() {
                    if i > 0 {
                        self.push(", ")?;
                    }
                    self.literal(item)?;
                }
                self.push("]")
            }
            Value::Context(context) => {
                self.push("{")?;
                for (i, (key, value)) in context.entries().iter().enumerate() {
                    if i > 0 {
                        self.push(", ")?;
                    }
                    self.quoted(key)?;
                    self.push(": ")?;
                    self.literal(value)?;
                }
                self.push("}")
            }
            Value::Range(range) => match (range.start(), range.end()) {
                (Bound::Unbounded, Bound::Unbounded) => self.push("(..)"),
                (Bound::Unbounded, Bound::Excluded(end)) => self.one_sided("(< ", end),
                (Bound::Unbounded, Bound::Included(end)) => self.one_sided("(<= ", end),
                (Bound::Excluded(start), Bound::Unbounded) => self.one_sided("(> ", start),
                (Bound::Included(start), Bound::Unbounded) => self.one_sided("(>= ", start),
                (start, end) => {
                    if let Bound::Included(start) = start {
                        self.push("[")?;
                        self.literal(start)?;
                    } else if let Bound::Excluded(start) = start {
                        self.push("(")?;
                        self.literal(start)?;
                    }
                    self.push("..")?;
                    if let Bound::Included(end) = end {
                        self.literal(end)?;
                        self.push("]")?;
                    } else if let Bound::Excluded(end) = end {
                        self.literal(end)?;
                        self.push(")")?;
                    }
                    Ok(())
                }
            },
            Value::Boolean(_) | Value::Number(_) => match scalar(value) {
                Some(text) => self.paid(&text),
                None => Ok(()),
            },
            // Dates, times and durations.
            _ => match scalar(value) {
                Some(text) => {
                    self.push("@\"")?;
                    self.paid(&text)?;
                    self.push("\"")
                }
                None => Ok(()),
            },
        }
    }

    fn one_sided(&mut self, open: &str, bound: &Value) -> Result<(), LimitExceeded> {
        self.push(open)?;
        self.literal(bound)?;
        self.push(")")
    }

    /// A string literal, with the escapes that read back as the same string.
    fn quoted(&mut self, text: &str) -> Result<(), LimitExceeded> {
        self.call.pay(text.len())?;
        self.push("\"")?;
        let mut rest = text;
        while let Some(i) = rest.find(['"', '\\', '\n', '\r', '\t']) {
            self.push(&rest[..i])?;
            self.push(match rest.as_bytes()[i] {
                b'"' => "\\\"",
                b'\\' => "\\\\",
                b'\n' => "\\n",
                b'\r' => "\\r",
                _ => "\\t",
            })?;
            rest = &rest[i + 1..];
        }
        self.push(rest)?;
        self.push("\"")
    }
}
