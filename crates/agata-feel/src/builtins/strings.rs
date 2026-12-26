//! The string functions (DMN 1.3 §10.3.4.3). A character is a Unicode scalar
//! value; steps are paid per byte, which is never fewer.

use std::sync::Arc;

use super::{Call, Failure};
use crate::number::Number;
use crate::value::Value;

pub(super) fn length(string: &str, call: &mut Call<'_>) -> Result<Value, Failure> {
    call.pay(string.len())?;
    Ok((string.chars().count() as i64).into())
}

/// Positions count from 1, or backwards from -1; there is no position 0. A
/// start before the first character is the first one. Fractions are cut off.
pub(super) fn substring(
    string: &str,
    start: &Number,
    length: Option<&Number>,
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    call.pay(string.len())?;
    let start = whole(start);
    let skip = match start {
        0 => return Err(Failure::NO_VALUE),
        1.. => start - 1,
        _ => (string.chars().count() as i128).saturating_add(start),
    };
    let take = match length {
        None => usize::MAX,
        Some(length) if *length < Number::zero() => return Err(Failure::NO_VALUE),
        Some(length) => saturated(whole(length)),
    };
    let from = byte_of(string, saturated(skip));
    let part = &string[from..];
    copied(&part[..byte_of(part, take)], call)
}

/// The integer part. A number outside `i128` is its bound of the same sign,
/// which is beyond every string or list like the number itself.
pub(super) fn whole(number: &Number) -> i128 {
    let bound = if *number < Number::zero() {
        i128::MIN
    } else {
        i128::MAX
    };
    number.trunc_to_i128().unwrap_or(bound)
}

/// Where the character at `index` starts, or the end of the string.
fn byte_of(string: &str, index: usize) -> usize {
    string
        .char_indices()
        .nth(index)
        .map_or(string.len(), |(i, _)| i)
}

/// A copy of a part of a string, if it is not too large.
fn copied(part: &str, call: &mut Call<'_>) -> Result<Value, Failure> {
    call.check_string(part.len())?;
    Ok(part.into())
}

/// A count of characters or elements: 0 if negative, at most `usize::MAX`.
pub(super) fn saturated(n: i128) -> usize {
    usize::try_from(n.max(0)).unwrap_or(usize::MAX)
}

/// A test of a string against a part to look for. The search takes linear
/// time.
pub(super) fn test(
    arguments: &[Value],
    call: &mut Call<'_>,
    test: fn(&str, &str) -> bool,
) -> Result<Value, Failure> {
    let (string, part) = with_match(arguments, call)?;
    Ok(test(string, part).into())
}

/// The part of a string before or after a match.
pub(super) fn cut(
    arguments: &[Value],
    call: &mut Call<'_>,
    cut: for<'a> fn(&'a str, &str) -> &'a str,
) -> Result<Value, Failure> {
    let (string, part) = with_match(arguments, call)?;
    copied(cut(string, part), call)
}

/// The two strings of a function that looks for one in the other, paid for.
fn with_match<'a>(
    arguments: &'a [Value],
    call: &mut Call<'_>,
) -> Result<(&'a str, &'a str), Failure> {
    let [Value::String(string), Value::String(part)] = arguments else {
        return Err(Failure::TYPE);
    };
    call.pay(string.len().saturating_add(part.len()))?;
    Ok((string, part))
}

pub(super) fn upper_case(string: &str, call: &mut Call<'_>) -> Result<Value, Failure> {
    call.pay(string.len())?;
    // A character may become longer, so the result is measured first.
    let mapped = string.chars().flat_map(char::to_uppercase);
    call.check_string(mapped.map(char::len_utf8).sum())?;
    Ok(Value::String(string.to_uppercase().into()))
}

pub(super) fn lower_case(string: &str, call: &mut Call<'_>) -> Result<Value, Failure> {
    call.pay(string.len())?;
    let mapped = string.chars().flat_map(char::to_lowercase);
    call.check_string(mapped.map(char::len_utf8).sum())?;
    Ok(Value::String(string.to_lowercase().into()))
}

/// Null entries are left out, and a single string is a list of one. A
/// delimiter, prefix or suffix that is null is empty.
pub(super) fn join(
    list: &Value,
    [delimiter, prefix, suffix]: [&Value; 3],
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    let items = match list {
        Value::List(list) => list.items(),
        Value::String(_) => std::slice::from_ref(list),
        _ => return Err(Failure::TYPE),
    };
    let [delimiter, prefix, suffix] = [text(delimiter)?, text(prefix)?, text(suffix)?];
    let mut joined = String::new();
    append(&mut joined, &prefix, call)?;
    let mut first = true;
    for item in items {
        call.pay(1)?;
        let item = match item {
            Value::Null => continue,
            Value::String(item) => item,
            _ => return Err(Failure::TYPE),
        };
        if !first {
            append(&mut joined, &delimiter, call)?;
        }
        append(&mut joined, item, call)?;
        first = false;
    }
    append(&mut joined, &suffix, call)?;
    Ok(Value::String(joined.into()))
}

fn text(value: &Value) -> Result<Arc<str>, Failure> {
    match value {
        Value::Null => Ok("".into()),
        Value::String(text) => Ok(text.clone()),
        _ => Err(Failure::TYPE),
    }
}

fn append(out: &mut String, part: &str, call: &mut Call<'_>) -> Result<(), Failure> {
    call.pay(part.len())?;
    call.check_string(out.len().saturating_add(part.len()))?;
    out.push_str(part);
    Ok(())
}
