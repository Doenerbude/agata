//! The built-in functions (DMN 1.3 §10.3.4).

mod contexts;
mod lists;
mod numbers;
mod patterns;
mod ranges;
mod strings;
mod text;

use crate::eval::WarningKind;
use crate::limits::{LimitExceeded, Limits};
use crate::number::Number;
use crate::steps::Steps;
use crate::temporal::{self, Date, DateTime, Now, TemporalError, Time, YearsMonthsDuration};
use crate::value::{BASE_WEIGHT, Value};

pub(crate) use numbers::SERIES_STEPS;

/// A built-in function: one entry of the tables that [`functions`] lists.
#[derive(Debug)]
pub(crate) struct Function {
    pub(crate) name: &'static str,
    pub(crate) signatures: &'static [Signature],
    /// The value for positional arguments that one of the signatures accepts.
    run: fn(&[Value], &mut Call<'_>) -> Result<Value, Failure>,
}

/// What a function may use while it runs.
pub(crate) struct Call<'a> {
    pub(crate) now: &'a Now,
    pub(crate) limits: &'a Limits,
    pub(crate) steps: &'a mut Steps,
    /// The result is a part of an argument. Nothing is built, so its size does
    /// not count, as with `order.id` (ADR-0037).
    pub(crate) selects: bool,
}

impl Call<'_> {
    /// Pays before the work: one step for each element or byte of a string
    /// that the function touches.
    fn pay(&mut self, steps: usize) -> Result<(), LimitExceeded> {
        self.steps.pay(steps)
    }

    /// Checks the size of a string before it is built.
    fn check_string(&self, bytes: usize) -> Result<(), LimitExceeded> {
        if BASE_WEIGHT.saturating_add(bytes as u64) > self.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight);
        }
        Ok(())
    }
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

/// Every built-in function.
pub(crate) fn functions() -> impl Iterator<Item = &'static Function> {
    FUNCTIONS
        .iter()
        .chain(numbers::FUNCTIONS)
        .chain(patterns::FUNCTIONS)
        .chain(lists::FUNCTIONS)
        .chain(contexts::FUNCTIONS)
        .chain(ranges::FUNCTIONS)
}

static FUNCTIONS: &[Function] = &[
    Function {
        name: "date",
        signatures: &[
            Signature::required(&["from"]),
            Signature::required(&["year", "month", "day"]),
        ],
        run: |arguments, call| match arguments {
            [from] => date(from, call),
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
        run: |arguments, call| match arguments {
            [from] => time(from, call),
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
        run: |arguments, call| match arguments {
            [Value::String(text)] => {
                call.pay(text.len())?;
                Ok(text.parse::<DateTime>()?.into())
            }
            [date, time] => date_and_time(date, time),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "duration",
        signatures: &[Signature::required(&["from"])],
        run: |arguments, call| match arguments {
            [Value::String(text)] => {
                call.pay(text.len())?;
                Ok(temporal::duration(text)?)
            }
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
        run: |_, call| Ok(call.now.date_time().clone().into()),
    },
    Function {
        name: "today",
        signatures: &[Signature::required(&[])],
        run: |_, call| Ok(call.now.date_time().date().into()),
    },
    Function {
        name: "day of year",
        signatures: DATE,
        run: |arguments, _| Ok(date_of(arguments)?.day_of_year().into()),
    },
    Function {
        name: "day of week",
        signatures: DATE,
        run: |arguments, _| Ok(date_of(arguments)?.day_of_week().into()),
    },
    Function {
        name: "month of year",
        signatures: DATE,
        run: |arguments, _| Ok(date_of(arguments)?.month_of_year().into()),
    },
    Function {
        name: "week of year",
        signatures: DATE,
        run: |arguments, _| Ok(date_of(arguments)?.week_of_year().into()),
    },
    Function {
        name: "is",
        signatures: &[Signature::required(&["value1", "value2"])],
        run: |arguments, call| match arguments {
            [a, b] => Ok(call.steps.identical(a, b)?.into()),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "string",
        signatures: &[Signature::required(&["from"])],
        run: |arguments, call| match arguments {
            [from] => text::string(from, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "string length",
        signatures: &[Signature::required(&["string"])],
        run: |arguments, call| match arguments {
            [Value::String(string)] => strings::length(string, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "substring",
        signatures: &[Signature {
            parameters: &["string", "start position", "length"],
            optional: 1,
            variadic: false,
        }],
        run: |arguments, call| match arguments {
            [Value::String(string), Value::Number(start)] => {
                strings::substring(string, start, None, call)
            }
            [
                Value::String(string),
                Value::Number(start),
                Value::Number(length),
            ] => strings::substring(string, start, Some(length), call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "substring before",
        signatures: MATCH,
        run: |arguments, call| {
            strings::cut(arguments, call, |string, part| {
                string.find(part).map_or("", |i| &string[..i])
            })
        },
    },
    Function {
        name: "substring after",
        signatures: MATCH,
        run: |arguments, call| {
            strings::cut(arguments, call, |string, part| {
                string.find(part).map_or("", |i| &string[i + part.len()..])
            })
        },
    },
    Function {
        name: "upper case",
        signatures: &[Signature::required(&["string"])],
        run: |arguments, call| match arguments {
            [Value::String(string)] => strings::upper_case(string, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "lower case",
        signatures: &[Signature::required(&["string"])],
        run: |arguments, call| match arguments {
            [Value::String(string)] => strings::lower_case(string, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "contains",
        signatures: MATCH,
        run: |arguments, call| strings::test(arguments, call, |string, part| string.contains(part)),
    },
    Function {
        name: "starts with",
        signatures: MATCH,
        run: |arguments, call| {
            strings::test(arguments, call, |string, part| string.starts_with(part))
        },
    },
    Function {
        name: "ends with",
        signatures: MATCH,
        run: |arguments, call| {
            strings::test(arguments, call, |string, part| string.ends_with(part))
        },
    },
    Function {
        name: "string join",
        signatures: &[
            Signature {
                parameters: &["list", "delimiter"],
                optional: 1,
                variadic: false,
            },
            Signature::required(&["list", "delimiter", "prefix", "suffix"]),
        ],
        run: |arguments, call| match arguments {
            [list] => strings::join(list, [&Value::Null; 3], call),
            [list, delimiter] => strings::join(list, [delimiter, &Value::Null, &Value::Null], call),
            [list, delimiter, prefix, suffix] => {
                strings::join(list, [delimiter, prefix, suffix], call)
            }
            _ => Err(Failure::TYPE),
        },
    },
];

const DATE: &[Signature] = &[Signature::required(&["date"])];
const MATCH: &[Signature] = &[Signature::required(&["string", "match"])];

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
    // Two signatures may have the same names, as `before(point, range)` and
    // `before(range, point)`. Then the written order tells which one is meant.
    if signatures.iter().any(|s| s.parameters == names) {
        return Ok((0..names.len()).collect());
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
        functions().find(|f| f.name == name)
    }

    pub(crate) fn accepts(&self, arguments: usize) -> bool {
        self.signatures.iter().any(|s| s.accepts(arguments))
    }

    /// The value of a call whose number of arguments is accepted.
    pub(crate) fn apply(&self, arguments: &[Value], call: &mut Call<'_>) -> Result<Value, Failure> {
        (self.run)(arguments, call)
    }
}

/// Why a call has no value.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Failure {
    /// The call is `null` with a warning.
    Null(Reason),
    /// The evaluation stops.
    Limit(LimitExceeded),
}

/// Why a call is `null`. It never holds the text of an argument.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reason {
    pub(crate) kind: WarningKind,
    reason: &'static str,
    /// What to do about it.
    advice: Option<&'static str>,
}

impl Failure {
    const TYPE: Self = Self::Null(Reason {
        kind: WarningKind::TypeMismatch,
        reason: "does not accept arguments of these types",
        advice: None,
    });
    const NO_VALUE: Self = Self::Null(Reason {
        kind: WarningKind::NoResult,
        reason: "has no value for these arguments",
        advice: None,
    });

    const UNKNOWN_KEY: Self = Self::Null(Reason {
        kind: WarningKind::UnknownKey,
        reason: "found no such key in the context",
        advice: None,
    });

    /// Two values of one type cannot be compared.
    fn undecided(advice: &'static str) -> Self {
        Self::Null(Reason {
            kind: WarningKind::TypeMismatch,
            reason: "cannot compare these values",
            advice: Some(advice),
        })
    }
}

impl Reason {
    pub(crate) fn message(self, function: &Function) -> String {
        let message = format!("`{}` {}", function.name, self.reason);
        match self.advice {
            Some(advice) => format!("{message}: {advice}"),
            None => message,
        }
    }
}

impl From<TemporalError> for Failure {
    fn from(e: TemporalError) -> Self {
        let reason = match e {
            TemporalError::Invalid => "cannot read this text",
            TemporalError::OutOfRange => "reads a value that is out of range",
        };
        Self::Null(Reason {
            kind: WarningKind::NoResult,
            reason,
            advice: None,
        })
    }
}

impl From<LimitExceeded> for Failure {
    fn from(limit: LimitExceeded) -> Self {
        Self::Limit(limit)
    }
}

fn date(from: &Value, call: &mut Call<'_>) -> Result<Value, Failure> {
    Ok(match from {
        Value::String(text) => {
            call.pay(text.len())?;
            text.parse::<Date>()?.into()
        }
        Value::Date(date) => date.clone().into(),
        Value::DateTime(value) => value.date().into(),
        _ => return Err(Failure::TYPE),
    })
}

fn time(from: &Value, call: &mut Call<'_>) -> Result<Value, Failure> {
    Ok(match from {
        Value::String(text) => {
            call.pay(text.len())?;
            text.parse::<Time>()?.into()
        }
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

/// The date of the only argument.
fn date_of(arguments: &[Value]) -> Result<Date, Failure> {
    match arguments {
        [value] => local_date(value),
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
    /// of the signature that is written the same way, else of the first one that
    /// has all names. So signatures with the same names must list them in the
    /// same order, or have two names: then each order is one that is written.
    #[test]
    fn named_arguments_map_to_one_order() {
        for function in functions() {
            for a in function.signatures {
                for b in function.signatures {
                    let same_names = a.parameters.len() == b.parameters.len()
                        && a.parameters.iter().all(|p| b.parameters.contains(p));
                    assert!(
                        !same_names || a.parameters == b.parameters || a.parameters.len() == 2,
                        "{}",
                        function.name
                    );
                }
            }
        }
    }
}
