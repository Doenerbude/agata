//! Process variables and their conversion to and from FEEL values (VAR-1,
//! ENG-13; ADR-0034 points 5 to 7, ADR-0048, architecture §3.4).
//!
//! Nothing is lost silently: what cannot be converted is an error, also deep
//! inside a list or context. The depth and weight [`Limits`] of ADR-0037 apply
//! in both directions.

use std::collections::HashSet;

use agata_feel::{
    Context, Date, DateTime, LimitExceeded, Limits, List, Number, TemporalError, Value,
};

/// The value of a process variable, with its type.
///
/// Numbers and dates that are held as text are checked by
/// [`to_value`](Self::to_value), not here. A decoder of untrusted input must
/// limit the depth of what it builds: dropping and comparing are recursive.
#[derive(Debug, Clone, PartialEq)]
pub enum VariableValue {
    Null,
    Bool(bool),
    String(String),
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
    #[error(transparent)]
    Limit(#[from] LimitExceeded),
}

/// Longer than the plain text of every FEEL number. Longer decimals are not
/// parsed, because that takes quadratic time.
const MAX_DECIMAL_LEN: usize = 6200;

/// The weight of a value without its contents, as in `agata-feel`.
const BASE_WEIGHT: u64 = 16;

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

    /// The variable that stores a FEEL value. Times and durations become
    /// ISO 8601 strings, and a date and time with a zone name keeps its offset
    /// but not the name.
    ///
    /// # Errors
    ///
    /// [`VariableError`] if the value or a part of it cannot be stored, or
    /// exceeds `max_value_depth` or `max_value_weight`.
    pub fn from_value(value: &Value, limits: &Limits) -> Result<Self, VariableError> {
        Budget::new(limits).store(value, limits.max_value_depth)
    }

    /// The FEEL value of the variable.
    ///
    /// # Errors
    ///
    /// [`VariableError`] if the variable or a part of it is no valid value, or
    /// exceeds `max_value_depth` or `max_value_weight`.
    pub fn to_value(&self, limits: &Limits) -> Result<Value, VariableError> {
        Budget::new(limits).read(self, limits.max_value_depth)
    }
}

/// The weight that is left for one conversion. It is charged before anything
/// is copied, and shared parts count every time.
struct Budget(u64);

impl Budget {
    fn new(limits: &Limits) -> Self {
        Self(limits.max_value_weight)
    }

    fn charge(&mut self, bytes: usize) -> Result<(), VariableError> {
        self.0 = self
            .0
            .checked_sub(bytes as u64)
            .ok_or(LimitExceeded::ValueWeight)?;
        Ok(())
    }

    fn value(&mut self) -> Result<(), VariableError> {
        self.charge(BASE_WEIGHT as usize)
    }

    fn text(&mut self, text: &str) -> Result<String, VariableError> {
        self.charge(text.len())?;
        if text.contains('\0') {
            return Err(VariableError::NulCharacter);
        }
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
            Value::String(text) => V::String(self.text(text)?),
            Value::Number(number) => self.number(number)?,
            Value::Date(date) => V::Date(self.text(&date.to_string())?),
            Value::DateTime(date_time) => V::DateTime(self.text(&date_time.to_iso8601())?),
            Value::Time(time) => {
                let text = time.to_iso8601().ok_or(VariableError::TimeWithZone)?;
                V::String(self.text(&text)?)
            }
            Value::DaysTimeDuration(duration) => V::String(self.text(&duration.to_string())?),
            Value::YearsMonthsDuration(duration) => V::String(self.text(&duration.to_string())?),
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
            double.is_finite() && double.to_string().parse::<Number>().as_ref() == Ok(number)
        });
        Ok(match double {
            Some(double) => VariableValue::Double(double),
            None => VariableValue::Decimal(text),
        })
    }

    fn read(&mut self, variable: &VariableValue, depth: u32) -> Result<Value, VariableError> {
        use VariableValue as V;

        self.value()?;
        Ok(match variable {
            V::Null => Value::Null,
            V::Bool(value) => Value::Boolean(*value),
            V::String(text) => {
                self.charge(text.len())?;
                text.as_str().into()
            }
            V::Integer(integer) => (*integer).into(),
            V::Double(double) => {
                if !double.is_finite() {
                    return Err(VariableError::NotFinite);
                }
                // The shortest text of a finite `f64` is always exact.
                Number::parse_exact(&double.to_string())
                    .map_err(|_| VariableError::InvalidDecimal)?
                    .into()
            }
            V::Decimal(text) => {
                self.charge(text.len())?;
                if text.len() > MAX_DECIMAL_LEN {
                    return Err(VariableError::InvalidDecimal);
                }
                Number::parse_exact(text)
                    .map_err(|_| VariableError::InvalidDecimal)?
                    .into()
            }
            V::Date(text) => {
                self.charge(text.len())?;
                text.parse::<Date>()
                    .map_err(VariableError::InvalidDate)?
                    .into()
            }
            V::DateTime(text) => {
                self.charge(text.len())?;
                text.parse::<DateTime>()
                    .map_err(VariableError::InvalidDate)?
                    .into()
            }
            V::List(items) => {
                let depth = deeper(depth)?;
                let mut values = Vec::new();
                for item in items {
                    values.push(self.read(item, depth)?);
                }
                List::new(values).into()
            }
            V::Object(entries) => {
                let depth = deeper(depth)?;
                let mut keys = HashSet::new();
                let mut values = Vec::new();
                for (key, value) in entries {
                    self.value()?;
                    self.charge(key.len())?;
                    if !keys.insert(key.as_str()) {
                        return Err(VariableError::DuplicateKey);
                    }
                    values.push((key.as_str().into(), self.read(value, depth)?));
                }
                Context::new(values).into()
            }
        })
    }
}

fn deeper(depth: u32) -> Result<u32, VariableError> {
    depth.checked_sub(1).ok_or(LimitExceeded::ValueDepth.into())
}
