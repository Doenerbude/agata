//! The context functions (DMN 1.3 §10.3.4.9, and `context`, `context put` and
//! `context merge` of later versions).
//!
//! Every key pays as in a comparison of contexts, also when an entry is copied.

use std::collections::HashMap;
use std::sync::Arc;

use super::lists::{Items, items};
use super::{Call, Failure, Function, Signature};
use crate::limits::LimitExceeded;
use crate::value::{BASE_WEIGHT, Context, Value};

pub(super) static FUNCTIONS: &[Function] = &[
    Function {
        name: "get value",
        signatures: &[Signature::required(&["m", "key"])],
        run: |arguments, call| match arguments {
            [Value::Context(context), Value::String(key)] => {
                call.steps.pay_lookup(key, context.entries().len())?;
                call.selects = true;
                context.get(key).cloned().ok_or(Failure::UNKNOWN_KEY)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "get entries",
        signatures: &[Signature::required(&["m"])],
        run: |arguments, call| match arguments {
            [Value::Context(context)] => {
                let mut result = Items::default();
                for (key, value) in context.entries() {
                    let mut entry = Entries::up_to(2);
                    entry.put(&KEY.into(), &Value::String(key.clone()), call)?;
                    entry.put(&VALUE.into(), value, call)?;
                    result.push(&entry.into(), call)?;
                }
                Ok(result.into())
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "context",
        signatures: &[Signature::required(&["entries"])],
        run: |arguments, call| match arguments {
            [entries] => context(items(entries)?, call),
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "context put",
        signatures: &[
            Signature::required(&["context", "key", "value"]),
            Signature::required(&["context", "keys", "value"]),
        ],
        run: |arguments, call| match arguments {
            [Value::Context(context), Value::List(keys), value] => {
                put(context, keys.items(), value, call)
            }
            [Value::Context(context), key, value] => {
                put(context, std::slice::from_ref(key), value, call)
            }
            _ => Err(Failure::TYPE),
        },
    },
    Function {
        name: "context merge",
        signatures: &[Signature::required(&["contexts"])],
        run: |arguments, call| match arguments {
            [contexts] => merge(items(contexts)?, call),
            _ => Err(Failure::TYPE),
        },
    },
];

/// The keys of an entry in `get entries` and `context`.
const KEY: &str = "key";
const VALUE: &str = "value";

/// A context under construction: paid for and weighed while it grows.
struct Entries {
    entries: Vec<(Arc<str>, Value)>,
    /// Where each key is in `entries`.
    positions: HashMap<Arc<str>, usize>,
    weight: u64,
    /// The most entries it can get, for the price of a key.
    most: usize,
}

impl Entries {
    fn up_to(most: usize) -> Self {
        Self {
            entries: Vec::new(),
            positions: HashMap::new(),
            weight: BASE_WEIGHT,
            most,
        }
    }

    /// Adds an entry, or replaces the value of its key and tells so.
    fn put(
        &mut self,
        key: &Arc<str>,
        value: &Value,
        call: &mut Call<'_>,
    ) -> Result<bool, LimitExceeded> {
        call.pay(1)?;
        call.steps.pay_lookup(key, self.most)?;
        let position = self.positions.get(key).copied();
        let weight = match position {
            // Saturated weights are over any limit before this.
            Some(i) => self.weight.saturating_sub(self.entries[i].1.weight()),
            None => self
                .weight
                .saturating_add(BASE_WEIGHT.saturating_add(key.len() as u64)),
        };
        self.weight = weight.saturating_add(value.weight());
        if self.weight > call.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight);
        }
        match position {
            Some(i) => self.entries[i].1 = value.clone(),
            None => {
                self.positions.insert(key.clone(), self.entries.len());
                self.entries.push((key.clone(), value.clone()));
            }
        }
        Ok(position.is_some())
    }
}

impl From<Entries> for Value {
    fn from(entries: Entries) -> Self {
        Context::new(entries.entries).into()
    }
}

/// The context of entries such as `{key: "a", value: 1}`. No key may repeat.
fn context(entries: &[Value], call: &mut Call<'_>) -> Result<Value, Failure> {
    let mut result = Entries::up_to(entries.len());
    for entry in entries {
        call.pay(1)?;
        let Value::Context(entry) = entry else {
            return Err(Failure::TYPE);
        };
        call.steps.pay_lookup(KEY, entry.entries().len())?;
        call.steps.pay_lookup(VALUE, entry.entries().len())?;
        let (Some(Value::String(key)), Some(value)) = (entry.get(KEY), entry.get(VALUE)) else {
            return Err(Failure::TYPE);
        };
        if result.put(key, value, call)? {
            return Err(Failure::NO_VALUE);
        }
    }
    Ok(result.into())
}

/// `context` with a new value where the path of `keys` leads. All but the last
/// key must exist and hold a context.
fn put(
    context: &Context,
    keys: &[Value],
    value: &Value,
    call: &mut Call<'_>,
) -> Result<Value, Failure> {
    let Some((last, path)) = keys.split_last() else {
        return Err(Failure::NO_VALUE);
    };
    // The contexts on the path with the key to change in each. It ends at the
    // first value that is no context, so it is no longer than the value is deep.
    let mut open = Vec::new();
    let mut inner = context;
    for key in path {
        call.pay(1)?;
        let key = self::key(key)?;
        call.steps.pay_lookup(key, inner.entries().len())?;
        open.push((inner, key));
        inner = match inner.get(key) {
            Some(Value::Context(next)) => next,
            Some(_) => return Err(Failure::TYPE),
            None => return Err(Failure::UNKNOWN_KEY),
        };
    }
    open.push((inner, key(last)?));
    let mut value = value.clone();
    for (context, key) in open.into_iter().rev() {
        let mut result = Entries::up_to(context.entries().len().saturating_add(1));
        for (key, value) in context.entries() {
            result.put(key, value, call)?;
        }
        result.put(key, &value, call)?;
        value = result.into();
        if value.depth() > call.limits.max_value_depth {
            return Err(LimitExceeded::ValueDepth.into());
        }
    }
    Ok(value)
}

fn key(value: &Value) -> Result<&Arc<str>, Failure> {
    match value {
        Value::String(key) => Ok(key),
        _ => Err(Failure::TYPE),
    }
}

/// All entries; the last value of a key wins, at the place of the first.
fn merge(contexts: &[Value], call: &mut Call<'_>) -> Result<Value, Failure> {
    call.pay(contexts.len())?;
    let mut most = 0_usize;
    for context in contexts {
        let Value::Context(context) = context else {
            return Err(Failure::TYPE);
        };
        most = most.saturating_add(context.entries().len());
    }
    let mut result = Entries::up_to(most);
    for context in contexts {
        if let Value::Context(context) = context {
            for (key, value) in context.entries() {
                result.put(key, value, call)?;
            }
        }
    }
    Ok(result.into())
}
