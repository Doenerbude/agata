//! The function `string`, and `Display` for values. For `string`, a string is
//! itself and another scalar is its text. Everything else is written as a FEEL
//! literal.
//!
//! The recursion is as deep as the value is nested, which the evaluator has
//! limited to `max_value_depth`.

use std::fmt;

use super::{Call, Failure};
use crate::limits::LimitExceeded;
use crate::value::{Bound, Value};

pub(super) fn string(value: &Value, call: &mut Call<'_>) -> Result<Value, Failure> {
    Ok(match value {
        Value::Null => Value::Null,
        Value::String(_) => value.clone(),
        _ => {
            let mut writer = Writer(Paid {
                out: String::new(),
                call,
            });
            match scalar(value) {
                Some(text) => writer.paid(&text)?,
                None => writer.literal(value)?,
            }
            Value::String(writer.0.out.into())
        }
    })
}

/// The value as a FEEL literal, which reads back as the same value. Control and
/// other invisible characters in strings are written as they are, except for
/// line breaks and tabs.
///
/// The length is not limited: a number counts 16 bytes in `max_value_weight`
/// (ADR-0037) but can have thousands of digits. Write into a sink that stops at
/// a limit if the value comes from outside. Do not log values, because they may
/// contain personal data.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Writer(f).literal(self)
    }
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

impl Value {
    /// The text of the function `string`, for people: at most `max` bytes, and whether
    /// more was cut off. `None` for `null`. The work ends with the text, so it does not
    /// grow with the value.
    pub fn short_text(&self, max: usize) -> Option<(String, bool)> {
        let mut writer = Writer(Short {
            out: String::new(),
            max,
        });
        let written = match self {
            Self::Null => return None,
            Self::String(text) => writer.push(text),
            _ => match scalar(self) {
                Some(text) => writer.push(&text),
                None => writer.literal(self),
            },
        };
        Some((writer.0.out, written.is_err()))
    }
}

/// Where a [`Writer`] writes to.
trait Sink {
    type Error;

    /// Pays the steps for the work that follows.
    fn pay(&mut self, steps: usize) -> Result<(), Self::Error>;

    /// The part of `text` that is worth looking at. If it is not all of `text`, it does not
    /// fit, and pushing it is an error.
    fn needed<'t>(&self, text: &'t str) -> &'t str {
        text
    }

    /// Appends text that has been paid for.
    fn push(&mut self, text: &str) -> Result<(), Self::Error>;
}

/// A string that an expression builds, within its limits.
struct Paid<'a, 'c> {
    out: String,
    call: &'a mut Call<'c>,
}

impl Sink for Paid<'_, '_> {
    type Error = LimitExceeded;

    fn pay(&mut self, steps: usize) -> Result<(), LimitExceeded> {
        self.call.pay(steps)
    }

    fn push(&mut self, text: &str) -> Result<(), LimitExceeded> {
        self.call
            .check_string(self.out.len().saturating_add(text.len()))?;
        self.out.push_str(text);
        Ok(())
    }
}

/// `Display` has no limits.
impl Sink for &mut fmt::Formatter<'_> {
    type Error = fmt::Error;

    fn pay(&mut self, _: usize) -> fmt::Result {
        Ok(())
    }

    fn push(&mut self, text: &str) -> fmt::Result {
        self.write_str(text)
    }
}

/// Keeps the beginning of a text.
struct Short {
    out: String,
    max: usize,
}

/// There is no room for more.
struct Full;

impl Sink for Short {
    type Error = Full;

    fn pay(&mut self, _: usize) -> Result<(), Full> {
        Ok(())
    }

    fn needed<'t>(&self, text: &'t str) -> &'t str {
        // One character more than there is room for.
        let left = self.max.saturating_sub(self.out.len());
        &text[..text.floor_char_boundary(left.saturating_add(char::MAX_LEN_UTF8))]
    }

    fn push(&mut self, text: &str) -> Result<(), Full> {
        let left = self.max.saturating_sub(self.out.len());
        let fits = &text[..text.floor_char_boundary(left)];
        self.out.push_str(fits);
        if fits.len() < text.len() {
            return Err(Full);
        }
        Ok(())
    }
}

struct Writer<S>(S);

impl<S: Sink> Writer<S> {
    fn push(&mut self, text: &str) -> Result<(), S::Error> {
        self.0.push(text)
    }

    fn paid(&mut self, text: &str) -> Result<(), S::Error> {
        self.0.pay(text.len())?;
        self.push(text)
    }

    fn literal(&mut self, value: &Value) -> Result<(), S::Error> {
        self.0.pay(1)?;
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

    fn one_sided(&mut self, open: &str, bound: &Value) -> Result<(), S::Error> {
        self.push(open)?;
        self.literal(bound)?;
        self.push(")")
    }

    /// A string literal, with the escapes that read back as the same string.
    fn quoted(&mut self, text: &str) -> Result<(), S::Error> {
        self.0.pay(text.len())?;
        self.push("\"")?;
        let mut rest = self.0.needed(text);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Context, List};

    /// Looks at three bytes of each text, and never has enough.
    struct Narrow(String);

    impl Sink for Narrow {
        type Error = Full;

        fn pay(&mut self, _: usize) -> Result<(), Full> {
            Ok(())
        }

        fn needed<'t>(&self, text: &'t str) -> &'t str {
            &text[..text.len().min(3)]
        }

        fn push(&mut self, text: &str) -> Result<(), Full> {
            self.0.push_str(text);
            Ok(())
        }
    }

    /// A string or key in a list or context is read only as far as the sink needs it.
    #[test]
    fn only_the_needed_part_of_a_string_is_read() {
        let long = "ab\n".repeat(1_000);
        let list = Value::List(List::new([Value::from(long.as_str())]));
        let context = Value::Context(Context::new([(long.as_str().into(), 1.into())]));
        for (value, expected) in [(list, r#"["ab\n"]"#), (context, r#"{"ab\n": 1}"#)] {
            let mut writer = Writer(Narrow(String::new()));
            assert!(writer.literal(&value).is_ok());
            assert_eq!(writer.0.0, expected);
        }
    }

    #[test]
    fn a_short_text_needs_little_more_than_its_room() {
        let long = "é".repeat(1_000_000);
        for (used, max) in [("", 0), ("", 7), ("abc", 10), ("abc", 3)] {
            let sink = Short {
                out: used.to_owned(),
                max,
            };
            let room = max - used.len();
            let needed = sink.needed(&long).len();
            assert!(needed > room && needed <= room + 4, "{room}: {needed}");
            assert_eq!(sink.needed("é"), "é");
        }
    }
}
