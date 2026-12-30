//! Variables for `agata feel` and `agata start`, from untrusted JSON (NFR-15). No
//! message has a value.

use std::collections::HashSet;
use std::fmt;

use agata_engine::expr::ExprOptions;
use agata_engine::feel::Context;
use agata_engine::variable::{JsonError, read_context};
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};

use super::Failure;

/// The types of the API whose values are texts there, too.
const TEXTS: [&str; 4] = ["string", "decimal", "date", "datetime"];

pub(super) fn parse(json: &[u8], options: &ExprOptions) -> Result<Context, Failure> {
    read_context(json, options).map_err(|error| {
        let verb = match error {
            JsonError::Syntax(_) | JsonError::NotUtf8 | JsonError::NotAnObject => "are",
            _ => "cannot be used:",
        };
        Failure::Usage(format!("the variables {verb} {error}"))
    })
}

/// A variable in the form of the API. The server checks its value.
#[derive(Serialize)]
pub(super) struct NewVariable {
    /// Without it, the server chooses the type that fits: a number keeps its digits, and
    /// a text stays a text (ADR-0065).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    value: Box<RawValue>,
}

/// `name=value` is a text, and `name:type=value` has a type.
pub(super) fn of_option(option: &str) -> Result<(String, NewVariable), Failure> {
    let usage = |message: String| Failure::Usage(message);
    let (name, value) = option
        .split_once('=')
        .filter(|(name, _)| !name.is_empty())
        .ok_or_else(|| usage("--var needs the form name=value or name:type=value".into()))?;
    let (name, kind) = name.rsplit_once(':').unwrap_or((name, "string"));
    let unfit = |what: &str| usage(format!("the value of the variable '{name}' is not {what}"));
    let (kind, value) = match kind {
        "number" => ("number", json(value, |c| c == '-' || c.is_ascii_digit())),
        "bool" => ("bool", json(value, |c| matches!(c, 't' | 'f'))),
        "json" => {
            let value = json(value, |_| true).ok_or_else(|| unfit("JSON"))?;
            return Ok((name.to_owned(), NewVariable { kind: None, value }));
        }
        _ => {
            let kind = TEXTS.into_iter().find(|text| *text == kind);
            let kind = kind.ok_or_else(|| {
                // What follows can be a part of a password, as in `user:password@host`.
                let name = option.split(':').next().unwrap_or_default();
                usage(format!(
                    "the variable '{name}' has no known type behind the colon: number, decimal, bool, string, date, datetime or json. A name with a colon needs --vars-file or a type"
                ))
            })?;
            (kind, to_raw_value(value).ok())
        }
    };
    let value = value.ok_or_else(|| unfit(&format!("a {kind}")))?;
    let kind = Some(kind);
    Ok((name.to_owned(), NewVariable { kind, value }))
}

/// `text` if it is JSON that begins in this way.
fn json(text: &str, begins: impl Fn(char) -> bool) -> Option<Box<RawValue>> {
    let value: Box<RawValue> = serde_json::from_str(text).ok()?;
    value.get().starts_with(begins).then_some(value)
}

/// The entries of a JSON object, in their order and with all digits.
pub(super) fn of_file(json: &[u8]) -> Result<Vec<(String, NewVariable)>, Failure> {
    let Entries(entries) = serde_json::from_slice(json).map_err(|error| {
        // Its own messages can have parts of the text.
        let (line, column) = (error.line(), error.column());
        Failure::Usage(format!(
            "the variables are not a JSON object with different names (line {line}, column {column})"
        ))
    })?;
    let variable = |(name, value)| (name, NewVariable { kind: None, value });
    Ok(entries.into_iter().map(variable).collect())
}

struct Entries(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Entries;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
                let (mut names, mut entries) = (HashSet::new(), Vec::new());
                while let Some((name, value)) = map.next_entry::<String, _>()? {
                    if !names.insert(name.clone()) {
                        return Err(A::Error::custom("a repeated name"));
                    }
                    entries.push((name, value));
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Object)
    }
}
