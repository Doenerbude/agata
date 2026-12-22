//! The list functions (DMN 1.3 §10.3.4.4).
//!
//! A single value stands for a list of one. Two values that cannot be equal,
//! such as a number and a string, are different; if a comparison cannot be
//! decided, the call is `null` with a warning.

use std::cmp::Ordering;

use super::strings::{saturated, whole};
use super::{Call, Failure, Function, Signature};
use crate::limits::LimitExceeded;
use crate::number::{Number, sum};
use crate::steps::NoAnswer;
use crate::value::{BASE_WEIGHT, List, Value};

const LIST: &[Signature] = &[Signature::required(&["list"])];
/// One list, or its elements as arguments.
const ELEMENTS: &[Signature] = &[variadic(&["list"])];
const REPLACE: &[Signature] = &[Signature::required(&["list", "position", "newItem"])];

const fn variadic(parameters: &'static [&'static str]) -> Signature {
    Signature {
        parameters,
        optional: 0,
        variadic: true,
    }
}

pub(super) static FUNCTIONS: &[Function] = &[
    Function {
        name: "list contains",
        signatures: &[Signature::required(&["list", "element"])],
        run: |arguments, call| match arguments {
            [list, element] => contains(items(list)?, element, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "count",
        signatures: LIST,
        run: |arguments, _| match arguments {
            [list] => Ok((items(list)?.len() as i64).into()),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "min",
        signatures: ELEMENTS,
        run: |arguments, call| extreme(elements(arguments), Ordering::Less, call),
    },
    Function {
        name: "max",
        signatures: ELEMENTS,
        run: |arguments, call| extreme(elements(arguments), Ordering::Greater, call),
    },
    Function {
        name: "sum",
        signatures: ELEMENTS,
        run: |arguments, call| {
            let numbers = numbers(arguments, call)?;
            pay_sum(&numbers, call)?;
            let divisor = usize::from(!numbers.is_empty());
            number(sum::sum(&numbers, divisor))
        },
    },
    Function {
        name: "mean",
        signatures: ELEMENTS,
        run: |arguments, call| {
            let numbers = numbers(arguments, call)?;
            pay_sum(&numbers, call)?;
            number(sum::sum(&numbers, numbers.len()))
        },
    },
    Function {
        name: "median",
        signatures: ELEMENTS,
        run: |arguments, call| {
            let numbers = sorted(arguments, call)?;
            let middle = match numbers.len() {
                0 => return Err(Failure::NO_VALUE),
                n => &numbers[(n - 1) / 2..=n / 2],
            };
            pay_sum(middle, call)?;
            number(sum::sum(middle, middle.len()))
        },
    },
    Function {
        name: "mode",
        signatures: ELEMENTS,
        run: |arguments, call| mode(&sorted(arguments, call)?, call),
    },
    Function {
        name: "stddev",
        signatures: ELEMENTS,
        run: |arguments, call| {
            let numbers = numbers(arguments, call)?;
            // The sum of the squares has twice the digits.
            pay_sum(&numbers, call)?;
            pay_sum(&numbers, call)?;
            pay_sum(&numbers, call)?;
            number(sum::stddev(&numbers))
        },
    },
    Function {
        name: "product",
        signatures: ELEMENTS,
        run: |arguments, call| {
            let numbers = numbers(arguments, call)?;
            call.pay(numbers.len().saturating_mul(PRODUCT_STEPS))?;
            if numbers.is_empty() {
                return Err(Failure::NO_VALUE);
            }
            number(sum::product(&numbers))
        },
    },
    Function {
        name: "all",
        signatures: ELEMENTS,
        run: |arguments, call| logic(elements(arguments), false, call),
    },
    Function {
        name: "any",
        signatures: ELEMENTS,
        run: |arguments, call| logic(elements(arguments), true, call),
    },
    Function {
        name: "sublist",
        signatures: &[Signature {
            parameters: &["list", "start position", "length"],
            optional: 1,
            variadic: false,
        }],
        run: |arguments, call| match arguments {
            [list, Value::Number(start)] => sublist(items(list)?, start, None, call),
            [list, Value::Number(start), Value::Number(length)] => {
                sublist(items(list)?, start, Some(length), call)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "append",
        signatures: &[variadic(&["list", "item"])],
        run: |arguments, call| match arguments {
            [list, new @ ..] => joined(&[items(list)?, new], call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "concatenate",
        signatures: ELEMENTS,
        run: |arguments, call| joined(&lists(arguments, call)?, call),
    },
    Function {
        name: "insert before",
        signatures: REPLACE,
        run: |arguments, call| match arguments {
            [list, position, new] => {
                let (before, after) = split(items(list)?, position)?;
                joined(&[before, std::slice::from_ref(new), after], call)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "remove",
        signatures: &[Signature::required(&["list", "position"])],
        run: |arguments, call| match arguments {
            [list, position] => {
                let (before, after) = split(items(list)?, position)?;
                joined(&[before, &after[1..]], call)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "list replace",
        signatures: REPLACE,
        run: |arguments, call| match arguments {
            [list, position, new] => {
                let (before, after) = split(items(list)?, position)?;
                joined(&[before, std::slice::from_ref(new), &after[1..]], call)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "reverse",
        signatures: LIST,
        run: |arguments, call| match arguments {
            [list] => {
                let mut result = Items::default();
                for item in items(list)?.iter().rev() {
                    result.push(item, call)?;
                }
                Ok(result.into())
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "index of",
        signatures: &[Signature::required(&["list", "match"])],
        run: |arguments, call| match arguments {
            [list, wanted] => {
                let mut result = Items::default();
                for (item, position) in items(list)?.iter().zip(1_i64..) {
                    if equal(item, wanted, call)? {
                        result.push(&position.into(), call)?;
                    }
                }
                Ok(result.into())
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "union",
        signatures: ELEMENTS,
        run: |arguments, call| distinct(&lists(arguments, call)?, call),
    },
    Function {
        name: "distinct values",
        signatures: LIST,
        run: |arguments, call| match arguments {
            [list] => distinct(&[items(list)?], call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "flatten",
        signatures: LIST,
        run: |arguments, call| match arguments {
            [list] => flatten(items(list)?, call),
            _ => Err(Failure::TYPE),
        },
    },
];

/// Steps of one factor of a product, which has up to 134 digits to round.
const PRODUCT_STEPS: usize = 4;

/// Digits of a wide sum that one step pays for.
const SUM_DIGITS_PER_STEP: usize = 16;

/// A list under construction: paid for and weighed while it grows.
#[derive(Default)]
pub(super) struct Items {
    items: Vec<Value>,
    weight: u64,
}

impl Items {
    pub(super) fn push(&mut self, item: &Value, call: &mut Call<'_>) -> Result<(), LimitExceeded> {
        call.pay(1)?;
        self.weight = self.weight.saturating_add(item.weight());
        if self.weight.saturating_add(BASE_WEIGHT) > call.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight);
        }
        self.items.push(item.clone());
        Ok(())
    }
}

impl From<Items> for Value {
    fn from(items: Items) -> Self {
        List::new(items.items).into()
    }
}

/// The elements of an argument that must be a list.
pub(super) fn items(list: &Value) -> Result<&[Value], Failure> {
    match list {
        Value::List(list) => Ok(list.items()),
        Value::Null => Err(Failure::TYPE),
        single => Ok(std::slice::from_ref(single)),
    }
}

/// The elements of a call such as `min(list)` or `min(1, 2)`.
fn elements(arguments: &[Value]) -> &[Value] {
    match arguments {
        [Value::List(list)] => list.items(),
        _ => arguments,
    }
}

/// The arguments of a call such as `union(list, list)`.
fn lists<'a>(arguments: &'a [Value], call: &mut Call<'_>) -> Result<Vec<&'a [Value]>, Failure> {
    call.pay(arguments.len())?;
    arguments.iter().map(items).collect()
}

/// The elements, all of which must be numbers.
fn numbers<'a>(arguments: &'a [Value], call: &mut Call<'_>) -> Result<Vec<&'a Number>, Failure> {
    let elements = elements(arguments);
    call.pay(elements.len())?;
    let number = |element: &'a Value| match element {
        Value::Number(number) => Ok(number),
        _ => Err(Failure::TYPE),
    };
    elements.iter().map(number).collect()
}

fn sorted<'a>(arguments: &'a [Value], call: &mut Call<'_>) -> Result<Vec<&'a Number>, Failure> {
    let mut numbers = numbers(arguments, call)?;
    if let Some(rounds) = numbers.len().checked_ilog2() {
        call.pay(numbers.len().saturating_mul(rounds as usize + 1))?;
    }
    numbers.sort();
    Ok(numbers)
}

/// Pays for a sum besides the step for each number: its digits, and again for
/// each scale that is added to them.
fn pay_sum(numbers: &[&Number], call: &mut Call<'_>) -> Result<(), LimitExceeded> {
    let (span, scales) = sum::scales(numbers);
    call.pay(span / SUM_DIGITS_PER_STEP)?;
    call.pay(scales.saturating_mul(1 + span / 1024))
}

fn number(result: Option<Number>) -> Result<Value, Failure> {
    result.map(Value::from).ok_or(Failure::NO_VALUE)
}

fn equal(a: &Value, b: &Value, call: &mut Call<'_>) -> Result<bool, Failure> {
    match call.steps.equal(a, b)? {
        Ok(equal) => Ok(equal),
        Err(NoAnswer::Types) => Ok(false),
        Err(NoAnswer::Undecided(advice)) => Err(Failure::undecided(advice)),
    }
}

/// A match decides, even if another comparison has no answer, as with `in`.
fn contains(items: &[Value], element: &Value, call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut open = None;
    for item in items {
        match equal(item, element, call) {
            Ok(true) => return Ok(true.into()),
            Ok(false) => {}
            Err(why @ Failure::Null(_)) => open = open.or(Some(why)),
            Err(limit) => return Err(limit),
        }
    }
    open.map_or(Ok(false.into()), Err)
}

/// The smallest (`wanted` = less) or largest element.
fn extreme(items: &[Value], wanted: Ordering, call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut best = items.first().ok_or(Failure::NO_VALUE)?;
    // The first one is compared with itself: its type may have no order.
    for item in items {
        match call.steps.order(item, best)? {
            Ok(order) if order == wanted => best = item,
            Ok(_) => {}
            Err(NoAnswer::Types) => return Err(Failure::TYPE),
            Err(NoAnswer::Undecided(advice)) => return Err(Failure::undecided(advice)),
        }
    }
    Ok(best.clone())
}

/// The most frequent of the sorted numbers, in ascending order.
fn mode(sorted: &[&Number], call: &mut Call<'_>) -> Result<Value, Failure> {
    let runs = || sorted.chunk_by(|a, b| a == b);
    let most = runs().map(<[_]>::len).max().unwrap_or(0);
    let mut result = Items::default();
    for run in runs().filter(|run| run.len() == most) {
        result.push(&run[0].clone().into(), call)?;
    }
    Ok(result.into())
}

/// `all` (`decisive` = false) and `any` (`decisive` = true): `and` and `or`
/// over the elements, with `null` as in the ternary logic.
fn logic(items: &[Value], decisive: bool, call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut open = None;
    for item in items {
        call.pay(1)?;
        match item {
            Value::Boolean(b) if *b == decisive => return Ok(decisive.into()),
            Value::Boolean(_) => {}
            Value::Null => open = open.or(Some(Ok(Value::Null))),
            _ => open = Some(Err(Failure::TYPE)),
        }
    }
    open.unwrap_or(Ok((!decisive).into()))
}

/// Positions as in `substring`.
fn sublist(
    items: &[Value],
    start: &Number,
    length: Option<&Number>,
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    let skip = match whole(start) {
        0 => return Err(Failure::NO_VALUE),
        start @ 1.. => start - 1,
        start => (items.len() as i128).saturating_add(start),
    };
    let take = match length {
        None => usize::MAX,
        Some(length) if length.is_negative() => return Err(Failure::NO_VALUE),
        Some(length) => saturated(whole(length)),
    };
    let rest = &items[saturated(skip).min(items.len())..];
    joined(&[&rest[..take.min(rest.len())]], call)
}

/// The elements before a position, and those from it on, of which there is
/// at least one. The position must exist.
fn split<'a>(items: &'a [Value], position: &Value) -> Result<(&'a [Value], &'a [Value]), Failure> {
    let Value::Number(position) = position else {
        return Err(Failure::TYPE);
    };
    let index = match whole(position) {
        0 => return Err(Failure::NO_VALUE),
        position @ 1.. => position - 1,
        position => (items.len() as i128).saturating_add(position),
    };
    match usize::try_from(index) {
        Ok(index) if index < items.len() => Ok(items.split_at(index)),
        _ => Err(Failure::NO_VALUE),
    }
}

fn joined(parts: &[&[Value]], call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut result = Items::default();
    for item in parts.iter().copied().flatten() {
        result.push(item, call)?;
    }
    Ok(result.into())
}

/// Each value once, where it is first. Every pair may have to be compared.
fn distinct(lists: &[&[Value]], call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut result = Items::default();
    'items: for item in lists.iter().copied().flatten() {
        for seen in &result.items {
            if equal(item, seen, call)? {
                continue 'items;
            }
        }
        result.push(item, call)?;
    }
    Ok(result.into())
}

/// Without recursion: `open` holds the rest of each list that is being read.
fn flatten(items: &[Value], call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut result = Items::default();
    let mut open = vec![items.iter()];
    while let Some(items) = open.last_mut() {
        match items.next() {
            Some(Value::List(list)) => {
                call.pay(1)?;
                open.push(list.items().iter());
            }
            Some(item) => result.push(item, call)?,
            None => {
                open.pop();
            }
        }
    }
    Ok(result.into())
}
