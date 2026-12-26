//! The number functions (DMN 1.3 §10.3.4.5).

use bigdecimal::RoundingMode;

use super::{Call, Failure, Function, Signature};
use crate::number::Number;
use crate::temporal;
use crate::value::Value;

/// Steps of one logarithm, exponential or fractional power: they take far
/// longer than other operations.
pub(crate) const SERIES_STEPS: usize = 100;

/// Steps of one square root or remainder.
const DIVISION_STEPS: usize = 10;

/// The scales that decimal128 can have.
const SCALES: std::ops::RangeInclusive<i128> = -6111..=6176;

const N: &[Signature] = &[Signature::required(&["n"])];
const NUMBER: &[Signature] = &[Signature::required(&["number"])];
const SCALE: &[Signature] = &[Signature::required(&["n", "scale"])];
const OPTIONAL_SCALE: &[Signature] = &[Signature {
    parameters: &["n", "scale"],
    optional: 1,
    variadic: false,
}];

pub(super) static FUNCTIONS: &[Function] = &[
    Function {
        name: "number",
        signatures: &[Signature::required(&[
            "from",
            "grouping separator",
            "decimal separator",
        ])],
        run: |arguments, call| match arguments {
            [Value::String(from), grouping, decimal] => number(from, grouping, decimal, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "decimal",
        signatures: SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::HalfEven),
    },
    Function {
        name: "floor",
        signatures: OPTIONAL_SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::Floor),
    },
    Function {
        name: "ceiling",
        signatures: OPTIONAL_SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::Ceiling),
    },
    Function {
        name: "round up",
        signatures: SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::Up),
    },
    Function {
        name: "round down",
        signatures: SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::Down),
    },
    Function {
        name: "round half up",
        signatures: SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::HalfUp),
    },
    Function {
        name: "round half down",
        signatures: SCALE,
        run: |arguments, _| rounded(arguments, RoundingMode::HalfDown),
    },
    Function {
        name: "abs",
        signatures: N,
        run: |arguments, _| match arguments {
            [value] => abs(value),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "modulo",
        signatures: &[Signature::required(&["dividend", "divisor"])],
        run: |arguments, call| match arguments {
            [Value::Number(dividend), Value::Number(divisor)] => {
                call.pay(DIVISION_STEPS)?;
                result(dividend.modulo(divisor))
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "sqrt",
        signatures: NUMBER,
        run: |arguments, call| {
            let number = one(arguments)?;
            call.pay(DIVISION_STEPS)?;
            result(number.sqrt())
        },
    },
    Function {
        name: "log",
        signatures: NUMBER,
        run: |arguments, call| {
            let number = one(arguments)?;
            call.pay(SERIES_STEPS)?;
            result(number.ln())
        },
    },
    Function {
        name: "exp",
        signatures: NUMBER,
        run: |arguments, call| {
            let number = one(arguments)?;
            call.pay(SERIES_STEPS)?;
            result(number.exp())
        },
    },
    Function {
        name: "odd",
        signatures: NUMBER,
        run: |arguments, call| {
            let number = one(arguments)?;
            call.pay(DIVISION_STEPS)?;
            remainder_of_two(number, 1)
        },
    },
    Function {
        name: "even",
        signatures: NUMBER,
        run: |arguments, call| {
            let number = one(arguments)?;
            call.pay(DIVISION_STEPS)?;
            remainder_of_two(number, 0)
        },
    },
];

fn one(arguments: &[Value]) -> Result<&Number, Failure> {
    match arguments {
        [Value::Number(number)] => Ok(number),
        _ => Err(Failure::TYPE),
    }
}

fn result(number: Option<Number>) -> Result<Value, Failure> {
    number.map(Value::from).ok_or(Failure::NO_VALUE)
}

/// A number with an optional scale, which is 0 if left out. A fraction of the
/// scale is cut off.
fn rounded(arguments: &[Value], mode: RoundingMode) -> Result<Value, Failure> {
    let (number, scale) = match arguments {
        [Value::Number(number)] => (number, 0),
        [Value::Number(number), Value::Number(scale)] => {
            let scale = scale
                .trunc_to_i128()
                .filter(|scale| SCALES.contains(scale))
                .and_then(|scale| i64::try_from(scale).ok())
                .ok_or(Failure::NO_VALUE)?;
            (number, scale)
        }
        _ => return Err(Failure::TYPE),
    };
    result(number.round_to(scale, mode))
}

fn abs(value: &Value) -> Result<Value, Failure> {
    let negative = match value {
        Value::Number(number) => {
            return Ok(Value::from(if number.is_negative() {
                -number
            } else {
                number.clone()
            }));
        }
        Value::DaysTimeDuration(duration) => duration.0.is_negative(),
        Value::YearsMonthsDuration(months) => months.0.is_negative(),
        _ => return Err(Failure::TYPE),
    };
    if !negative {
        return Ok(value.clone());
    }
    temporal::negate(value)
        .and_then(Result::ok)
        .ok_or(Failure::NO_VALUE)
}

/// Whether the remainder of a division by 2 is `remainder`. A number with a
/// fraction is neither odd nor even.
fn remainder_of_two(number: &Number, remainder: i64) -> Result<Value, Failure> {
    // The remainder of a fraction is rounded and could look whole.
    if !number.is_integer() {
        return Ok(Value::Boolean(false));
    }
    let actual = number.modulo(&Number::from(2)).ok_or(Failure::NO_VALUE)?;
    Ok(Value::Boolean(actual == Number::from(remainder)))
}

/// A number from text with the given separators.
fn number(
    text: &str,
    grouping: &Value,
    decimal: &Value,
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    let grouping = separator(grouping, &[' ', ',', '.'])?;
    let decimal = separator(decimal, &[',', '.'])?;
    if grouping.is_some() && grouping == decimal {
        return Err(Failure::NO_VALUE);
    }
    call.pay(text.len())?;
    let decimal = decimal.unwrap_or('.');
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            _ if Some(c) == grouping => {}
            _ if c == decimal => plain.push('.'),
            // A point that is neither separator.
            '.' => return Err(Failure::NO_VALUE),
            _ => plain.push(c),
        }
    }
    result(plain.parse().ok())
}

/// A separator argument: null or one of the `allowed` characters.
fn separator(value: &Value, allowed: &[char]) -> Result<Option<char>, Failure> {
    let text = match value {
        Value::Null => return Ok(None),
        Value::String(text) => text,
        _ => return Err(Failure::TYPE),
    };
    let mut characters = text.chars();
    match (characters.next(), characters.next()) {
        (Some(c), None) if allowed.contains(&c) => Ok(Some(c)),
        _ => Err(Failure::NO_VALUE),
    }
}
