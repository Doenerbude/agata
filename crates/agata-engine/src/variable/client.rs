//! The form of variables for clients (ADR-0065 points 3 to 6), such as workers
//! and the REST API. It is a public interface and independent of the stored form.
//!
//! ```json
//! {"amount": {"type": "decimal", "value": "0.1234567890123456789"}}
//! ```

use std::collections::BTreeMap;

use agata_model::diagnostics::quote;
use agata_model::identifier;
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

use super::json::{Cursor, JsonError, Room, is_number, unquote};
use super::{Variable, VariableError, VariableValue, Writer, max_depth};
use crate::expr::ExprOptions;

/// How clients get numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Numbers {
    /// As JSON numbers. They can be whole numbers above 2^53, which JavaScript
    /// rounds.
    #[default]
    Json,
    /// As text, also inside of a `json` value.
    Text,
}

/// A variable as clients see it. It serializes as
/// `{"type": …, "value": …}`, with `"converted": true` if a decimal or a date
/// inside of a `json` value has become a text.
pub struct ClientVariable<'a> {
    variable: &'a VariableValue,
    numbers: Numbers,
}

impl Variable {
    pub fn to_client(&self, numbers: Numbers) -> ClientVariable<'_> {
        ClientVariable {
            variable: self.stored(),
            numbers,
        }
    }
}

impl Serialize for ClientVariable<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let converted = match self.variable {
            VariableValue::List(items) => items.iter().any(is_converted),
            VariableValue::Object(entries) => entries.iter().any(|(_, value)| is_converted(value)),
            _ => false,
        };
        let mut fields = serializer.serialize_struct("Variable", 2 + usize::from(converted))?;
        fields.serialize_field("type", self.variable.type_tag())?;
        let value = Plain {
            value: self.variable,
            numbers: self.numbers,
        };
        fields.serialize_field("value", &value)?;
        if converted {
            fields.serialize_field("converted", &true)?;
        }
        fields.end()
    }
}

/// Whether a value inside of a `json` one loses its type. The recursion is as
/// deep as the value, which is limited, as that of a [`Variable`] is.
fn is_converted(value: &VariableValue) -> bool {
    match value {
        VariableValue::Decimal(_) | VariableValue::Date(_) | VariableValue::DateTime(_) => true,
        VariableValue::List(items) => items.iter().any(is_converted),
        VariableValue::Object(entries) => entries.iter().any(|(_, value)| is_converted(value)),
        VariableValue::Null
        | VariableValue::Bool(_)
        | VariableValue::String(_)
        | VariableValue::Integer(_)
        | VariableValue::Double(_) => false,
    }
}

/// A value as plain JSON.
struct Plain<'a> {
    value: &'a VariableValue,
    numbers: Numbers,
}

impl Serialize for Plain<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let numbers = self.numbers;
        let plain = |value| Plain { value, numbers };
        let as_text = numbers == Numbers::Text;
        match self.value {
            VariableValue::Null => serializer.serialize_unit(),
            VariableValue::Bool(value) => serializer.serialize_bool(*value),
            VariableValue::Integer(integer) if as_text => serializer.collect_str(integer),
            VariableValue::Integer(integer) => serializer.serialize_i64(*integer),
            // `-0.0` becomes 0.
            VariableValue::Double(double) if as_text => {
                let double = double + 0.0;
                if double.fract() == 0.0 && double.abs() < 1e16 {
                    serializer.collect_str(&double)
                } else {
                    serializer.collect_str(&format_args!("{double:?}"))
                }
            }
            VariableValue::Double(double) => serializer.serialize_f64(double + 0.0),
            VariableValue::String(text) => serializer.serialize_str(text),
            VariableValue::Decimal(text)
            | VariableValue::Date(text)
            | VariableValue::DateTime(text) => serializer.serialize_str(text),
            VariableValue::List(items) => serializer.collect_seq(items.iter().map(plain)),
            VariableValue::Object(entries) => {
                serializer.collect_map(entries.iter().map(|(key, value)| (key, plain(value))))
            }
        }
    }
}

/// Why the variables of a client cannot be used. The messages contain no values.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{} cannot be used: {cause}", .variable.as_ref().map_or_else(|| "the variables".to_owned(), |name| format!("the variable '{name}'")))]
pub struct ClientError {
    /// The name of the variable, quoted and shortened; `None` if the error is not
    /// in one of them.
    pub variable: Option<String>,
    pub cause: JsonError,
}

/// What all variables for one command may take together. One command can get
/// several objects with variables, such as the result and the local variables of
/// a task; they share it.
#[derive(Debug)]
pub struct ReadBudget {
    left: usize,
    max: usize,
}

impl ReadBudget {
    /// `max_written` of the [`CommandLimits`](crate::core::CommandLimits) for the
    /// command.
    pub fn new(max_written: usize) -> Self {
        Self {
            left: max_written,
            max: max_written,
        }
    }
}

/// The most memory that [`read_variables`] takes for this text at once, its result
/// included. It only looks at the text once, so the caller can make room before
/// anything is built. The factors are measured (`tests/reading_memory.rs`).
pub fn reading_memory(json: &str) -> usize {
    /// Even for the smallest ones.
    const BASE: usize = 2_048;

    let (mut parts, mut in_text, mut is_escaped) = (BASE, false, false);
    for byte in json.bytes() {
        if is_escaped {
            is_escaped = false;
        } else if byte == b'"' {
            in_text = !in_text;
        } else if in_text {
            is_escaped = byte == b'\\';
        } else {
            parts = parts.saturating_add(match byte {
                // Another value of a list, a list or object, and an entry.
                b',' => 128,
                b'[' | b'{' => 170,
                b':' => 250,
                _ => 0,
            });
        }
    }
    parts.saturating_add(json.len().saturating_mul(2))
}

/// Reads `{"name": {"type": …, "value": …}}`. Without `type`, a number is
/// converted without rounding and a text stays a text. `converted` is accepted,
/// so that a client can send back what it got, and has no effect. A `decimal` is
/// a text in the form of a JSON number. Numbers from [`Numbers::Text`] cannot be
/// sent back: alone they do not fit their type, and nested ones stay text.
///
/// What is refused here because of its size would be refused by the command, too.
/// After an error, `budget` is of no use.
///
/// # Errors
///
/// [`ClientError`] if it is no such JSON, or a variable cannot be used.
pub fn read_variables(
    json: &str,
    options: &ExprOptions,
    budget: &mut ReadBudget,
) -> Result<BTreeMap<String, Variable>, ClientError> {
    let general = |cause| ClientError {
        variable: None,
        cause,
    };
    let mut cursor = Cursor::new(json).map_err(|error| general(error.into()))?;
    if !cursor.eat(b'{') {
        return Err(general(JsonError::NotAnObject));
    }
    let mut variables = BTreeMap::new();
    while cursor.more(b'}') {
        let name = unquote(cursor.raw_string()).map_err(|error| general(error.into()))?;
        cursor.eat(b':');
        let fields = cursor.skip();
        let mut writer = Writer::new(options, budget.left);
        // Like the value, the name counts for the row and for the history.
        writer.reserve(name.len().saturating_mul(2));
        let result = if variables.contains_key(&name) {
            Err(VariableError::DuplicateKey.into())
        } else {
            read_variable(&name, fields, &mut writer, options)
        };
        let variable = result.map_err(|cause| ClientError {
            variable: Some(quote(&name)),
            cause: if writer.command_exceeded() {
                JsonError::TooMuchWritten { max: budget.max }
            } else {
                cause
            },
        })?;
        budget.left = writer.command_left();
        variables.insert(name, variable);
    }
    Ok(variables)
}

/// Reads `{"type": …, "value": …}`, in any order.
fn read_variable(
    name: &str,
    mut cursor: Cursor<'_>,
    writer: &mut Writer,
    options: &ExprOptions,
) -> Result<Variable, JsonError> {
    identifier::check_exact(name, options.max_identifier_len).map_err(JsonError::Name)?;
    if !cursor.eat(b'{') {
        return Err(JsonError::NotAnObject);
    }
    let (mut kind, mut value, mut converted) = (None, None, None);
    while cursor.more(b'}') {
        let field = unquote(cursor.raw_string())?;
        cursor.eat(b':');
        let place = match field.as_str() {
            "type" => &mut kind,
            "value" => &mut value,
            "converted" => &mut converted,
            _ => return Err(JsonError::UnknownField(quote(&field))),
        };
        if place.replace(cursor.skip()).is_some() {
            return Err(VariableError::DuplicateKey.into());
        }
    }
    if let Some(mut converted) = converted
        && !matches!(converted.word(), "true" | "false")
    {
        return Err(JsonError::InvalidConverted);
    }
    let kind = kind.map(|mut kind| read_type(&mut kind)).transpose()?;
    let mut value = value.ok_or(JsonError::MissingValue)?;
    let stored = match kind {
        Some("decimal") => {
            let text = read_text("decimal", &mut value, writer)?;
            // FEEL also reads `+.5` and `007`, but clients would get them back.
            if !is_number(&text) {
                return Err(VariableError::InvalidDecimal.into());
            }
            VariableValue::Decimal(text)
        }
        Some("date") => VariableValue::Date(read_text("date", &mut value, writer)?),
        Some("datetime") => VariableValue::DateTime(read_text("datetime", &mut value, writer)?),
        kind => {
            let depth = max_depth(&options.limits);
            let stored = value.value(&mut Room::Variable(writer), depth)?;
            match kind {
                Some(kind) if kind != stored.type_tag() => return Err(JsonError::WrongType(kind)),
                _ => stored,
            }
        }
    };
    Ok(Variable::new(stored, &options.limits)?)
}

const TYPES: [&str; 8] = [
    "null", "bool", "string", "number", "decimal", "date", "datetime", "json",
];

fn read_type(cursor: &mut Cursor<'_>) -> Result<&'static str, JsonError> {
    if cursor.peek() != Some(b'"') {
        return Err(JsonError::UnknownType);
    }
    let kind = unquote(cursor.raw_string())?;
    let known = TYPES.into_iter().find(|known| *known == kind);
    known.ok_or(JsonError::UnknownType)
}

/// The text of a type that JSON does not have.
fn read_text(
    kind: &'static str,
    cursor: &mut Cursor<'_>,
    writer: &mut Writer,
) -> Result<String, JsonError> {
    if cursor.peek() != Some(b'"') {
        return Err(JsonError::WrongType(kind));
    }
    let text = unquote(cursor.raw_string())?;
    writer.value()?;
    writer.check(&text)?;
    Ok(text)
}
