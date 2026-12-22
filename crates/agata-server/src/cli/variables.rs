//! Variables for `agata feel`, from untrusted JSON (NFR-15).
//!
//! `serde_json::Value` would turn numbers into `f64` and drop repeated keys, so
//! the JSON is read level by level and converted like a process variable.

use std::fmt;

use agata_engine::expr::ExprOptions;
use agata_engine::feel::{Context, LimitExceeded, Value};
use agata_engine::variable::{VariableError, VariableValue};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use super::Failure;

/// What a value counts without its contents, as in the engine.
const BASE_SIZE: usize = 16;

pub(super) fn parse(json: &[u8], options: &ExprOptions) -> Result<Context, Failure> {
    let usage = |problem: String| Failure::Usage(format!("the variables are {problem}"));
    let max = options.max_variable_size;
    if json.len() > max {
        return Err(invalid(&VariableError::TooLarge { max }));
    }
    let text = std::str::from_utf8(json).map_err(|_| usage("not UTF-8".to_owned()))?;
    // PowerShell writes a byte order mark, which RFC 8259 allows to ignore.
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let not_json = |error: serde_json::Error| usage(format!("not valid JSON: {error}"));
    let raw: &RawValue = serde_json::from_str(text).map_err(not_json)?;
    if !raw.get().starts_with('{') {
        return Err(usage("not a JSON object".to_owned()));
    }
    let mut reader = Reader { left: max, max };
    let variables =
        reader
            .read(raw, options.limits.max_value_depth)
            .map_err(|error| match error {
                ReadError::Json(error) => not_json(error),
                ReadError::Variable(error) => invalid(&error),
            })?;
    match variables.to_value(&options.limits) {
        Ok(Value::Context(context)) => Ok(context),
        Ok(_) => Err(usage("not a JSON object".to_owned())),
        Err(error) => Err(invalid(&error)),
    }
}

fn invalid(error: &VariableError) -> Failure {
    Failure::Usage(format!("the variables cannot be used: {error}"))
}

enum ReadError {
    Json(serde_json::Error),
    Variable(VariableError),
}

impl From<serde_json::Error> for ReadError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// Counts the size like the engine does for a stored variable (ADR-0048), so
/// that many small values cannot fill the memory.
struct Reader {
    left: usize,
    max: usize,
}

impl Reader {
    fn charge(&mut self, bytes: usize) -> Result<(), ReadError> {
        let left = self.left.checked_sub(bytes);
        self.left = left.ok_or(ReadError::Variable(VariableError::TooLarge {
            max: self.max,
        }))?;
        Ok(())
    }

    /// `depth` is the number of arrays and objects that may still be opened.
    fn read(&mut self, raw: &RawValue, depth: u32) -> Result<VariableValue, ReadError> {
        let json = raw.get();
        self.charge(BASE_SIZE)?;
        Ok(match json.as_bytes().first() {
            Some(b'{') => {
                let depth = deeper(depth)?;
                let Entries(raw) = serde_json::from_str(json)?;
                let mut entries = Vec::new();
                for (key, value) in raw {
                    self.charge(BASE_SIZE + key.len())?;
                    entries.push((key, self.read(value, depth)?));
                }
                VariableValue::Object(entries)
            }
            Some(b'[') => {
                let depth = deeper(depth)?;
                let raw: Vec<&RawValue> = serde_json::from_str(json)?;
                let mut items = Vec::new();
                for value in raw {
                    items.push(self.read(value, depth)?);
                }
                VariableValue::List(items)
            }
            Some(b'"') => {
                self.charge(json.len())?;
                VariableValue::String(serde_json::from_str(json)?)
            }
            Some(b't' | b'f') => VariableValue::Bool(serde_json::from_str(json)?),
            Some(b'n') => VariableValue::Null,
            // `to_value` checks the number of digits.
            _ => {
                self.charge(json.len())?;
                VariableValue::Decimal(json.to_owned())
            }
        })
    }
}

fn deeper(depth: u32) -> Result<u32, ReadError> {
    depth
        .checked_sub(1)
        .ok_or(ReadError::Variable(LimitExceeded::ValueDepth.into()))
}

/// The entries of an object in their order, also with repeated keys, which are
/// an error later.
struct Entries<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Entries<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor;

        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = Entries<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }

        deserializer.deserialize_map(EntriesVisitor)
    }
}
