//! Process variables and their conversion to and from FEEL values (VAR-1,
//! ENG-13; ADR-0034 points 5 to 7, ADR-0048, architecture §3.4).
//!
//! Nothing is lost silently: what cannot be converted is an error, also deep
//! inside a list or context. `max_value_depth` (ADR-0037) applies in both
//! directions, but not to what comes from the database, see
//! [`MAX_STORED_DEPTH`]. A stored value may be `max_variable_size` large (ADR-0048);
//! reading has no size limit, as input variables do not count in ADR-0037.
//!
//! Outside of the engine, a variable has two separate forms (ADR-0065): the one
//! in the database ([`Variable::to_stored`]) and the one of clients
//! ([`Variable::to_client`]).

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use agata_feel::{
    Context, Date, DateTime, LimitExceeded, Limits, List, Number, TemporalError, Value,
};

use crate::expr::ExprOptions;

mod client;
mod json;
mod stored;

pub use client::{
    ClientError, ClientVariable, Numbers, ReadBudget, read_variables, reading_memory,
};
pub use json::{JsonError, read_context};

/// The value of a process variable, with its type.
///
/// Numbers and dates that are held as text are checked by
/// [`to_value`](Self::to_value), not here. A decoder of untrusted input must
/// limit the depth of what it builds: dropping and comparing are recursive.
///
/// `Debug` shows only the type, because a variable can be sensitive (VAR-5).
#[derive(Clone, PartialEq)]
pub enum VariableValue {
    Null,
    Bool(bool),
    /// Shared with the FEEL value.
    String(Arc<str>),
    /// A `number` that fits `i64`.
    Integer(i64),
    /// Any other `number`: an `f64`, meant as its shortest decimal text.
    Double(f64),
    /// A decimal number of up to 34 significant digits, as text.
    Decimal(String),
    /// An ISO 8601 date.
    Date(String),
    /// An ISO 8601 date and time, local or with an offset.
    DateTime(String),
    /// A `json` array. Every entry keeps its type.
    List(Vec<VariableValue>),
    /// A `json` object, in the order of its entries.
    Object(Vec<(String, VariableValue)>),
}

/// Why a value cannot be converted. The messages contain no values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VariableError {
    /// A FEEL type that no variable can hold.
    #[error("a {0} cannot be stored in a variable")]
    UnsupportedType(&'static str),
    #[error("a time in a zone whose offset changes cannot be stored")]
    TimeWithZone,
    #[error("a text with the character U+0000 cannot be stored")]
    NulCharacter,
    #[error("a number is not finite")]
    NotFinite,
    #[error("a decimal is not a number of up to 34 digits in the supported range")]
    InvalidDecimal,
    #[error(transparent)]
    InvalidDate(TemporalError),
    #[error("an object has the same key twice")]
    DuplicateKey,
    #[error("the value is larger than {max} bytes")]
    TooLarge { max: usize },
    #[error("a date and time with an offset over 14 hours cannot be stored")]
    OffsetOutOfRange,
    #[error(transparent)]
    Limit(#[from] LimitExceeded),
}

/// Longer than the plain text of every FEEL number. Longer decimals are not
/// parsed, because that takes quadratic time.
const MAX_DECIMAL_LEN: usize = 6200;

/// The lists and objects in each other that a variable can have, whatever
/// [`max_value_depth`](Limits::max_value_depth) is. Every node can load such a
/// variable, so this may grow, but never shrink (ADR-0065). It leaves room on the
/// stack of 2 MiB of a thread, also in a debug build.
pub const MAX_STORED_DEPTH: u32 = 256;
const _: () = assert!(MAX_STORED_DEPTH >= 256, "rows with 256 levels exist");

/// The size of a value without its contents, as in `agata-feel`. Rows record the
/// sizes, and loading refuses larger ones, so this may shrink, but never grow.
const BASE_SIZE: usize = 16;
const _: () = assert!(BASE_SIZE <= 16, "rows with this size exist");

/// What a row, a step, and every value and key in a variable count at least
/// towards the bytes that a command writes (ADR-0059). It may shrink, but never
/// grow, as `BASE_SIZE`.
pub(crate) const MIN_WRITTEN: usize = 64;
const _: () = assert!(MIN_WRITTEN <= 64, "rows with this size exist");

impl fmt::Debug for VariableValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VariableValue({})", self.type_tag())
    }
}

impl VariableValue {
    /// The type tag of architecture §3.4.
    pub fn type_tag(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::String(_) => "string",
            Self::Integer(_) | Self::Double(_) => "number",
            Self::Decimal(_) => "decimal",
            Self::Date(_) => "date",
            Self::DateTime(_) => "datetime",
            Self::List(_) | Self::Object(_) => "json",
        }
    }

    /// The size in bytes, counted as for
    /// [`max_variable_size`](ExprOptions::max_variable_size): what
    /// [`from_value`](Self::from_value) returns has the size that it was
    /// charged. A [`Decimal`](Self::Decimal) that comes from elsewhere counts
    /// its text as stored, so `1e300` is short here, but long when a mapping
    /// copies it. Recursive, so the depth must be limited, as that of a
    /// [`Variable`] is.
    pub fn size(&self) -> usize {
        self.weigh(BASE_SIZE)
    }

    /// What the value counts towards the bytes that a command writes: like
    /// [`size`](Self::size), but at least [`MIN_WRITTEN`] for every value and
    /// every key in it (ADR-0059).
    pub(crate) fn written(&self) -> usize {
        self.weigh(MIN_WRITTEN)
    }

    /// The size with at least `min` for every value and key.
    fn weigh(&self, min: usize) -> usize {
        let own = |content: usize| content.saturating_add(BASE_SIZE).max(min);
        match self {
            Self::Null | Self::Bool(_) | Self::Integer(_) => own(0),
            Self::Double(double) => own(plain_len(*double)),
            Self::String(text) => own(text.len()),
            Self::Decimal(text) | Self::Date(text) | Self::DateTime(text) => own(text.len()),
            Self::List(items) => items
                .iter()
                .map(|item| item.weigh(min))
                .fold(own(0), usize::saturating_add),
            Self::Object(entries) => entries
                .iter()
                .map(|(key, value)| own(key.len()).saturating_add(value.weigh(min)))
                .fold(own(0), usize::saturating_add),
        }
    }

    /// The variable that stores a FEEL value. Times and durations become
    /// ISO 8601 strings, and a date and time with a zone name keeps its offset
    /// but not the name.
    ///
    /// # Errors
    ///
    /// [`VariableError`] if the value or a part of it cannot be stored, or
    /// exceeds `max_value_depth` or `max_variable_size`.
    pub fn from_value(value: &Value, options: &ExprOptions) -> Result<Self, VariableError> {
        Writer::new(options, usize::MAX).store(value, max_depth(&options.limits))
    }

    /// The FEEL value of the variable. Its size is not limited: the caller
    /// decides how much it loads.
    ///
    /// # Errors
    ///
    /// [`VariableError`] if the variable or a part of it is no valid value, or
    /// exceeds `max_value_depth`.
    pub fn to_value(&self, limits: &Limits) -> Result<Value, VariableError> {
        read(self, max_depth(limits))
    }
}

/// A process variable that expressions can read again and again: it is converted
/// once, and reading or cloning it copies nothing (ADR-0059).
///
/// `Debug` shows only the type, as for [`VariableValue`]. That of
/// [`value`](Self::value) shows everything.
#[derive(Clone, PartialEq)]
pub struct Variable {
    stored: Arc<VariableValue>,
    value: Value,
    /// [`VariableValue::size`] and [`VariableValue::written`], counted once.
    size: usize,
    written: usize,
    /// See [`Variable::json_len`].
    json_len: usize,
}

impl fmt::Debug for Variable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Variable({})", self.stored.type_tag())
    }
}

impl Variable {
    /// Checks and converts the stored value, see [`VariableValue::to_value`].
    ///
    /// # Errors
    ///
    /// As [`VariableValue::to_value`].
    pub fn new(
        stored: impl Into<Arc<VariableValue>>,
        limits: &Limits,
    ) -> Result<Self, VariableError> {
        Self::with_depth(stored.into(), max_depth(limits))
    }

    fn with_depth(stored: Arc<VariableValue>, depth: u32) -> Result<Self, VariableError> {
        let value = read(&stored, depth)?;
        Ok(Self {
            size: stored.size(),
            written: stored.written(),
            json_len: stored::json_len(&stored),
            stored,
            value,
        })
    }

    /// As [`VariableValue::size`], without counting again.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The bytes that the variable takes in its process instance under `name`:
    /// at least 64 for every value and every key in it, and the name (ADR-0059).
    /// The column `size` has this number.
    pub fn written(&self, name: &str) -> usize {
        self.written.saturating_add(name.len())
    }

    /// The bytes of the column `value` when PostgreSQL returns it as text, which
    /// is not what [`to_stored`](Self::to_stored) has written: `jsonb` writes
    /// numbers out and adds blanks. It can be far more than
    /// [`written`](Self::written), as a control character takes 6 bytes. The
    /// column `json_size` has this number, so that the memory for loading is known
    /// before.
    pub fn json_len(&self) -> usize {
        self.json_len
    }

    pub fn stored(&self) -> &Arc<VariableValue> {
        &self.stored
    }

    /// What an implementation of [`agata_feel::Variables`] clones and returns.
    pub fn value(&self) -> &Value {
        &self.value
    }
}

/// The room that is left for one stored value, which can be built from several
/// FEEL values. It is charged before anything is copied, and shared parts count
/// every time.
pub(crate) struct Writer {
    left: usize,
    max: usize,
    /// What is left of the bytes that the command may write. The value takes
    /// [`VariableValue::written`] twice, for its row and for its history.
    command_left: usize,
    /// The part of [`MIN_WRITTEN`] that the last value or key has paid for, but
    /// not used yet.
    paid: usize,
    /// Whether `command_left` was the limit that was exceeded.
    command_exceeded: bool,
}

impl Writer {
    pub(crate) fn new(options: &ExprOptions, command_left: usize) -> Self {
        let max = options.max_variable_size;
        Self {
            left: max,
            max,
            command_left,
            paid: 0,
            command_exceeded: false,
        }
    }

    /// Whether the error of this writer is the limit of the command and not
    /// that of a variable.
    pub(crate) fn command_exceeded(&self) -> bool {
        self.command_exceeded
    }

    /// Takes room of the command for something else, which counts once.
    pub(crate) fn reserve(&mut self, bytes: usize) {
        self.command_left = self.command_left.saturating_sub(bytes);
    }

    fn charge(&mut self, bytes: usize) -> Result<(), VariableError> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or(VariableError::TooLarge { max: self.max })?;
        self.charge_command(bytes.saturating_sub(self.paid))?;
        self.paid = self.paid.saturating_sub(bytes);
        Ok(())
    }

    fn charge_command(&mut self, bytes: usize) -> Result<(), VariableError> {
        let left = self.command_left.checked_sub(bytes.saturating_mul(2));
        self.command_exceeded = left.is_none();
        self.command_left = left.ok_or(VariableError::TooLarge { max: self.max })?;
        Ok(())
    }

    /// The room for a value without its contents.
    pub(crate) fn value(&mut self) -> Result<(), VariableError> {
        self.paid = 0;
        self.charge(BASE_SIZE)?;
        self.paid = MIN_WRITTEN - BASE_SIZE;
        self.charge_command(self.paid)
    }

    fn check(&mut self, text: &str) -> Result<(), VariableError> {
        self.charge(text.len())?;
        check_text(text)
    }

    fn text(&mut self, text: &str) -> Result<String, VariableError> {
        self.check(text)?;
        Ok(text.to_owned())
    }

    /// The room for a key.
    pub(crate) fn check_key(&mut self, key: &str) -> Result<(), VariableError> {
        self.value()?;
        self.check(key)
    }

    /// `depth` is the number of lists and contexts that may still be opened.
    pub(crate) fn store(
        &mut self,
        value: &Value,
        depth: u32,
    ) -> Result<VariableValue, VariableError> {
        use VariableValue as V;

        self.value()?;
        Ok(match value {
            Value::Null => V::Null,
            Value::Boolean(value) => V::Bool(*value),
            Value::String(text) => {
                self.check(text)?;
                V::String(text.clone())
            }
            Value::Number(number) => self.number(number)?,
            Value::Date(date) => V::Date(self.text(&date.to_string())?),
            Value::DateTime(date_time) => {
                let text = date_time
                    .to_iso8601()
                    .ok_or(VariableError::OffsetOutOfRange)?;
                V::DateTime(self.text(&text)?)
            }
            Value::Time(time) => {
                let text = time.to_iso8601().ok_or(VariableError::TimeWithZone)?;
                V::String(self.text(&text)?.into())
            }
            Value::DaysTimeDuration(duration) => {
                V::String(self.text(&duration.to_string())?.into())
            }
            Value::YearsMonthsDuration(duration) => {
                V::String(self.text(&duration.to_string())?.into())
            }
            Value::List(list) => {
                let depth = deeper(depth)?;
                // Exact: a doubling `Vec` has room for four at once.
                let mut items = Vec::with_capacity(list.items().len());
                for item in list.items() {
                    items.push(self.store(item, depth)?);
                }
                V::List(items)
            }
            Value::Context(context) => {
                let depth = deeper(depth)?;
                let mut entries = Vec::with_capacity(context.entries().len());
                for (key, value) in context.entries() {
                    self.check_key(key)?;
                    entries.push((key.to_string(), self.store(value, depth)?));
                }
                V::Object(entries)
            }
            other => return Err(VariableError::UnsupportedType(other.type_name())),
        })
    }

    /// ADR-0034 point 6.
    fn number(&mut self, number: &Number) -> Result<VariableValue, VariableError> {
        if let Some(integer) = number.to_i64() {
            return Ok(VariableValue::Integer(integer));
        }
        // Plain notation can be thousands of digits long.
        let text = number.to_string();
        self.charge(text.len())?;
        Ok(match exact_double(number, &text) {
            Some(double) => VariableValue::Double(double),
            None => VariableValue::Decimal(text),
        })
    }

    /// What is left of the bytes that the command may write.
    fn command_left(&self) -> usize {
        self.command_left
    }
}

/// The `f64` whose shortest text is `number`, which is written as `text`.
fn exact_double(number: &Number, text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|double| {
        double.is_finite() && format!("{double:e}").parse::<Number>().as_ref() == Ok(number)
    })
}

fn parse_decimal(text: &str) -> Result<Number, VariableError> {
    if text.len() > MAX_DECIMAL_LEN {
        return Err(VariableError::InvalidDecimal);
    }
    Number::parse_exact(text).map_err(|_| VariableError::InvalidDecimal)
}

/// The length of a finite `double` in plain notation, without writing it: it can
/// have more than 300 zeros.
fn plain_len(double: f64) -> usize {
    // At most 17 digits, such as `-1.5e-10`. `-0.0` counts as the 0 that is
    // stored.
    let short = format!("{:e}", double + 0.0);
    let Some((digits, exponent)) = short.split_once('e') else {
        return short.len();
    };
    let sign = usize::from(digits.starts_with('-'));
    let digits = digits.bytes().filter(u8::is_ascii_digit).count();
    let Ok(exponent) = exponent.parse::<i32>() else {
        return short.len();
    };
    let zeros = exponent.unsigned_abs() as usize;
    sign + if exponent < 0 {
        // `0.` and the zeros after the point.
        1 + zeros + digits
    } else if digits > zeros + 1 {
        digits + 1
    } else {
        zeros + 1
    }
}

fn read(variable: &VariableValue, depth: u32) -> Result<Value, VariableError> {
    use VariableValue as V;

    Ok(match variable {
        V::Null => Value::Null,
        V::Bool(value) => Value::Boolean(*value),
        V::String(text) => {
            check_text(text)?;
            Value::String(text.clone())
        }
        V::Integer(integer) => (*integer).into(),
        V::Double(double) => {
            if !double.is_finite() {
                return Err(VariableError::NotFinite);
            }
            // The shortest text of a finite `f64` is always exact.
            Number::parse_exact(&format!("{double:e}"))
                .map_err(|_| VariableError::InvalidDecimal)?
                .into()
        }
        V::Decimal(text) => parse_decimal(text)?.into(),
        V::Date(text) => text
            .parse::<Date>()
            .map_err(VariableError::InvalidDate)?
            .into(),
        V::DateTime(text) => {
            // The parser also reads a zone name and a date without a time.
            if text.contains('@') || !text.contains('T') {
                return Err(VariableError::InvalidDate(TemporalError::Invalid));
            }
            text.parse::<DateTime>()
                .map_err(VariableError::InvalidDate)?
                .into()
        }
        V::List(items) => {
            let depth = deeper(depth)?;
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(read(item, depth)?);
            }
            List::new(values).into()
        }
        V::Object(entries) => {
            let depth = deeper(depth)?;
            let mut keys = HashSet::new();
            let mut values = Vec::with_capacity(entries.len());
            for (key, value) in entries {
                check_text(key)?;
                if !keys.insert(key.as_str()) {
                    return Err(VariableError::DuplicateKey);
                }
                values.push((key.as_str().into(), read(value, depth)?));
            }
            Context::new(values).into()
        }
    })
}

/// The depth of a new value: never one that other nodes could not load.
pub(crate) fn max_depth(limits: &Limits) -> u32 {
    limits.max_value_depth.min(MAX_STORED_DEPTH)
}

/// PostgreSQL stores no U+0000 in `jsonb`.
fn check_text(text: &str) -> Result<(), VariableError> {
    if text.contains('\0') {
        return Err(VariableError::NulCharacter);
    }
    Ok(())
}

pub(crate) fn deeper(depth: u32) -> Result<u32, VariableError> {
    depth.checked_sub(1).ok_or(LimitExceeded::ValueDepth.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The writer takes exactly what the finished value counts, for both limits.
    #[test]
    fn the_writer_counts_like_the_finished_value() {
        use VariableValue as V;

        let long = "x".repeat(100);
        let values = [
            V::Null,
            V::Double(1e300),
            V::Decimal("0.1234567890123456789012345678901234".into()),
            V::Date("2026-01-15".into()),
            V::String("x".repeat(48).into()),
            V::String("x".repeat(49).into()),
            V::List(vec![
                V::Null,
                V::List(vec![V::String(long.as_str().into())]),
            ]),
            V::Object(vec![
                ("k".into(), V::Bool(true)),
                (long, V::List(Vec::new())),
            ]),
        ];
        let limits = Limits::default();
        for stored in values {
            let value = stored.to_value(&limits).expect("a valid value");
            let store = |size, written| {
                let options = ExprOptions {
                    max_variable_size: size,
                    ..ExprOptions::default()
                };
                let mut writer = Writer::new(&options, written);
                let result = writer.store(&value, limits.max_value_depth);
                (result.is_ok(), writer.command_exceeded())
            };
            // Once for its row and once for its history.
            let (size, written) = (stored.size(), 2 * stored.written());
            assert_eq!(store(size, written), (true, false), "{stored:?}");
            assert_eq!(store(size - 1, written), (false, false), "{stored:?}");
            assert_eq!(store(size, written - 1), (false, true), "{stored:?}");
        }
    }
}
