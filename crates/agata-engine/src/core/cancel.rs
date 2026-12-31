//! Canceling a part of an instance (ENG-7, ENG-8, ADR-0079, ADR-0081 point 6).
//!
//! Everything that waits and every open scope is an element instance. So a part of an
//! instance is a set of them, and their tasks, jobs and variables have the same IDs.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::changes::HistoryEvent;
use super::execute::{Cause, Run};
use super::state::{ElementInstance, InstanceState, Kind};

/// What to cancel.
#[derive(Debug, Clone, Copy)]
pub(super) enum Part {
    /// Everything in a scope. The scope itself stays, and what is attached to it.
    /// `None` is the process instance.
    In(Option<Uuid>),
    /// An element instance, everything in it and everything attached to it.
    Element(Uuid),
    /// The events that wait at an activity, which stays.
    AttachedTo(Uuid),
}

impl ElementInstance {
    /// What it is in and attached to, and cannot be without.
    pub(crate) fn outer(&self) -> impl Iterator<Item = Uuid> + use<> {
        [self.parent, self.attached_to].into_iter().flatten()
    }
}

impl InstanceState {
    /// The elements that `is_first` names, with everything in them and attached to
    /// them, at any depth.
    pub(crate) fn with_inner(
        &self,
        is_first: impl Fn(Uuid, &ElementInstance) -> bool,
    ) -> BTreeSet<Uuid> {
        let mut next = Vec::new();
        let mut inner: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for (id, instance) in &self.elements {
            if is_first(*id, instance) {
                next.push(*id);
            }
            for outer in instance.outer() {
                inner.entry(outer).or_default().push(*id);
            }
        }
        let mut found = BTreeSet::new();
        while let Some(id) = next.pop() {
            if found.insert(id) {
                next.extend(inner.remove(&id).unwrap_or_default());
            }
        }
        found
    }
}

impl Run<'_> {
    /// Cancels a part of the instance, for whatever reason, and drops the paths in it
    /// that have not started. The history names each element, in the order of the IDs, but
    /// not the boundary events that have not fired.
    ///
    /// The steps, and the end of the instance after them, do not count as written, so
    /// that an instance can be canceled under any limits. There are at most as many as
    /// elements that wait, and one more.
    pub(super) fn cancel_part(&mut self, part: Part) {
        self.canceled |= !matches!(part, Part::AttachedTo(_));
        let canceled = match part {
            // Also those whose scope is missing in a damaged instance.
            Part::In(None) => self.state.elements.keys().copied().collect(),
            Part::In(scope) => self
                .state
                .with_inner(|_, instance| instance.parent == scope),
            Part::Element(first) => self.state.with_inner(|id, _| id == first),
            Part::AttachedTo(activity) => self
                .state
                .with_inner(|_, instance| instance.attached_to == Some(activity)),
        };
        self.not_started.drop_in(|scope| match (part, scope) {
            (Part::In(None), _) => true,
            (Part::In(whole), scope) if whole == scope => true,
            (_, scope) => scope.is_some_and(|scope| canceled.contains(&scope)),
        });
        for id in canceled {
            let Some(instance) = self.state.elements.get(&id) else {
                continue;
            };
            let event = match instance.kind {
                Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } => {
                    let element = instance.element;
                    HistoryEvent::BoundaryCanceled { id, element }
                }
                Kind::Join { .. } => {
                    // The rounds that are left are loaded again.
                    self.joins = None;
                    HistoryEvent::ElementCanceled { id }
                }
                Kind::ExternalTask | Kind::UserTask | Kind::Timer | Kind::Message => {
                    HistoryEvent::ElementCanceled { id }
                }
            };
            // An event that has not fired has never started (ADR-0079 point 8).
            let element = self.definition.process().get_element(instance.element);
            let is_event = element.is_some_and(|element| element.behavior.boundary().is_some());
            let has_started = !(is_event && instance.attached_to.is_some());
            self.remove_scope(id);
            self.remove_waiting(id);
            if has_started {
                self.record_charged(event);
            }
        }
    }

    /// Whether everything that is left still has what it is in and attached to.
    /// Whoever removes an element has to remove its inner ones, too.
    pub(super) fn check_nothing_left_behind(&mut self) -> Result<(), Cause> {
        let elements = &self.state.elements;
        let mut lost = elements.iter().filter(|(_, instance)| {
            let mut outer = instance.outer();
            outer.any(|outer| !elements.contains_key(&outer))
        });
        let Some((id, instance)) = lost.next() else {
            return Ok(());
        };
        let process = self.definition.process();
        self.current = process
            .get_element(instance.element)
            .map(|_| instance.element);
        Err(Cause::LeftBehind(*id))
    }
}
