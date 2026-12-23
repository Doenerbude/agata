//! Reading untrusted JSON as variables (NFR-15, ADR-0065).
//!
//! `serde_json::Value` would turn numbers into `f64` and drop repeated keys.
//! So `serde_json` only checks the syntax, and a [`Cursor`] builds the values
//! in one more pass.

use std::collections::HashSet;
use std::sync::Arc;

use agata_feel::{Context, Value};
use agata_model::identifier::IdentifierError;
use serde::de::IgnoredAny;

use super::{
    BASE_SIZE, VariableError, VariableValue, Writer, check_text, deeper, max_depth, parse_decimal,
};
use crate::expr::ExprOptions;

/// Why JSON cannot be read. The messages contain no values.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum JsonError {
    #[error("not valid JSON: {0}")]
    Syntax(Arc<serde_json::Error>),
    #[error("not UTF-8")]
    NotUtf8,
    #[error("not a JSON object")]
    NotAnObject,
    #[error("the type is unknown")]
    UnknownType,
    #[error("the value does not fit the type '{0}'")]
    WrongType(&'static str),
    /// Only in the stored form.
    #[error("not the stored form of a variable")]
    Damaged,
    #[error("the field 'value' is missing")]
    MissingValue,
    /// The name is quoted and shortened.
    #[error("the field '{0}' is unknown")]
    UnknownField(String),
    #[error("the field 'converted' must be true or false")]
    InvalidConverted,
    #[error("the name cannot be used: {0}")]
    Name(IdentifierError),
    /// A command with these variables would exceed
    /// [`max_written`](crate::core::CommandLimits::max_written).
    #[error("the variables write more than {max} bytes")]
    TooMuchWritten { max: usize },
    /// The JSON is valid, but a value in it cannot be used.
    #[error(transparent)]
    Variable(#[from] VariableError),
}

impl From<serde_json::Error> for JsonError {
    fn from(error: serde_json::Error) -> Self {
        Self::Syntax(Arc::new(error))
    }
}

/// The FEEL context of a plain JSON object, in which a text stays a text. All
/// of it has the limits of one variable, `max_value_depth` and
/// `max_variable_size`; the size is that of the JSON text and 16 bytes for each
/// value and key.
///
/// # Errors
///
/// [`JsonError`] if it is no JSON object, or a value in it cannot be used.
pub fn read_context(json: &[u8], options: &ExprOptions) -> Result<Context, JsonError> {
    let max = options.max_variable_size;
    if json.len() > max {
        return Err(VariableError::TooLarge { max }.into());
    }
    let text = std::str::from_utf8(json).map_err(|_| JsonError::NotUtf8)?;
    // PowerShell writes a byte order mark, which RFC 8259 allows to ignore.
    let mut cursor = Cursor::new(text.strip_prefix('\u{FEFF}').unwrap_or(text))?;
    if cursor.peek() != Some(b'{') {
        return Err(JsonError::NotAnObject);
    }
    let mut room = Room::Text { left: max, max };
    let object = cursor.value(&mut room, max_depth(&options.limits))?;
    match object.to_value(&options.limits)? {
        Value::Context(context) => Ok(context),
        _ => Err(JsonError::NotAnObject),
    }
}

/// What the values may take. It is charged before they are kept, so that many
/// small ones cannot fill the memory.
pub(super) enum Room<'a> {
    /// Counted as the JSON text, and [`BASE_SIZE`] for each value and key.
    Text { left: usize, max: usize },
    /// Counted as the variable that is built.
    Variable(&'a mut Writer),
}

impl Room<'_> {
    /// A value or key without its contents.
    fn value(&mut self) -> Result<(), VariableError> {
        match self {
            Self::Text { .. } => self.json(BASE_SIZE),
            Self::Variable(writer) => writer.value(),
        }
    }

    /// The JSON text of a string or number.
    fn json(&mut self, bytes: usize) -> Result<(), VariableError> {
        if let Self::Text { left, max } = self {
            let rest = left.checked_sub(bytes);
            *left = rest.ok_or(VariableError::TooLarge { max: *max })?;
        }
        Ok(())
    }

    fn string(&mut self, text: &str) -> Result<(), VariableError> {
        match self {
            Self::Text { .. } => check_text(text),
            Self::Variable(writer) => writer.check(text),
        }
    }
}

/// Reads JSON whose syntax is known to be valid.
pub(super) struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    /// Checks the syntax of `text`.
    pub(super) fn new(text: &'a str) -> Result<Self, serde_json::Error> {
        // This neither recurses nor builds anything.
        serde_json::from_str::<IgnoredAny>(text)?;
        Ok(Self { rest: text })
    }

    /// The first byte of the next token.
    pub(super) fn peek(&mut self) -> Option<u8> {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
        self.rest.as_bytes().first().copied()
    }

    /// Takes the next token if it is `token`.
    pub(super) fn eat(&mut self, token: u8) -> bool {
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

    /// Whether the object or array that ends with `close` has another entry,
    /// which is then the next token.
    pub(super) fn more(&mut self, close: u8) -> bool {
        if self.eat(close) {
            return false;
        }
        self.eat(b',');
        true
    }

    /// The JSON text of the string that is the next token.
    pub(super) fn raw_string(&mut self) -> &'a str {
        self.peek();
        let bytes = self.rest.as_bytes();
        let mut end = 1;
        while bytes.get(end).is_some_and(|byte| *byte != b'"') {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        self.take((end + 1).min(bytes.len()))
    }

    /// The JSON text of the `null`, `true`, `false` or number that is the next
    /// token.
    pub(super) fn word(&mut self) -> &'a str {
        self.peek();
        let end = self.rest.find([',', ']', '}', ' ', '\t', '\n', '\r']);
        self.take(end.unwrap_or(self.rest.len()))
    }

    /// Skips a value without recursion, and returns a cursor for it.
    pub(super) fn skip(&mut self) -> Self {
        self.peek();
        let start = self.rest;
        let mut open = 0_usize;
        loop {
            match self.peek() {
                Some(b'{' | b'[') => {
                    open += 1;
                    self.take(1);
                }
                Some(b'}' | b']') => {
                    open = open.saturating_sub(1);
                    self.take(1);
                }
                Some(b',' | b':') => {
                    self.take(1);
                }
                Some(b'"') => {
                    self.raw_string();
                }
                Some(_) => {
                    self.word();
                }
                None => break,
            }
            if open == 0 {
                break;
            }
        }
        let len = start.len() - self.rest.len();
        Self {
            rest: start.split_at(len).0,
        }
    }

    /// Plain JSON. A number is converted without rounding (ADR-0034), and a text
    /// stays a text. `depth` is the number of arrays and objects that may still
    /// be opened, which also limits the recursion.
    pub(super) fn value(
        &mut self,
        room: &mut Room<'_>,
        depth: u32,
    ) -> Result<VariableValue, JsonError> {
        room.value()?;
        Ok(match self.peek() {
            Some(b'{') => VariableValue::Object(self.object(room, deeper(depth)?)?),
            Some(b'[') => {
                let depth = deeper(depth)?;
                self.take(1);
                let mut items = Vec::new();
                while self.more(b']') {
                    items.push(self.value(room, depth)?);
                }
                VariableValue::List(items)
            }
            Some(b'"') => VariableValue::String(self.string(room)?.into()),
            _ => match self.word() {
                "null" => VariableValue::Null,
                "true" => VariableValue::Bool(true),
                "false" => VariableValue::Bool(false),
                number => read_number(number, room)?,
            },
        })
    }

    fn object(
        &mut self,
        room: &mut Room<'_>,
        depth: u32,
    ) -> Result<Vec<(String, VariableValue)>, JsonError> {
        self.take(1);
        let mut entries = Vec::new();
        while self.more(b'}') {
            room.value()?;
            let key = self.string(room)?;
            self.eat(b':');
            entries.push((key, self.value(room, depth)?));
        }
        let mut keys = HashSet::with_capacity(entries.len());
        if !entries.iter().all(|(key, _)| keys.insert(key.as_str())) {
            return Err(VariableError::DuplicateKey.into());
        }
        Ok(entries)
    }

    fn string(&mut self, room: &mut Room<'_>) -> Result<String, JsonError> {
        let json = self.raw_string();
        room.json(json.len())?;
        let text = unquote(json)?;
        room.string(&text)?;
        Ok(text)
    }
}

/// The text of a JSON string. Half of a surrogate pair is an error, which the
/// check of the syntax does not find.
pub(super) fn unquote(json: &str) -> Result<String, serde_json::Error> {
    serde_json::from_str(json)
}

fn read_number(json: &str, room: &mut Room<'_>) -> Result<VariableValue, JsonError> {
    room.json(json.len())?;
    if let Some(integer) = integer(json) {
        return Ok(VariableValue::Integer(integer));
    }
    Ok(match room {
        // A short number can have thousands of digits when it is written out, and
        // that is not counted here. As a FEEL value, it is the same.
        Room::Text { .. } => VariableValue::Decimal(json.to_owned()),
        Room::Variable(writer) => writer.number(&parse_decimal(json)?)?,
    })
}

/// Whether `text` is a number as JSON writes it.
pub(super) fn is_number(text: &str) -> bool {
    // Neither blanks nor another value.
    text.starts_with(|c: char| c == '-' || c.is_ascii_digit())
        && text.ends_with(|c: char| c.is_ascii_digit())
        && serde_json::from_str::<IgnoredAny>(text).is_ok()
}

/// A JSON number that is written as a whole number and fits `i64`.
pub(super) fn integer(json: &str) -> Option<i64> {
    json.parse().ok()
}
