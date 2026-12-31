//! Async boundaries (ENG-10): the path waits before an element is entered, or
//! after it has ended (ADR-0058 points 5 and 7).
//!
//! A boundary is not a part of the element instance, as in Camunda 7.24.0
//! (`PvmAtomicOperationActivityInstanceStart`,
//! `PvmAtomicOperationTransitionNotifyListenerEnd`, and without an outgoing flow
//! `PvmAtomicOperationActivityNotifyListenerEnd` and
//! `PvmAtomicOperationActivityEnd`): it has an ID of its own, and the history
//! does not show it. The element starts after the boundary before
//! it, and ends before the one after it.

use agata_model::model::{Behavior, ElementIdx, EndResult, FlowIdx};
use uuid::Uuid;

use super::cancel::Part;
use super::execute::{Cause, Run};
use super::state::Kind;

impl Run<'_> {
    /// Enters an element, or waits before it. `arrived_by` is the flow the path
    /// came by.
    pub(super) fn arrive(
        &mut self,
        idx: ElementIdx,
        arrived_by: Option<FlowIdx>,
    ) -> Result<(), Cause> {
        let element = self.definition.process().element(idx);
        self.current = Some(idx);
        if matches!(element.behavior, Behavior::EndEvent(EndResult::Terminate)) {
            // As in Camunda 7.24.0, also before a boundary
            // (`PvmAtomicOperationsTransitionInterruptFlowScope`).
            self.cancel_part(Part::In(self.scope));
        }
        if !element.asynchrony.before {
            return self.enter(idx, arrived_by);
        }
        // The error belongs to this command, not to the one that continues.
        self.check_supported(idx)?;
        self.wait_at_boundary(idx, Kind::AsyncBefore { arrived_by })?;
        Ok(())
    }

    /// Waits after an element that has ended, once for each chosen flow.
    pub(super) fn wait_after(&mut self, idx: ElementIdx, flows: &[FlowIdx]) -> Result<(), Cause> {
        if flows.is_empty() {
            self.wait_at_boundary(idx, Kind::AsyncAfter { flow: None })?;
        }
        for flow in flows {
            self.wait_at_boundary(idx, Kind::AsyncAfter { flow: Some(*flow) })?;
        }
        Ok(())
    }

    /// Goes on behind the boundary `id`.
    pub(super) fn continue_async(&mut self, id: Uuid) -> Result<(), Cause> {
        let (idx, kind) = self.waiting(id)?;
        match *kind {
            Kind::AsyncBefore { arrived_by } => {
                let process = self.definition.process();
                // It has fired before this boundary.
                let is_event = process.element(idx).behavior.boundary().is_some();
                let fits = match arrived_by {
                    Some(flow) => process.get_flow(flow).is_some_and(|f| f.target == idx),
                    None => idx == self.definition.start() || is_event,
                };
                if !fits {
                    // A state of another process.
                    self.current = None;
                    return Err(Cause::NoSuchElementInstance(id));
                }
                self.remove_waiting(id);
                if is_event {
                    // The local variables of its message have waited here.
                    let local_variables = self.take_scope(id);
                    let id = (self.ctx.new_id)();
                    return self.pass_event(idx, id, local_variables);
                }
                self.enter(idx, arrived_by)
            }
            Kind::AsyncAfter { flow: None } => {
                if !self.definition.process().element(idx).outgoing.is_empty() {
                    // A state of another process: the path would be lost.
                    self.current = None;
                    return Err(Cause::NoSuchElementInstance(id));
                }
                self.remove_waiting(id);
                Ok(())
            }
            Kind::AsyncAfter { flow: Some(flow) } => {
                let target = match self.definition.process().get_flow(flow) {
                    Some(sequence_flow) if sequence_flow.source == idx => sequence_flow.target,
                    // A state of another process.
                    _ => {
                        self.current = None;
                        return Err(Cause::NoSuchElementInstance(id));
                    }
                };
                self.remove_waiting(id);
                self.arrive(target, Some(flow))
            }
            Kind::Join { .. }
            | Kind::ExternalTask
            | Kind::UserTask
            | Kind::Timer
            | Kind::Message => Err(Cause::WrongKind {
                expected: "an async boundary",
            }),
        }
    }

    /// Returns the ID of the boundary.
    pub(super) fn wait_at_boundary(&mut self, idx: ElementIdx, kind: Kind) -> Result<Uuid, Cause> {
        let id = (self.ctx.new_id)();
        self.wait(idx, id, kind)?;
        self.create_async_job(idx, id)?;
        Ok(id)
    }
}
