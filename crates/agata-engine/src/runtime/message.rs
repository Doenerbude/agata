//! A message and what its receiver has to fit (ADR-0078).

use std::collections::BTreeMap;
use std::fmt;

use agata_store_pg::message as rows;
use uuid::Uuid;

use crate::variable::{Variable, VariableValue};

/// Says who receives it, and brings variables.
///
/// `Debug` shows neither the name nor the business key, which can be personal data.
#[derive(Clone, Default)]
pub struct Message {
    /// Without blanks around it.
    pub name: String,
    pub business_key: Option<String>,
    pub instance: Option<Uuid>,
    /// Equal to variables of the process instance.
    pub correlation_variables: BTreeMap<String, Variable>,
    /// Equal to what the element sees in its own scope and in those around it, without the
    /// process instance.
    pub local_correlation_variables: BTreeMap<String, Variable>,
    /// What the message brings, see [`Command::ReceiveMessage`](crate::core::Command).
    pub variables: BTreeMap<String, Variable>,
    pub local_variables: BTreeMap<String, Variable>,
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("instance", &self.instance)
            .field("correlation_variables", &self.correlation_variables)
            .field(
                "local_correlation_variables",
                &self.local_correlation_variables,
            )
            .field("variables", &self.variables)
            .field("local_variables", &self.local_variables)
            .finish_non_exhaustive()
    }
}

impl Message {
    pub(crate) fn wanted(&self) -> rows::Wanted<'_> {
        rows::Wanted {
            name: &self.name,
            business_key: self.business_key.as_deref(),
            instance: self.instance,
            variables: values(&self.correlation_variables),
            local_variables: values(&self.local_correlation_variables),
        }
    }
}

fn values<'v>(variables: &'v BTreeMap<String, Variable>) -> Vec<rows::Value<'v>> {
    let value = |(name, variable): (&'v String, &'v Variable)| {
        // `1` and `1.0` are equal, so another variable with this value can be longer or
        // shorter.
        let points = ".0".len() * numbers(variable.stored());
        let longest = variable.json_len().saturating_add(points);
        let shortest = variable.json_len().saturating_sub(points);
        let size = |size| i64::try_from(size).unwrap_or(i64::MAX);
        rows::Value {
            name,
            kind: variable.stored().type_tag(),
            value: variable.to_stored(),
            sizes: (size(shortest), size(longest)),
            is_indexed: longest <= rows::MAX_INDEXED,
        }
    };
    variables.iter().map(value).collect()
}

/// Recursive, as deep as a [`Variable`] can be.
fn numbers(value: &VariableValue) -> usize {
    match value {
        VariableValue::Integer(_) | VariableValue::Double(_) => 1,
        VariableValue::List(items) => items.iter().map(numbers).sum(),
        VariableValue::Object(entries) => entries.iter().map(|(_, value)| numbers(value)).sum(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The API makes an integer of `1.0`, but the engine reads both.
    #[test]
    fn an_equal_value_with_another_size_is_found() {
        let list = |item: &str| {
            let list = format!("[{}]", [item; 80].join(","));
            let list = Variable::from_stored("json", &list).expect("a list");
            BTreeMap::from([("v".to_owned(), list)])
        };
        let (short, long) = (list("1"), list("1.0"));
        let [size, longer] = [&short, &long].map(|v| v["v"].json_len());
        assert!(size <= rows::MAX_INDEXED && longer > rows::MAX_INDEXED);
        for (sent, stored) in [(&short, longer), (&long, size)] {
            let [value] = &values(sent)[..] else {
                panic!("one value");
            };
            let stored = i64::try_from(stored).expect("small");
            assert!((value.sizes.0..=value.sizes.1).contains(&stored));
            assert!(!value.is_indexed);
        }
    }
}
