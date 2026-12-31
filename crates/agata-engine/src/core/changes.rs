//! What a command leaves to be stored: rows and history (ADR-0056 point 2).

use std::collections::BTreeMap;
use std::fmt;

use agata_feel::Warning;
use agata_model::expr::ExprId;
use agata_model::model::{ElementIdx, FlowIdx};
use uuid::Uuid;

use super::state::{ElementInstance, hidden};
use super::tasks::{ExternalTaskRow, Field, JobRow, UserTaskRow};
use super::variables::Direction;
use crate::variable::Variable;

/// The rows to write, at most one change for each. What came and went within
/// the command is not in here. Applied to the old state, they give the new one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    pub instance: Option<RowChange<InstanceRow>>,
    pub elements: BTreeMap<Uuid, RowChange<ElementInstance>>,
    /// By element instance, which is in [`elements`](Self::elements), too. A
    /// task is only created and deleted here: who claims or locks it is not
    /// known to the core, so it is not in the state either.
    pub external_tasks: BTreeMap<Uuid, RowChange<ExternalTaskRow>>,
    /// As [`external_tasks`](Self::external_tasks).
    pub user_tasks: BTreeMap<Uuid, RowChange<UserTaskRow>>,
    /// As [`external_tasks`](Self::external_tasks), for async boundaries.
    pub jobs: BTreeMap<Uuid, RowChange<JobRow>>,
    /// As [`external_tasks`](Self::external_tasks), for what waits for a message.
    pub subscriptions: BTreeMap<Uuid, RowChange<SubscriptionRow>>,
    /// By scope and name, as in the state.
    pub variables: BTreeMap<(Uuid, String), RowChange<Variable>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowChange<T> {
    Insert(T),
    Update(T),
    Delete,
}

/// The process instance itself, as it starts.
///
/// `Debug` does not show the texts, which can be personal data.
#[derive(Clone, PartialEq, Eq)]
pub struct InstanceRow {
    pub business_key: Option<String>,
    pub start_user: Option<String>,
}

impl fmt::Debug for InstanceRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceRow")
            .field("business_key", &hidden(self.business_key.as_ref()))
            .field("start_user", &hidden(self.start_user.as_ref()))
            .finish()
    }
}

/// What waits for a message (ADR-0078). Its key is the ID of the element instance.
///
/// `Debug` does not show the name: it can come from a variable.
#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionRow {
    /// Without blanks around it, and at most
    /// [`MAX_MESSAGE_NAME`](agata_model::model::MAX_MESSAGE_NAME) bytes.
    pub name: String,
}

impl fmt::Debug for SubscriptionRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionRow")
            .field("name", &"hidden")
            .finish()
    }
}

/// One step of a command. All steps of a command have the same time,
/// [`Outcome::at`](super::Outcome::at).
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryEvent {
    InstanceStarted(InstanceRow),
    /// `scope` is the ID of the process instance or of an element instance. The
    /// variables of an element are gone when it ends. A boundary event with
    /// `asyncBefore` has the local variables of its message first at that boundary.
    VariableSet {
        scope: Uuid,
        name: String,
        value: Variable,
    },
    /// Also for an element that is only passed through. With `asyncBefore`, only
    /// after that boundary. A parallel join starts with the first path and ends
    /// with the last one, once for all of them.
    ElementStarted {
        id: Uuid,
        parent: Option<Uuid>,
        element: ElementIdx,
    },
    /// The warnings of one condition that was evaluated when the element `id`
    /// was left, whether it was true or false. The spans are in the expression
    /// of the flow; for JUEL, in its translation.
    ConditionWarnings {
        id: Uuid,
        flow: FlowIdx,
        warnings: Vec<Warning>,
    },
    /// The warnings of a parameter of the element `id`, which got its value all
    /// the same.
    MappingWarnings {
        id: Uuid,
        /// The element of `id`, which can have started in an earlier command.
        element: ElementIdx,
        direction: Direction,
        /// The name of the parameter.
        parameter: String,
        /// The spans are in this expression; for JUEL, in its translation.
        /// `None` for the keys of one map, whose spans are in any of its keys.
        expression: Option<ExprId>,
        warnings: Vec<Warning>,
    },
    /// The warnings of a field of the new task or async boundary `id`, which got its
    /// value all the same. The spans are in the expression of the field, or in
    /// any of its expressions if it has several candidates; for JUEL, in its
    /// translation. For a [`Field::Name`] that has failed, the first one is not from
    /// the expression but says so (ADR-0073).
    FieldWarnings {
        id: Uuid,
        /// Of the task or boundary. No other step has the `id` of a boundary.
        element: ElementIdx,
        field: Field,
        warnings: Vec<Warning>,
    },
    /// The model has a `field` for the new task or async boundary `id`, but its
    /// expression is `null`, or its candidates are an empty list. The row of a
    /// task names it too (ADR-0061).
    FieldNotSet {
        id: Uuid,
        /// As in [`FieldWarnings`](Self::FieldWarnings).
        element: ElementIdx,
        field: Field,
    },
    /// The element `id` waits for a worker from now on. It is completed by its
    /// [`ElementEnded`](Self::ElementEnded).
    ExternalTaskCreated {
        id: Uuid,
        task: ExternalTaskRow,
    },
    /// As [`ExternalTaskCreated`](Self::ExternalTaskCreated), for a person.
    UserTaskCreated {
        id: Uuid,
        task: UserTaskRow,
    },
    /// With `asyncAfter`, before that boundary.
    ElementEnded {
        id: Uuid,
    },
    /// The element `id` was waiting in a part of the instance that was canceled, by a
    /// terminate end event or [`Cancel`](super::Command::Cancel). Its outputs do not
    /// run (ADR-0058, ADR-0079). Each canceled element has a step of its own, in the
    /// order of the IDs. A boundary event that has not fired has never started, and has
    /// none.
    ElementCanceled {
        id: Uuid,
    },
    /// As [`ElementCanceled`](Self::ElementCanceled), for an async boundary: no
    /// other step has its `id`. The element before it has ended, and the one
    /// after it has not started.
    BoundaryCanceled {
        id: Uuid,
        /// As in the state. If that is damaged or of another process, the process
        /// may have no such element: look it up with `get_element`.
        element: ElementIdx,
    },
    /// The last step. The ID of the instance is not used again.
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
