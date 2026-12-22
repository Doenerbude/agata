//! The built-in functions (DMN 1.3 §10.3.4).

use crate::eval::WarningKind;
use crate::number::Number;
use crate::temporal::{self, Date, DateTime, Now, TemporalError, Time, YearsMonthsDuration};
use crate::value::Value;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Function {
    Date,
    Time,
    DateAndTime,
    Duration,
    YearsAndMonthsDuration,
    Now,
    Today,
}

impl Function {
    pub(crate) fn find(name: &str) -> Option<Self> {
        match name {
            "date" => Some(Self::Date),
            "time" => Some(Self::Time),
            "date and time" => Some(Self::DateAndTime),
            "duration" => Some(Self::Duration),
            "years and months duration" => Some(Self::YearsAndMonthsDuration),
            "now" => Some(Self::Now),
            "today" => Some(Self::Today),
            _ => None,
        }
    }

    pub(crate) fn accepts(self, arguments: usize) -> bool {
        match self {
            Self::Date => matches!(arguments, 1 | 3),
            Self::Time => matches!(arguments, 1 | 3 | 4),
            Self::DateAndTime => matches!(arguments, 1 | 2),
            Self::Duration => arguments == 1,
            Self::YearsAndMonthsDuration => arguments == 2,
            Self::Now | Self::Today => arguments == 0,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Time => "time",
            Self::DateAndTime => "date and time",
            Self::Duration => "duration",
            Self::YearsAndMonthsDuration => "years and months duration",
            Self::Now => "now",
            Self::Today => "today",
        }
    }

    /// The value of a call whose number of arguments is accepted.
    pub(crate) fn apply(self, arguments: &[Value], now: &Now) -> Result<Value, Failure> {
        match (self, arguments) {
            (Self::Now, []) => Ok(now.date_time().clone().into()),
            (Self::Today, []) => Ok(now.date_time().date().into()),
            (Self::Date, [from]) => date(from),
            (Self::Date, [year, month, day]) => {
                Date::from_parts(whole(year)?, whole(month)?, whole(day)?)
                    .map(Value::from)
                    .ok_or(Failure::NO_VALUE)
            }
            (Self::Time, [from]) => time(from),
            (Self::Time, [hour, minute, second]) => time_of(hour, minute, second, &Value::Null),
            (Self::Time, [hour, minute, second, offset]) => time_of(hour, minute, second, offset),
            (Self::DateAndTime, [Value::String(text)]) => Ok(text.parse::<DateTime>()?.into()),
            (Self::DateAndTime, [date, time]) => date_and_time(date, time),
            (Self::Duration, [Value::String(text)]) => Ok(temporal::duration(text)?),
            (Self::YearsAndMonthsDuration, [from, to]) => {
                Ok(YearsMonthsDuration::between(&local_date(from)?, &local_date(to)?).into())
            }
            _ => Err(Failure::TYPE),
        }
    }
}

/// Why a call has no value. It never holds the text of an argument.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Failure {
    pub(crate) kind: WarningKind,
    reason: &'static str,
}

impl Failure {
    const TYPE: Self = Self {
        kind: WarningKind::TypeMismatch,
        reason: "does not accept arguments of these types",
    };
    const NO_VALUE: Self = Self {
        kind: WarningKind::NoResult,
        reason: "has no value for these arguments",
    };

    pub(crate) fn message(self, function: Function) -> String {
        format!("`{}` {}", function.name(), self.reason)
    }
}

impl From<TemporalError> for Failure {
    fn from(e: TemporalError) -> Self {
        let reason = match e {
            TemporalError::Invalid => "cannot read this text",
            TemporalError::OutOfRange => "reads a value that is out of range",
        };
        Self {
            kind: WarningKind::NoResult,
            reason,
        }
    }
}

fn date(from: &Value) -> Result<Value, Failure> {
    Ok(match from {
        Value::String(text) => text.parse::<Date>()?.into(),
        Value::Date(date) => date.clone().into(),
        Value::DateTime(value) => value.date().into(),
        _ => return Err(Failure::TYPE),
    })
}

fn time(from: &Value) -> Result<Value, Failure> {
    Ok(match from {
        Value::String(text) => text.parse::<Time>()?.into(),
        Value::Time(time) => time.clone().into(),
        Value::Date(_) => Time::midnight_utc().into(),
        Value::DateTime(value) => value.time().into(),
        _ => return Err(Failure::TYPE),
    })
}

/// The date of `date` at the time, and in the zone, of `time`.
fn date_and_time(date: &Value, time: &Value) -> Result<Value, Failure> {
    let Value::Time(time) = time else {
        return Err(Failure::TYPE);
    };
    DateTime::on(&local_date(date)?, time)
        .map(Value::from)
        .ok_or(Failure::NO_VALUE)
}

/// The date of a date or of a date and time, whatever its zone.
fn local_date(value: &Value) -> Result<Date, Failure> {
    match value {
        Value::Date(date) => Ok(date.clone()),
        Value::DateTime(value) => Ok(value.date()),
        _ => Err(Failure::TYPE),
    }
}

fn time_of(hour: &Value, minute: &Value, second: &Value, offset: &Value) -> Result<Value, Failure> {
    let offset = match offset {
        Value::Null => None,
        Value::DaysTimeDuration(offset) => Some(offset),
        _ => return Err(Failure::TYPE),
    };
    Time::from_parts(whole(hour)?, whole(minute)?, nanoseconds(second)?, offset)
        .map(Value::from)
        .ok_or(Failure::NO_VALUE)
}

/// A number of seconds, not negative, as whole nanoseconds. A finer fraction
/// is cut off.
fn nanoseconds(value: &Value) -> Result<i128, Failure> {
    let Value::Number(seconds) = value else {
        return Err(Failure::TYPE);
    };
    if *seconds < Number::zero() {
        return Err(Failure::NO_VALUE);
    }
    seconds
        .checked_mul(&Number::from(1_000_000_000))
        .and_then(|n| n.trunc_to_i128())
        .ok_or(Failure::NO_VALUE)
}

/// A number argument without a fraction.
fn whole(value: &Value) -> Result<i64, Failure> {
    match value {
        Value::Number(n) => n.to_i64().ok_or(Failure::NO_VALUE),
        _ => Err(Failure::TYPE),
    }
}
