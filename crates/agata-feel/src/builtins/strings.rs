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
    let start = start.trunc_to_i128().ok_or(Failure::NO_VALUE)?;
    let skip = match start {
        0 => return Err(Failure::NO_VALUE),
        1.. => start - 1,
        _ => (string.chars().count() as i128).saturating_add(start),
    };
    let take = match length {
        None => usize::MAX,
        Some(length) if *length < Number::zero() => return Err(Failure::NO_VALUE),
        Some(length) => length
            .trunc_to_i128()
            .map(saturated)
            .ok_or(Failure::NO_VALUE)?,
    };
    let part: String = string.chars().skip(saturated(skip)).take(take).collect();
    Ok(Value::String(part.into()))
}

/// A count of characters: 0 if negative, at most `usize::MAX`.
fn saturated(n: i128) -> usize {
    usize::try_from(n.max(0)).unwrap_or(usize::MAX)
}

/// A function of a string and a part of it to look for. The search takes
/// linear time.
pub(super) fn with_match(
    arguments: &[Value],
    call: &mut Call<'_>,
    find: fn(&str, &str) -> Value,
) -> Result<Value, Failure> {
    let [Value::String(string), Value::String(part)] = arguments else {
        return Err(Failure::TYPE);
    };
    call.pay(string.len().saturating_add(part.len()))?;
    Ok(find(string, part))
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
