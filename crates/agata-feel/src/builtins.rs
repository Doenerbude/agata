//! The built-in functions (DMN 1.3 §10.3.4).

use crate::eval::WarningKind;
use crate::number::Number;
use crate::temporal::{self, Date, DateTime, Now, TemporalError, Time, YearsMonthsDuration};
use crate::value::Value;

/// A built-in function: one entry of [`FUNCTIONS`].
#[derive(Debug)]
pub(crate) struct Function {
    pub(crate) name: &'static str,
    pub(crate) signatures: &'static [Signature],
    /// The value for positional arguments that one of the signatures accepts.
    run: fn(&[Value], &Now) -> Result<Value, Failure>,
}

/// The parameters of one way to call a function, named as in DMN 1.3.
#[derive(Debug)]
pub(crate) struct Signature {
    parameters: &'static [&'static str],
    /// How many of the last parameters may be left out.
    optional: usize,
    /// The last parameter may be followed by more positional arguments.
    variadic: bool,
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function {
        name: "date",
        signatures: &[
            Signature::required(&["from"]),
            Signature::required(&["year", "month", "day"]),
        ],
        run: |arguments, _| match arguments {
            [from] => date(from),
            [year, month, day] => Date::from_parts(whole(year)?, whole(month)?, whole(day)?)
                .map(Value::from)
                .ok_or(Failure::NO_VALUE),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "time",
        signatures: &[
            Signature::required(&["from"]),
            Signature {
                parameters: &["hour", "minute", "second", "offset"],
                optional: 1,
                variadic: false,
            },
        ],
        run: |arguments, _| match arguments {
            [from] => time(from),
            [hour, minute, second] => time_of(hour, minute, second, &Value::Null),
            [hour, minute, second, offset] => time_of(hour, minute, second, offset),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "date and time",
        signatures: &[
            Signature::required(&["from"]),
            Signature::required(&["date", "time"]),
        ],
        run: |arguments, _| match arguments {
            [Value::String(text)] => Ok(text.parse::<DateTime>()?.into()),
            [date, time] => date_and_time(date, time),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "duration",
        signatures: &[Signature::required(&["from"])],
        run: |arguments, _| match arguments {
            [Value::String(text)] => Ok(temporal::duration(text)?),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "years and months duration",
        signatures: &[Signature::required(&["from", "to"])],
        run: |arguments, _| match arguments {
            [from, to] => {
                Ok(YearsMonthsDuration::between(&local_date(from)?, &local_date(to)?).into())
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "now",
        signatures: &[Signature::required(&[])],
        run: |_, now| Ok(now.date_time().clone().into()),
    },
    Function {
        name: "today",
        signatures: &[Signature::required(&[])],
        run: |_, now| Ok(now.date_time().date().into()),
    },
];

/// Why named arguments fit no signature.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NameError<'a> {
    Unknown(&'a str),
    Repeated(&'a str),
    Missing(&'static str),
    /// Each is a parameter, but not of the same signature.
    Together,
}

/// For each position of the call, the index of the name in `names` that gives
/// its argument. A variadic parameter takes one argument here.
pub(crate) fn order<'a>(
    signatures: &[Signature],
    names: &[&'a str],
) -> Result<Vec<usize>, NameError<'a>> {
    for (i, &name) in names.iter().enumerate() {
        if !signatures.iter().any(|s| s.parameters.contains(&name)) {
            return Err(NameError::Unknown(name));
        }
        // All names before are different parameters, so there are few.
        if names[..i].contains(&name) {
            return Err(NameError::Repeated(name));
        }
    }
    let mut missing = None;
    for signature in signatures {
        if !names.iter().all(|n| signature.parameters.contains(n)) {
            continue;
        }
        let order: Vec<_> = signature
            .parameters
            .iter()
            .map_while(|p| names.iter().position(|n| n == p))
            .collect();
        // Only trailing parameters can be left out.
        let needed = signature.parameters.len() - signature.optional;
        if order.len() == names.len() && order.len() >= needed {
            return Ok(order);
        }
        missing = missing.or(signature.parameters.get(order.len()));
    }
    Err(missing.map_or(NameError::Together, |p| NameError::Missing(p)))
}

impl Signature {
    /// A signature whose parameters are all required.
    pub(crate) const fn required(parameters: &'static [&'static str]) -> Self {
        Self {
            parameters,
            optional: 0,
            variadic: false,
        }
    }

    fn accepts(&self, arguments: usize) -> bool {
        let count = self.parameters.len();
        arguments >= count - self.optional && (self.variadic || arguments <= count)
    }
}

impl Function {
    pub(crate) fn find(name: &str) -> Option<&'static Self> {
        FUNCTIONS.iter().find(|f| f.name == name)
    }

    pub(crate) fn accepts(&self, arguments: usize) -> bool {
        self.signatures.iter().any(|s| s.accepts(arguments))
    }

    /// The value of a call whose number of arguments is accepted.
    pub(crate) fn apply(&self, arguments: &[Value], now: &Now) -> Result<Value, Failure> {
        (self.run)(arguments, now)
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

    pub(crate) fn message(self, function: &Function) -> String {
        format!("`{}` {}", function.name, self.reason)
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

#[cfg(test)]
mod tests {
    use super::*;

    const OPTIONAL: &[Signature] = &[Signature {
        parameters: &["string", "start position", "length"],
        optional: 1,
        variadic: false,
    }];

    #[test]
    fn optional_parameters_may_be_left_out() {
        let accepted = [1, 2, 3, 4].map(|n| OPTIONAL[0].accepts(n));
        assert_eq!(accepted, [false, true, true, false]);
        let names = ["start position", "string"];
        assert_eq!(order(OPTIONAL, &names), Ok(vec![1, 0]));
        assert_eq!(
            order(OPTIONAL, &["string", "length"]),
            Err(NameError::Missing("start position"))
        );
    }

    #[test]
    fn variadic_parameters_take_more_positional_arguments() {
        let signature = Signature {
            parameters: &["list"],
            optional: 0,
            variadic: true,
        };
        let accepted = [0, 1, 2, 9].map(|n| signature.accepts(n));
        assert_eq!(accepted, [false, true, true, true]);
        assert_eq!(order(&[signature], &["list"]), Ok(vec![0]));
    }

    /// Signatures of one function may take the same number of arguments if
    /// `run` chooses by the types of the values. Named arguments get the order
    /// of the first signature that has all names, so signatures with the same
    /// names must list them in the same order.
    #[test]
    fn named_arguments_map_to_one_order() {
        for function in FUNCTIONS {
            for a in function.signatures {
                for b in function.signatures {
                    let same_names = a.parameters.len() == b.parameters.len()
                        && a.parameters.iter().all(|p| b.parameters.contains(p));
                    assert!(
                        !same_names || a.parameters == b.parameters,
                        "{}",
                        function.name
                    );
                }
            }
        }
    }
}
