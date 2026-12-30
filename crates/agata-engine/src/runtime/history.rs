//! What the history keeps of a command (ADR-0070): its elements, and the warnings
//! of its expressions. The start, the end and the final variables of an instance
//! are written together with its rows (`instance.rs`).
//!
//! The names in the rows are kept for good, as those in `instance.rs`.

use std::collections::{BTreeMap, BTreeSet};

use agata_model::CompiledProcess;
use agata_model::expr::ExprId;
use agata_model::model::{
    Behavior, Binding, BusinessRule, ElementIdx, FormDef, TimerDef, UserTaskDef,
};
use agata_store_pg::instance as rows;
use uuid::Uuid;

use super::instance::{element_id, field_name, type_name};
use crate::core::{Direction, Field, HistoryEvent, Outcome};
use crate::id::new_id;

/// More than an entry takes while it is written, without its texts and its step. As
/// the next one, this is measured (`tests/pg_memory.rs`).
const ROW: usize = 384;

/// Texts are copied to a buffer that doubles when it is full.
const COPIES: usize = 6;

/// The most of an expression that a warning keeps. It is only there to recognize
/// it: the definition has all of it.
const MAX_EXPRESSION: usize = 1024;

/// The most warnings and fields without a value that one command stores. One more
/// row says that there were more.
const MAX_WARNINGS: usize = 1_000;

/// Drops the steps that are not stored: those that wait for M6, some of which have
/// values, and warnings above [`MAX_WARNINGS`]. Public only for tests.
pub fn keep_stored(outcome: &mut Outcome) {
    let ended = outcome.end.is_some();
    let mut started = BTreeSet::new();
    let mut warnings = 0_usize;
    // The first ones above the limit stay, so that it is known that there were more.
    let mut has_room = |count: usize| {
        let has_room = warnings <= MAX_WARNINGS;
        warnings += count;
        has_room
    };
    outcome.history.retain(|event| match event {
        HistoryEvent::ElementStarted { id, .. } => {
            if ended {
                started.insert(*id);
            }
            true
        }
        HistoryEvent::ElementEnded { .. } => true,
        // The end of an instance finds the elements that were waiting by their rows.
        // Those that have started in the same command have none.
        HistoryEvent::ElementCanceled { id } => !ended || started.contains(id),
        HistoryEvent::ConditionWarnings { warnings, .. }
        | HistoryEvent::MappingWarnings { warnings, .. }
        | HistoryEvent::FieldWarnings { warnings, .. } => has_room(warnings.len()),
        HistoryEvent::FieldNotSet { .. } => has_room(1),
        HistoryEvent::InstanceStarted(_)
        | HistoryEvent::VariableSet { .. }
        | HistoryEvent::ExternalTaskCreated { .. }
        | HistoryEvent::UserTaskCreated { .. }
        | HistoryEvent::BoundaryCanceled { .. }
        | HistoryEvent::InstanceEnded => false,
    });
    outcome.history.shrink_to_fit();
}

/// What the elements have done. `None` if an element is not one of the process.
pub(super) fn steps<'a>(
    process: &'a CompiledProcess,
    history: &[HistoryEvent],
) -> Option<rows::Steps<'a>> {
    let mut steps = rows::Steps::default();
    let mut places = BTreeMap::new();
    for event in history {
        let (id, state) = match event {
            HistoryEvent::ElementStarted {
                id,
                parent,
                element,
            } => {
                let element = process.get_element(*element)?;
                places.insert(*id, steps.started.len());
                steps.started.push(rows::Step {
                    id: *id,
                    parent: *parent,
                    element: &element.id,
                    element_type: type_name(&element.behavior),
                    state: rows::ACTIVE,
                });
                continue;
            }
            HistoryEvent::ElementEnded { id } => (*id, rows::COMPLETED),
            HistoryEvent::ElementCanceled { id } => (*id, rows::CANCELED),
            // A boundary is no element, so the history does not show it.
            _ => continue,
        };
        match places.get(&id) {
            Some(place) => steps.started[*place].state = state,
            None if state == rows::COMPLETED => steps.completed.push(id),
            None => steps.canceled.push(id),
        }
    }
    Some(steps)
}

/// The warnings, and the fields without a value, up to [`MAX_WARNINGS`]. The first
/// one above it becomes the row that says that there were more. `None` if they do
/// not belong to the process.
pub(super) fn warnings<'a>(
    process: &'a CompiledProcess,
    history: &'a [HistoryEvent],
) -> Option<Vec<rows::Warning<'a>>> {
    let mut all = Vec::new();
    for event in history {
        let Some(entry) = entry(process, event)? else {
            continue;
        };
        let messages: Vec<Option<&str>> = match entry.messages {
            None => vec![None],
            Some(warnings) => warnings.iter().map(|w| Some(&*w.message)).collect(),
        };
        for message in messages {
            let is_full = all.len() == MAX_WARNINGS;
            all.push(rows::Warning {
                id: new_id(),
                element_instance: entry.id,
                element: entry.element,
                source: if is_full { "more" } else { entry.source },
                name: entry.name,
                expression: entry.expression.filter(|_| !is_full),
                message: if is_full {
                    // As in the warnings of one evaluation.
                    Some("there are more warnings")
                } else {
                    message
                },
            });
            if is_full {
                return Some(all);
            }
        }
    }
    Some(all)
}

/// The warnings of one step.
struct Entry<'a> {
    id: Uuid,
    element: &'a str,
    source: &'static str,
    name: &'a str,
    expression: Option<&'a str>,
    /// `None` for a field without a value.
    messages: Option<&'a [agata_feel::Warning]>,
}

/// `Some(None)` if the step has no warnings.
fn entry<'a>(process: &'a CompiledProcess, event: &'a HistoryEvent) -> Option<Option<Entry<'a>>> {
    let source_of = |id: ExprId| Some(shortened(&process.get_expression(id)?.source));
    let of_field = |id, element, field: Field, messages: Option<&'a [agata_feel::Warning]>| {
        Some(Entry {
            id,
            element: element_id(process, element)?,
            source: if messages.is_some() {
                "field"
            } else {
                "field_not_set"
            },
            name: field_name(field),
            expression: expression_of(process, element, field).and_then(source_of),
            messages,
        })
    };
    let entry = match event {
        HistoryEvent::ConditionWarnings { id, flow, warnings } => {
            let flow = process.get_flow(*flow)?;
            Entry {
                id: *id,
                element: element_id(process, flow.source)?,
                source: "condition",
                name: &flow.id,
                expression: flow.condition.and_then(source_of),
                messages: Some(warnings),
            }
        }
        HistoryEvent::MappingWarnings {
            id,
            element,
            direction,
            parameter,
            expression,
            warnings,
        } => Entry {
            id: *id,
            element: element_id(process, *element)?,
            source: match direction {
                Direction::Input => "input",
                Direction::Output => "output",
            },
            name: parameter,
            expression: expression.and_then(source_of),
            messages: Some(warnings),
        },
        HistoryEvent::FieldWarnings {
            id,
            element,
            field,
            warnings,
        } => of_field(*id, *element, *field, Some(warnings.as_slice()))?,
        HistoryEvent::FieldNotSet { id, element, field } => of_field(*id, *element, *field, None)?,
        _ => return Some(None),
    };
    Some(Some(entry))
}

/// The expression of a field, if it has exactly one.
fn expression_of(process: &CompiledProcess, element: ElementIdx, field: Field) -> Option<ExprId> {
    let only = |ids: &[ExprId]| match ids {
        [id] => Some(*id),
        _ => None,
    };
    let element = process.get_element(element)?;
    match field {
        Field::RetryCycle => return element.retry_time_cycle,
        Field::JobPriority => return element.job_priority,
        Field::ProcessJobPriority => return process.job_priority,
        _ => {}
    }
    match &element.behavior {
        Behavior::ServiceTask(task) | Behavior::BusinessRuleTask(BusinessRule::External(task)) => {
            match field {
                Field::Topic => Some(task.topic),
                Field::Priority => task.priority,
                Field::ProcessPriority => process.task_priority,
                _ => None,
            }
        }
        Behavior::UserTask(task) => {
            let UserTaskDef {
                name,
                assignee,
                candidate_users,
                candidate_groups,
                due_date,
                follow_up_date,
                priority,
                form,
            } = task;
            match (field, form) {
                (Field::Name, _) => *name,
                (Field::Assignee, _) => *assignee,
                (Field::CandidateUsers, _) => only(candidate_users),
                (Field::CandidateGroups, _) => only(candidate_groups),
                (Field::DueDate, _) => *due_date,
                (Field::FollowUpDate, _) => *follow_up_date,
                (Field::Priority, _) => *priority,
                (Field::FormKey, Some(FormDef::Key(id)))
                | (Field::FormRef, Some(FormDef::Ref { form_id: id, .. })) => Some(*id),
                (Field::FormVersion, Some(FormDef::Ref { binding, .. })) => match binding {
                    Binding::Version(id) | Binding::VersionTag(id) => Some(*id),
                    Binding::Latest | Binding::Deployment => None,
                },
                _ => None,
            }
        }
        behavior => match field {
            Field::TimerDate | Field::TimerDuration => behavior.timer().map(TimerDef::expression),
            _ => None,
        },
    }
}

/// At most [`MAX_EXPRESSION`] bytes, without half of a character.
fn shortened(source: &str) -> &str {
    &source[..source.floor_char_boundary(MAX_EXPRESSION)]
}

/// The most memory that writing the history of a command takes, with the steps that
/// it is made from.
pub(super) fn writing_memory(process: &CompiledProcess, history: &[HistoryEvent]) -> usize {
    let (mut rows, mut texts) = (0_usize, 0_usize);
    for event in history {
        rows += 1;
        if let HistoryEvent::ElementStarted { element, .. } = event {
            texts = texts.saturating_add(element_id(process, *element).map_or(0, str::len));
        }
        let Some(Some(entry)) = entry(process, event) else {
            continue;
        };
        // Every warning repeats the texts of its step.
        let names = entry.element.len() + entry.name.len();
        let same = names + entry.expression.map_or(0, str::len);
        let messages = entry.messages.unwrap_or_default();
        rows += messages.len();
        texts = messages
            .iter()
            .map(|warning| same + warning.message.len())
            .fold(texts.saturating_add(same), usize::saturating_add);
    }
    size_of_val(history)
        .saturating_add(rows.saturating_mul(ROW))
        .saturating_add(texts.saturating_mul(COPIES))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_expression_is_cut_between_two_characters() {
        assert_eq!(shortened("a"), "a");
        let long = "é".repeat(MAX_EXPRESSION);
        assert_eq!(shortened(&long), "é".repeat(MAX_EXPRESSION / 2));
        let odd = format!("a{long}");
        assert_eq!(shortened(&odd).len(), MAX_EXPRESSION - 1);
    }
}
