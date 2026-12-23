//! Process variables and their conversion to and from FEEL values (VAR-1,
//! ENG-13; ADR-0034 points 5 to 7, ADR-0048, architecture §3.4).
//!
//! Nothing is lost silently: what cannot be converted is an error, also deep
//! inside a list or context. `max_value_depth` (ADR-0037) applies in both
//! directions. A stored value may be `max_variable_size` large (ADR-0048);
//! reading has no size limit, as input variables do not count in ADR-0037.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use agata_feel::{
    Context, Date, DateTime, LimitExceeded, Limits, List, Number, TemporalError, Value,
};

use crate::expr::ExprOptions;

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

/// The size of a value without its contents, as in `agata-feel`.
const BASE_SIZE: usize = 16;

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
        let content = match self {
            Self::Null | Self::Bool(_) | Self::Integer(_) => 0,
            Self::Double(double) => plain_len(*double),
            Self::String(text) => text.len(),
            Self::Decimal(text) | Self::Date(text) | Self::DateTime(text) => text.len(),
            Self::List(items) => items.iter().map(Self::size).fold(0, usize::saturating_add),
            Self::Object(entries) => entries
                .iter()
                .map(|(key, value)| (BASE_SIZE + key.len()).saturating_add(value.size()))
                .fold(0, usize::saturating_add),
        };
        content.saturating_add(BASE_SIZE)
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
        let max = options.max_variable_size;
        Writer { left: max, max }.store(value, options.limits.max_value_depth)
    }

    /// The FEEL value of the variable. Its size is not limited: the caller
    /// decides how much it loads.
    ///
    /// # Errors
    ///
    /// [`VariableError`] if the variable or a part of it is no valid value, or
    /// exceeds `max_value_depth`.
    pub fn to_value(&self, limits: &Limits) -> Result<Value, VariableError> {
        read(self, limits.max_value_depth)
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
        let stored = stored.into();
        let value = stored.to_value(limits)?;
        Ok(Self { stored, value })
    }

    pub fn stored(&self) -> &Arc<VariableValue> {
        &self.stored
    }

    /// What an implementation of [`agata_feel::Variables`] clones and returns.
    pub fn value(&self) -> &Value {
        &self.value
    }
}

/// The room that is left for one stored value. It is charged before anything
/// is copied, and shared parts count every time.
struct Writer {
    left: usize,
    max: usize,
}

impl Writer {
    fn charge(&mut self, bytes: usize) -> Result<(), VariableError> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or(VariableError::TooLarge { max: self.max })?;
        Ok(())
    }

    fn value(&mut self) -> Result<(), VariableError> {
        self.charge(BASE_SIZE)
    }

    fn check(&mut self, text: &str) -> Result<(), VariableError> {
        self.charge(text.len())?;
        check_text(text)
    }

    fn text(&mut self, text: &str) -> Result<String, VariableError> {
        self.check(text)?;
        Ok(text.to_owned())
    }

    fn key(&mut self, key: &str) -> Result<String, VariableError> {
        self.value()?;
        self.text(key)
    }

    /// `depth` is the number of lists and contexts that may still be opened.
    fn store(&mut self, value: &Value, depth: u32) -> Result<VariableValue, VariableError> {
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
                let mut items = Vec::new();
                for item in list.items() {
                    items.push(self.store(item, depth)?);
                }
                V::List(items)
            }
            Value::Context(context) => {
                let depth = deeper(depth)?;
                let mut entries = Vec::new();
                for (key, value) in context.entries() {
                    entries.push((self.key(key)?, self.store(value, depth)?));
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
        let double = text.parse::<f64>().ok().filter(|double| {
            double.is_finite() && format!("{double:e}").parse::<Number>().as_ref() == Ok(number)
        });
        Ok(match double {
            Some(double) => VariableValue::Double(double),
            None => VariableValue::Decimal(text),
        })
    }
}

/// The length of a finite `double` in plain notation, without writing it: it can
/// have more than 300 zeros.
fn plain_len(double: f64) -> usize {
    // At most 17 digits, such as `-1.5e-10`.
    let short = format!("{double:e}");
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
        V::Decimal(text) => {
            if text.len() > MAX_DECIMAL_LEN {
                return Err(VariableError::InvalidDecimal);
            }
            Number::parse_exact(text)
                .map_err(|_| VariableError::InvalidDecimal)?
                .into()
        }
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
            let mut values = Vec::new();
            for item in items {
                values.push(read(item, depth)?);
            }
            List::new(values).into()
        }
        V::Object(entries) => {
            let depth = deeper(depth)?;
            let mut keys = HashSet::new();
            let mut values = Vec::new();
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

/// PostgreSQL stores no U+0000 in `jsonb`.
fn check_text(text: &str) -> Result<(), VariableError> {
    if text.contains('\0') {
        return Err(VariableError::NulCharacter);
    }
    Ok(())
}

fn deeper(depth: u32) -> Result<u32, VariableError> {
    depth.checked_sub(1).ok_or(LimitExceeded::ValueDepth.into())
}
