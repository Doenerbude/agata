//! What a process instance holds between two commands (ADR-0056 point 1).

use std::collections::BTreeMap;

use agata_model::model::{ElementIdx, FlowIdx};
use uuid::Uuid;

use crate::variable::Variable;

/// A process instance between two commands.
///
/// It runs as long as it has [`elements`](Self::elements). Before its start and
/// after its end it is the same as [`InstanceState::new`].
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceState {
    pub id: Uuid,
    pub business_key: Option<String>,
    /// Waiting elements and open scopes. An element that is only passed through
    /// is never in here.
    pub elements: BTreeMap<Uuid, ElementInstance>,
    /// By scope and name. The scope is the ID of the process instance or of an
    /// element instance.
    pub variables: BTreeMap<(Uuid, String), Variable>,
}

impl InstanceState {
    /// The state of an instance that has not started.
    pub fn new(id: Uuid) -> Self {
        Self {
            id,
            business_key: None,
            elements: BTreeMap::new(),
            variables: BTreeMap::new(),
        }
    }

    /// Whether the instance has started and not ended.
    pub fn is_running(&self) -> bool {
        !self.elements.is_empty()
    }
}

/// An element that waits, or an open scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementInstance {
    pub element: ElementIdx,
    /// The scope around it; `None` is the process instance.
    pub parent: Option<Uuid>,
    pub kind: Kind,
}

/// What an element waits for, with what it needs to go on. [`execute`] does not
/// create any of them yet.
///
/// [`execute`]: super::execute()
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// The boundary of `asyncBefore`.
    AsyncBefore {
        /// The flow the path came by; `None` at the start of the process.
        arrived_by: Option<FlowIdx>,
    },
    /// The boundary of `asyncAfter`, once for each chosen flow.
    AsyncAfter {
        /// The flow to take; `None` if the element has no outgoing flow.
        flow: Option<FlowIdx>,
    },
    /// A parallel join that needs more paths.
    Join {
        arrivals: Vec<FlowIdx>,
    },
    ExternalTask,
    UserTask,
}
