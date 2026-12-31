//! What a process instance holds between two commands (ADR-0056 point 1).

use std::collections::BTreeMap;
use std::fmt;

use agata_feel::{Value, Variables};
use agata_model::model::{ElementIdx, FlowIdx};
use uuid::Uuid;

use crate::variable::Variable;

/// A process instance between two commands.
///
/// It runs as long as it has [`elements`](Self::elements). Before its start and
/// after its end it is the same as [`InstanceState::new`].
///
/// `Debug` does not show the business key, which can be personal data.
#[derive(Clone, PartialEq)]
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

impl fmt::Debug for InstanceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceState")
            .field("id", &self.id)
            .field("business_key", &hidden(self.business_key.as_ref()))
            .field("elements", &self.elements)
            .field("variables", &self.variables)
            .finish()
    }
}

/// What `Debug` shows of a text that can be personal data.
pub(super) fn hidden(text: Option<&String>) -> Option<&'static str> {
    text.map(|_| "hidden")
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

    /// The bytes of all variables, see [`Variable::written`].
    pub fn variables_size(&self) -> usize {
        self.variables
            .iter()
            .map(|((_, name), variable)| variable.written(name))
            .fold(0, usize::saturating_add)
    }

    /// The variables that an expression sees in `scopes`, the innermost one
    /// first. A variable hides those with its name in the scopes after it, also
    /// if it is `null`.
    pub(super) fn visible<'a>(&'a self, scopes: &'a [Uuid]) -> Visible<'a> {
        Visible {
            variables: &self.variables,
            scopes,
        }
    }
}

/// Looks up the variables of expressions, see [`InstanceState::visible`].
pub(super) struct Visible<'a> {
    variables: &'a BTreeMap<(Uuid, String), Variable>,
    scopes: &'a [Uuid],
}

impl Variables for Visible<'_> {
    fn get(&self, name: &str) -> Option<Value> {
        let mut key = (Uuid::nil(), name.to_owned());
        let variable = self.scopes.iter().find_map(|scope| {
            key.0 = *scope;
            self.variables.get(&key)
        })?;
        Some(variable.value().clone())
    }

    /// The price of a search is the logarithm of this number, so the power is
    /// the price of one search per scope. It saturates: with many large scopes,
    /// as nested subprocesses can have from M5 on, the price stops at 64
    /// comparisons.
    fn count(&self) -> usize {
        let scopes = u32::try_from(self.scopes.len()).unwrap_or(u32::MAX);
        self.variables.len().saturating_pow(scopes)
    }
}

/// An element that waits, or an open scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementInstance {
    pub element: ElementIdx,
    /// The scope around it; `None` is the process instance.
    pub parent: Option<Uuid>,
    /// The activity that a boundary event waits at (ADR-0079). It is in the same
    /// scope.
    pub attached_to: Option<Uuid>,
    pub kind: Kind,
}

impl ElementInstance {
    /// How many paths wait here: at a join, one for each flow that has arrived.
    pub(super) fn paths(&self) -> usize {
        match &self.kind {
            Kind::Join { arrivals } => arrivals.len(),
            Kind::AsyncBefore { .. }
            | Kind::AsyncAfter { .. }
            | Kind::ExternalTask
            | Kind::UserTask
            | Kind::Timer
            | Kind::Message => 1,
        }
    }
}

/// What an element waits for, with what it needs to go on. For a task that is
/// nothing: its fields are only in the [`Changes`](super::Changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// The boundary of `asyncBefore`. The element has not started: it gets an ID
    /// of its own when it does.
    AsyncBefore {
        /// The flow the path came by; `None` at the start of the process, and at a
        /// boundary event, which has fired.
        arrived_by: Option<FlowIdx>,
    },
    /// The boundary of `asyncAfter`, once for each chosen flow. The element has
    /// ended.
    AsyncAfter {
        /// The flow to take; `None` if the element has no outgoing flow.
        flow: Option<FlowIdx>,
    },
    /// One round of a parallel join that needs more paths. A join has several if
    /// a flow delivers again before the others (ADR-0057).
    Join {
        /// The flows that have delivered, in the order of their arrival; each one
        /// once, and never all. An earlier round has all flows of a later one.
        arrivals: Vec<FlowIdx>,
    },
    ExternalTask,
    UserTask,
    /// Its job knows the time, see [`JobKind::Timer`](super::JobKind).
    Timer,
    /// Its [`SubscriptionRow`](super::SubscriptionRow) knows the name.
    Message,
}
