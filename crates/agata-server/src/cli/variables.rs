//! Variables for `agata feel`, from untrusted JSON (NFR-15).
//!
//! `serde_json::Value` would turn numbers into `f64` and drop repeated keys.
//! So `serde_json` only checks the syntax, and a cursor builds the values in
//! one more pass.

use std::sync::Arc;

use agata_engine::expr::ExprOptions;
use agata_engine::feel::{Context, LimitExceeded, Limits, List, Value};
use agata_engine::variable::{VariableError, VariableValue};
use serde::de::IgnoredAny;

use super::Failure;

/// What a value counts without its contents, as in the engine.
const BASE_SIZE: usize = 16;

pub(super) fn parse(json: &[u8], options: &ExprOptions) -> Result<Context, Failure> {
    let usage = |problem: String| Failure::Usage(format!("the variables are {problem}"));
    let invalid =
        |error: VariableError| Failure::Usage(format!("the variables cannot be used: {error}"));
    let not_json = |error: serde_json::Error| usage(format!("not valid JSON: {error}"));
    let max = options.max_variable_size;
    if json.len() > max {
        return Err(invalid(VariableError::TooLarge { max }));
    }
    let text = std::str::from_utf8(json).map_err(|_| usage("not UTF-8".to_owned()))?;
    // PowerShell writes a byte order mark, which RFC 8259 allows to ignore.
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    // This neither recurses nor builds anything.
    serde_json::from_str::<IgnoredAny>(text).map_err(not_json)?;
    let mut cursor = Cursor {
        rest: text,
        limits: &options.limits,
        left: max,
        max,
    };
    if cursor.peek() != Some(b'{') {
        return Err(usage("not a JSON object".to_owned()));
    }
    match cursor.value(options.limits.max_value_depth) {
        Ok(Value::Context(context)) => Ok(context),
        Ok(_) => Err(usage("not a JSON object".to_owned())),
        Err(ReadError::Json(error)) => Err(not_json(error)),
        Err(ReadError::Variable(error)) => Err(invalid(error)),
    }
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

impl From<VariableError> for ReadError {
    fn from(error: VariableError) -> Self {
        Self::Variable(error)
    }
}

/// Reads JSON whose syntax is known to be valid.
///
/// The size is that of the JSON text plus a fixed part for each value, and is
/// charged before a value is built, so that many small ones cannot fill the
/// memory.
struct Cursor<'a> {
    rest: &'a str,
    limits: &'a Limits,
    left: usize,
    max: usize,
}

impl<'a> Cursor<'a> {
    fn charge(&mut self, bytes: usize) -> Result<(), ReadError> {
        let left = self.left.checked_sub(bytes);
        self.left = left.ok_or(VariableError::TooLarge { max: self.max })?;
        Ok(())
    }

    /// The first byte of the next token.
    fn peek(&mut self) -> Option<u8> {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
        self.rest.as_bytes().first().copied()
    }

    /// Takes the next token if it is `token`.
    fn eat(&mut self, token: u8) -> bool {
        let found = self.peek() == Some(token);
        if found {
            self.take(1);
        }
        found
    }

    fn take(&mut self, len: usize) -> &'a str {
        let (taken, rest) = self.rest.split_at(len);
        self.rest = rest;
        taken
    }

    /// `depth` is the number of arrays and objects that may still be opened.
    fn value(&mut self, depth: u32) -> Result<Value, ReadError> {
        self.charge(BASE_SIZE)?;
        match self.peek() {
            Some(b'{') => self.object(deeper(depth)?),
            Some(b'[') => self.array(deeper(depth)?),
            Some(b'"') => Ok(Value::String(self.string()?)),
            _ => self.word(),
        }
    }

    fn object(&mut self, depth: u32) -> Result<Value, ReadError> {
        self.take(1);
        let mut entries = Vec::new();
        while !self.eat(b'}') {
            self.eat(b',');
            self.peek();
            self.charge(BASE_SIZE)?;
            let key = self.string()?;
            self.eat(b':');
            entries.push((key, self.value(depth)?));
        }
        let count = entries.len();
        let context = Context::new(entries);
        // A repeated key has only one entry.
        if context.entries().len() < count {
            return Err(VariableError::DuplicateKey.into());
        }
        Ok(context.into())
    }

    fn array(&mut self, depth: u32) -> Result<Value, ReadError> {
        self.take(1);
        let mut items = Vec::new();
        while !self.eat(b']') {
            self.eat(b',');
            items.push(self.value(depth)?);
        }
        Ok(List::new(items).into())
    }

    /// A string at the start of `rest`.
    fn string(&mut self) -> Result<Arc<str>, ReadError> {
        let bytes = self.rest.as_bytes();
        let mut end = 1;
        while bytes.get(end).is_some_and(|byte| *byte != b'"') {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        let json = self.take((end + 1).min(bytes.len()));
        self.charge(json.len())?;
        // This also rejects half of a surrogate pair.
        let text: String = serde_json::from_str(json)?;
        if text.contains('\0') {
            return Err(VariableError::NulCharacter.into());
        }
        Ok(text.into())
    }

    /// `null`, `true`, `false` or a number.
    fn word(&mut self) -> Result<Value, ReadError> {
        let end = self.rest.find([',', ']', '}', ' ', '\t', '\n', '\r']);
        let word = self.take(end.unwrap_or(self.rest.len()));
        Ok(match word {
            "null" => Value::Null,
            "true" => true.into(),
            "false" => false.into(),
            number => {
                self.charge(number.len())?;
                // The engine checks the number of digits and the range.
                VariableValue::Decimal(number.to_owned()).to_value(self.limits)?
            }
        })
    }
}

fn deeper(depth: u32) -> Result<u32, ReadError> {
    let error = VariableError::from(LimitExceeded::ValueDepth);
    Ok(depth.checked_sub(1).ok_or(error)?)
}
