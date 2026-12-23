//! The form of variables in the database (ADR-0065 points 1 and 2).
//!
//! **Rows with this form are kept for years.** What an earlier version has
//! written must always be read as the same variable. So these may never change:
//!
//! - the names of the types in the column `type`, and of the tags `object`,
//!   `decimal`, `date` and `datetime`
//! - that an object always has exactly one tag, so that no key of a process can
//!   look like one, and that an object is an array of pairs, in their order
//! - that a `number` with a point or an exponent, or outside of `i64`, is an
//!   `f64`
//! - that every node reads [`MAX_STORED_DEPTH`] levels, which can only grow
//!
//! A new type needs a new name or tag. The samples in
//! `tests/common/stored_samples.rs` pin the form: add to them, but never change
//! one.
//!
//! `jsonb` writes numbers without an exponent, so `1e300` comes back with 301
//! digits, keeps zeros behind the point, and has no negative zero.

use std::fmt::{self, Write};

use super::json::{Cursor, JsonError, integer, unquote};
use super::{
    MAX_STORED_DEPTH, Variable, VariableValue, deeper, exact_double, parse_decimal, plain_len,
};

impl Variable {
    /// The JSON for the column `value`. The column `type` has the
    /// [`type_tag`](VariableValue::type_tag).
    pub fn to_stored(&self) -> String {
        let mut json = String::new();
        // As deep as a `Variable` can be, which is limited.
        match self.stored().as_ref() {
            // The column `type` has the type.
            VariableValue::Decimal(text)
            | VariableValue::Date(text)
            | VariableValue::DateTime(text) => push_string(&mut json, text),
            value => push(&mut json, value),
        }
        json
    }

    /// Reads the columns `type` and `value`. This does not depend on the settings
    /// of the node, so that it can go on with whatever another one has written:
    /// the depth is limited by [`MAX_STORED_DEPTH`], and the size was when the
    /// variable was set. What `jsonb` returns can be longer than what was written.
    ///
    /// A command can keep, replace and remove a variable that is deeper than
    /// `max_value_depth`. Only an expression that reads it fails, with
    /// [`LimitExceeded::ValueDepth`](agata_feel::LimitExceeded::ValueDepth).
    ///
    /// # Errors
    ///
    /// [`JsonError`] if the columns are damaged.
    pub fn from_stored(kind: &str, value: &str) -> Result<Self, JsonError> {
        let mut cursor = Cursor::new(value)?;
        let stored = match kind {
            "decimal" => VariableValue::Decimal(string(&mut cursor)?),
            "date" => VariableValue::Date(string(&mut cursor)?),
            "datetime" => VariableValue::DateTime(string(&mut cursor)?),
            "null" | "bool" | "string" | "number" | "json" => {
                let stored = read(&mut cursor, MAX_STORED_DEPTH)?;
                if stored.type_tag() != kind {
                    return Err(JsonError::Damaged);
                }
                stored
            }
            _ => return Err(JsonError::UnknownType),
        };
        Ok(Self::with_depth(stored.into(), MAX_STORED_DEPTH)?)
    }
}

/// A value inside of a `json` one.
fn push(json: &mut String, value: &VariableValue) {
    match value {
        VariableValue::Null => json.push_str("null"),
        VariableValue::Bool(true) => json.push_str("true"),
        VariableValue::Bool(false) => json.push_str("false"),
        VariableValue::Integer(integer) => put(json, format_args!("{integer}")),
        VariableValue::Double(double) => push_double(json, *double),
        VariableValue::String(text) => push_string(json, text),
        VariableValue::Decimal(text) => push_tag(json, "decimal", |json| push_string(json, text)),
        VariableValue::Date(text) => push_tag(json, "date", |json| push_string(json, text)),
        VariableValue::DateTime(text) => {
            push_tag(json, "datetime", |json| push_string(json, text));
        }
        VariableValue::List(items) => push_all(json, items, push),
        VariableValue::Object(entries) => push_tag(json, "object", |json| {
            push_all(json, entries, |json, (key, value)| {
                json.push('[');
                push_string(json, key);
                json.push(',');
                push(json, value);
                json.push(']');
            });
        }),
    }
}

fn push_tag(json: &mut String, tag: &str, content: impl FnOnce(&mut String)) {
    json.push_str("{\"");
    json.push_str(tag);
    json.push_str("\":");
    content(json);
    json.push('}');
}

fn push_all<T>(json: &mut String, items: &[T], push: impl Fn(&mut String, &T)) {
    json.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        push(json, item);
    }
    json.push(']');
}

/// See [`Variable::json_len`]. Recursive, as deep as a `Variable` can be.
pub(super) fn json_len(value: &VariableValue) -> usize {
    match value {
        VariableValue::Decimal(text)
        | VariableValue::Date(text)
        | VariableValue::DateTime(text) => string_len(text),
        value => nested_len(value),
    }
}

/// The length of what [`push`] writes, after `jsonb` has read it.
fn nested_len(value: &VariableValue) -> usize {
    let tag = |tag: &str, content: usize| "{\"\": }".len() + tag.len() + content;
    match value {
        VariableValue::Null | VariableValue::Bool(true) => 4,
        VariableValue::Bool(false) => 5,
        VariableValue::Integer(integer) => integer_len(*integer),
        // See `push_double`.
        VariableValue::Double(double) if has_point(*double) => plain_len(*double) + ".0".len(),
        VariableValue::Double(double) => plain_len(*double),
        VariableValue::String(text) => string_len(text),
        VariableValue::Decimal(text) => tag("decimal", string_len(text)),
        VariableValue::Date(text) => tag("date", string_len(text)),
        VariableValue::DateTime(text) => tag("datetime", string_len(text)),
        VariableValue::List(items) => all_len(items, nested_len),
        VariableValue::Object(entries) => {
            let pair = |(key, value): &(String, VariableValue)| {
                "[, ]".len() + string_len(key) + nested_len(value)
            };
            tag("object", all_len(entries, pair))
        }
    }
}

/// `[a, b, c]`
fn all_len<T>(items: &[T], len: impl Fn(&T) -> usize) -> usize {
    let blanks = 2 * items.len().saturating_sub(1);
    2 + blanks + items.iter().map(len).sum::<usize>()
}

fn string_len(text: &str) -> usize {
    let byte = |byte: u8| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
        0..b' ' => 6,
        _ => 1,
    };
    2 + text.bytes().map(byte).sum::<usize>()
}

fn integer_len(integer: i64) -> usize {
    let digits = integer.unsigned_abs().checked_ilog10().unwrap_or(0) as usize + 1;
    digits + usize::from(integer < 0)
}

/// Whether [`push_double`] writes a point behind a whole number.
fn has_point(double: f64) -> bool {
    double.fract() == 0.0 && double.abs() < 1e19
}

/// The shortest text. A whole number that could fit `i64` gets a point and no
/// exponent, because `jsonb` writes `1e16` like an integer.
fn push_double(json: &mut String, double: f64) {
    // `-0.0` becomes `0.0`.
    let double = double + 0.0;
    if has_point(double) {
        put(json, format_args!("{double}.0"));
    } else {
        put(json, format_args!("{double:?}"));
    }
}

/// Writes without a text of its own.
fn put(json: &mut String, text: fmt::Arguments<'_>) {
    // Writing to a `String` never fails.
    let _ = json.write_fmt(text);
}

fn push_string(json: &mut String, text: &str) {
    json.push('"');
    for c in text.chars() {
        match c {
            '"' => json.push_str("\\\""),
            '\\' => json.push_str("\\\\"),
            // JSON allows no control character of ASCII except U+007F.
            c if c < ' ' => put(json, format_args!("\\u{:04x}", u32::from(c))),
            c => json.push(c),
        }
    }
    json.push('"');
}

/// `depth` is the number of lists and objects that may still be opened, which
/// also limits the recursion.
fn read(cursor: &mut Cursor<'_>, depth: u32) -> Result<VariableValue, JsonError> {
    Ok(match cursor.peek() {
        Some(b'"') => VariableValue::String(string(cursor)?.into()),
        Some(b'[') => {
            let depth = deeper(depth)?;
            cursor.eat(b'[');
            let mut items = Vec::new();
            while cursor.more(b']') {
                items.push(read(cursor, depth)?);
            }
            VariableValue::List(items)
        }
        Some(b'{') => {
            cursor.eat(b'{');
            let tag = string(cursor)?;
            expect(cursor, b':')?;
            let value = match tag.as_str() {
                "decimal" => VariableValue::Decimal(string(cursor)?),
                "date" => VariableValue::Date(string(cursor)?),
                "datetime" => VariableValue::DateTime(string(cursor)?),
                "object" => VariableValue::Object(entries(cursor, deeper(depth)?)?),
                _ => return Err(JsonError::Damaged),
            };
            // Always exactly one tag.
            expect(cursor, b'}')?;
            value
        }
        _ => match cursor.word() {
            "null" => VariableValue::Null,
            "true" => VariableValue::Bool(true),
            "false" => VariableValue::Bool(false),
            number => read_number(number)?,
        },
    })
}

/// The pairs of an object. [`Variable::new`] finds repeated keys.
fn entries(cursor: &mut Cursor<'_>, depth: u32) -> Result<Vec<(String, VariableValue)>, JsonError> {
    expect(cursor, b'[')?;
    let mut entries = Vec::new();
    while cursor.more(b']') {
        expect(cursor, b'[')?;
        let key = string(cursor)?;
        expect(cursor, b',')?;
        entries.push((key, read(cursor, depth)?));
        expect(cursor, b']')?;
    }
    Ok(entries)
}

fn read_number(json: &str) -> Result<VariableValue, JsonError> {
    if let Some(integer) = integer(json) {
        return Ok(VariableValue::Integer(integer));
    }
    let number = parse_decimal(json)?;
    // Another number would have been stored as a `decimal`.
    let double = exact_double(&number, json).ok_or(JsonError::Damaged)?;
    Ok(VariableValue::Double(double + 0.0))
}

fn string(cursor: &mut Cursor<'_>) -> Result<String, JsonError> {
    if cursor.peek() != Some(b'"') {
        return Err(JsonError::Damaged);
    }
    Ok(unquote(cursor.raw_string())?)
}

fn expect(cursor: &mut Cursor<'_>, token: u8) -> Result<(), JsonError> {
    if cursor.eat(token) {
        Ok(())
    } else {
        Err(JsonError::Damaged)
    }
}
