//! What a command leaves to be stored: rows and history (ADR-0056 point 2).

use std::collections::BTreeMap;

use agata_model::model::ElementIdx;
use uuid::Uuid;

use super::state::ElementInstance;
use crate::variable::Variable;

/// The rows to write, at most one change for each. What came and went within
/// the command is not in here. Applied to the old state, they give the new one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    pub instance: Option<RowChange<InstanceRow>>,
    pub elements: BTreeMap<Uuid, RowChange<ElementInstance>>,
    /// By scope and name, as in the state.
    pub variables: BTreeMap<(Uuid, String), RowChange<Variable>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowChange<T> {
    Insert(T),
    Update(T),
    Delete,
}

/// The row of the process instance itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceRow {
    pub business_key: Option<String>,
    pub start_user: Option<String>,
}

/// One step of a command. All steps of a command have the same time,
/// [`Outcome::at`](super::Outcome::at).
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryEvent {
    InstanceStarted {
        business_key: Option<String>,
        start_user: Option<String>,
    },
    VariableSet {
        scope: Uuid,
        name: String,
        value: Variable,
    },
    /// Also for an element that is only passed through.
    ElementStarted {
        id: Uuid,
        parent: Option<Uuid>,
        element: ElementIdx,
    },
    ElementEnded {
        id: Uuid,
    },
    InstanceEnded,
}

impl<T> RowChange<T> {
    /// The net change of `earlier` and then `self`.
    pub(super) fn after(self, earlier: Option<Self>) -> Option<Self> {
        match (earlier, self) {
            (Some(Self::Insert(_)), Self::Delete) => None,
            (Some(Self::Insert(_)), Self::Update(row)) => Some(Self::Insert(row)),
            (Some(Self::Delete), Self::Insert(row)) => Some(Self::Update(row)),
            (_, change) => Some(change),
        }
    }

    /// Adds the change to those of a table.
    pub(super) fn add_to<K: Ord>(self, table: &mut BTreeMap<K, Self>, key: K) {
        let earlier = table.remove(&key);
        if let Some(change) = self.after(earlier) {
            table.insert(key, change);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RowChange::{Delete, Insert, Update};
    use super::*;

    #[test]
    fn changes_of_one_row_are_merged() {
        for (changes, net) in [
            (vec![Insert(1)], Some(Insert(1))),
            (vec![Insert(1), Update(2)], Some(Insert(2))),
            (vec![Insert(1), Update(2), Delete], None),
            (vec![Update(1), Update(2)], Some(Update(2))),
            (vec![Update(1), Delete], Some(Delete)),
            (vec![Delete, Insert(1)], Some(Update(1))),
            (vec![Delete, Insert(1), Delete], Some(Delete)),
        ] {
            let mut table = BTreeMap::new();
            for change in changes {
                change.add_to(&mut table, "row");
            }
            assert_eq!(table.remove("row"), net);
        }
    }
}
