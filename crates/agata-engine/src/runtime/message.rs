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
        // `1` and `1.0` are equal, so another variable with this value can be longer.
        let longest = variable.json_len() + ".0".len() * numbers(variable.stored());
        rows::Value {
            name,
            kind: variable.stored().type_tag(),
            value: variable.to_stored(),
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
