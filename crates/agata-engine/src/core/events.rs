//! Boundary events (ENG-7, ADR-0079) and messages (ENG-5, ENG-6, ADR-0078).
//!
//! An event waits in a row of its own beside its activity, from the inputs of the activity
//! to its end. It has started only when it fires, so the history does not show one that
//! has not.

use std::collections::BTreeMap;

use agata_feel::{Warning, WarningKind};
use agata_model::model::{
    BoundaryEventDef, BoundaryTrigger, ElementIdx, MessageDef, RepeatingTimerDef,
};
use jiff::SignedDuration;
use uuid::Uuid;

use super::cancel::Part;
use super::changes::{HistoryEvent, RowChange, SubscriptionRow};
use super::execute::{Cause, Run, warnings_size};
use super::state::Kind;
use super::tasks::{DueCycle, Field, JobKind, JobRow, Repeat, Task};
use crate::cycle::Cycle;
use crate::variable::Variable;

impl Run<'_> {
    /// Lets the events of the activity `id` wait. Their times and the settings of their
    /// jobs see its inputs.
    pub(super) fn wait_at_events(
        &mut self,
        activity: ElementIdx,
        id: Uuid,
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        let definition = self.definition;
        for idx in definition.boundary_events(activity) {
            self.current = Some(*idx);
            let element = definition.process().element(*idx);
            if let Some(event) = element.behavior.boundary() {
                self.wait_at_event(*idx, event, id, scopes)?;
            }
        }
        self.current = Some(activity);
        Ok(())
    }

    fn wait_at_event(
        &mut self,
        idx: ElementIdx,
        event: &BoundaryEventDef,
        activity: Uuid,
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        let id = (self.ctx.new_id)();
        let timer = match &event.trigger {
            BoundaryTrigger::Timer(timer) => timer,
            BoundaryTrigger::Message(message) => {
                return self.wait_for_message((idx, id), message, scopes, Some(activity));
            }
        };
        let task = &mut Task::new(id, idx, scopes);
        let field = match timer {
            RepeatingTimerDef::Date(_) => Field::TimerDate,
            RepeatingTimerDef::Duration(_) => Field::TimerDuration,
            RepeatingTimerDef::Cycle(_) => Field::TimerCycle,
        };
        let times = self.field(task, field, |expressions, visible, evaluation| {
            expressions.boundary_timer(timer, visible, evaluation)
        })?;
        let Some(at) = times.first else {
            let message = "the timer never fires, because all of its times are over";
            let warnings = vec![Warning {
                kind: WarningKind::NoResult,
                span: 0..0,
                message: message.to_owned(),
            }];
            let size = warnings_size(&warnings);
            let event = HistoryEvent::FieldWarnings {
                id,
                element: idx,
                field,
                warnings,
            };
            return self.record(size, event);
        };
        self.wait_attached(idx, id, Kind::Timer, Some(activity))?;
        // One that ends its activity fires only once.
        let cycle = times.cycle.filter(|_| !event.interrupts);
        let repeat = cycle.map(|cycle| Repeat {
            cycle,
            from: self.evaluation.clock.now(),
        });
        let pause = self.timer_pause();
        self.create_job(task, JobKind::Timer { at, pause, repeat })
    }

    /// Lets the element instance wait for its message. The name is evaluated once, now, in
    /// `scopes`.
    pub(super) fn wait_for_message(
        &mut self,
        (idx, id): (ElementIdx, Uuid),
        message: &MessageDef,
        scopes: &[Uuid],
        attached_to: Option<Uuid>,
    ) -> Result<(), Cause> {
        self.wait_attached(idx, id, Kind::Message, attached_to)?;
        let task = Task::new(id, idx, scopes);
        let name = self.field(
            &task,
            Field::MessageName,
            |expressions, visible, evaluation| {
                expressions.message_name(message.name, visible, evaluation)
            },
        )?;
        self.charge(name.len())?;
        let row = SubscriptionRow { name };
        RowChange::Insert(row).add_to(&mut self.changes.subscriptions, id);
        Ok(())
    }

    /// Gives a message to the element that waits for one with the ID `id`. The variables
    /// come before the local ones, as at a task.
    pub(super) fn receive(
        &mut self,
        id: Uuid,
        variables: BTreeMap<String, Variable>,
        local_variables: BTreeMap<String, Variable>,
    ) -> Result<(), Cause> {
        let (idx, Kind::Message) = self.waiting(id)? else {
            return Err(Cause::WrongKind {
                expected: "a receiver of a message",
            });
        };
        let process = self.definition.process();
        let element = process.element(idx);
        let attached_to = self.state.elements.get(&id).and_then(|e| e.attached_to);
        let Some(activity) = attached_to else {
            let scopes = self.scopes(element, id);
            for (name, value) in variables {
                self.set_variable(&scopes, name, value)?;
            }
            for (name, value) in local_variables {
                self.set_local(id, name, value)?;
            }
            return self.leave(idx, id);
        };
        let Some(event) = element.behavior.boundary() else {
            // A state of another process.
            self.current = None;
            return Err(Cause::NoSuchElementInstance(id));
        };
        let activity_element = process.element(event.attached_to);
        let mut scopes = self.scopes(activity_element, activity);
        let event_id = if event.interrupts {
            // What the activity has for itself goes with it, and must not take a variable.
            scopes.retain(|scope| *scope != activity);
            self.remove_waiting(id);
            self.cancel_part(Part::Element(activity));
            id
        } else {
            // It waits on for the next message, in the same row.
            (self.ctx.new_id)()
        };
        for (name, value) in variables {
            self.set_variable(&scopes, name, value)?;
        }
        self.go_on_behind(idx, event_id, local_variables)
    }

    /// Goes on behind the event `id` with a timer, which waits at `activity`.
    pub(super) fn fire_timer_event(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        activity: Uuid,
        due: Option<DueCycle>,
    ) -> Result<(), Cause> {
        let element = self.definition.process().element(idx);
        let Some(event) = element.behavior.boundary() else {
            // A state of another process.
            self.current = None;
            return Err(Cause::NoSuchElementInstance(id));
        };
        self.remove_waiting(id);
        if event.interrupts {
            self.cancel_part(Part::Element(activity));
        } else if let BoundaryTrigger::Timer(RepeatingTimerDef::Cycle(_)) = event.trigger {
            self.repeat(idx, activity, due.ok_or(Cause::DamagedCycle)?)?;
        }
        self.go_on_behind(idx, id, BTreeMap::new())
    }

    /// Passes the event `id`, which has fired, or waits before it.
    fn go_on_behind(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        local_variables: BTreeMap<String, Variable>,
    ) -> Result<(), Cause> {
        if !self.definition.process().element(idx).asynchrony.before {
            return self.pass_event(idx, id, local_variables);
        }
        let boundary = self.wait_at_boundary(idx, Kind::AsyncBefore { arrived_by: None })?;
        for (name, value) in local_variables {
            self.set_local(boundary, name, value)?;
        }
        Ok(())
    }

    /// Starts an event that has fired and leaves it at once. Only the conditions of its flows
    /// see the local variables.
    pub(super) fn pass_event(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        local_variables: BTreeMap<String, Variable>,
    ) -> Result<(), Cause> {
        self.begin(idx, id)?;
        for (name, value) in local_variables {
            self.set_local(id, name, value)?;
        }
        self.leave(idx, id)
    }

    /// Waits for the next time of a cycle, if there is one. It has a new ID, because its
    /// rows are written in the same statement that deletes the old ones. The settings of
    /// the job stay as they were evaluated.
    fn repeat(&mut self, idx: ElementIdx, activity: Uuid, due: DueCycle) -> Result<(), Cause> {
        let DueCycle {
            repeat,
            planned_at,
            retry_cycle,
            priority,
        } = due;
        let zone = &self.definition.options().default_zone;
        let cycle = Cycle::read(&repeat.cycle, repeat.from, zone);
        let cycle = cycle.map_err(|_| Cause::DamagedCycle)?;
        let now = self.evaluation.clock.now();
        let Some(at) = cycle.next(planned_at, now) else {
            return Ok(());
        };
        let id = (self.ctx.new_id)();
        self.wait_attached(idx, id, Kind::Timer, Some(activity))?;
        self.charge(repeat.cycle.len())?;
        self.charge(retry_cycle.as_str().len())?;
        // A cycle has its own least pause.
        let pause = SignedDuration::ZERO;
        let kind = JobKind::Timer {
            at,
            pause,
            repeat: Some(repeat),
        };
        self.add_job(
            id,
            JobRow {
                kind,
                retry_cycle,
                priority,
            },
        );
        Ok(())
    }
}
