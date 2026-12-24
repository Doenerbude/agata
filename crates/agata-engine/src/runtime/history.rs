//! What the history keeps of a command (ADR-0070): its elements, and the warnings
//! of its expressions. The start, the end and the final variables of an instance
//! are written together with its rows (`instance.rs`).
//!
//! The names in the rows are kept for good, as those in `instance.rs`.

use std::collections::BTreeMap;

use agata_model::CompiledProcess;
use agata_model::expr::ExprId;
use agata_model::model::{Behavior, Binding, BusinessRule, ElementIdx, FormDef, UserTaskDef};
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

/// Drops the steps that are not stored before M6, some of which have values.
pub(super) fn keep_stored(outcome: &mut Outcome) {
    // How it ends is known without its steps, also for those that wait.
    let ended = outcome.end.is_some();
    outcome.history.retain(|event| match event {
        HistoryEvent::ElementStarted { .. }
        | HistoryEvent::ElementEnded { .. }
        | HistoryEvent::ConditionWarnings { .. }
        | HistoryEvent::MappingWarnings { .. }
        | HistoryEvent::FieldWarnings { .. }
        | HistoryEvent::FieldNotSet { .. } => true,
        HistoryEvent::ElementCanceled { .. } => !ended,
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

/// The warnings, and the fields without a value. `None` if they do not belong to
/// the process.
pub(super) fn warnings<'a>(
    process: &'a CompiledProcess,
    history: &'a [HistoryEvent],
) -> Option<Vec<rows::Warning<'a>>> {
    let mut all = Vec::new();
    // Only a task that has just started evaluates its fields.
    let mut started = BTreeMap::new();
    for event in history {
        if let HistoryEvent::ElementStarted { id, element, .. } = event {
            started.insert(*id, *element);
        }
        let Some(entry) = entry(process, &started, event)? else {
            continue;
        };
        let mut add = |message| {
            all.push(rows::Warning {
                id: new_id(),
                element_instance: entry.id,
                element: entry.element,
                source: entry.source,
                name: entry.name,
                expression: entry.expression,
                message,
            });
        };
        match entry.messages {
            None => add(None),
            Some(warnings) => warnings.iter().for_each(|w| add(Some(&w.message))),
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
fn entry<'a>(
    process: &'a CompiledProcess,
    started: &BTreeMap<Uuid, ElementIdx>,
    event: &'a HistoryEvent,
) -> Option<Option<Entry<'a>>> {
    let source_of = |id: ExprId| Some(shortened(&process.get_expression(id)?.source));
    let of_field = |id: &Uuid, field: Field, messages: Option<&'a [agata_feel::Warning]>| {
        let element = *started.get(id)?;
        Some(Entry {
            id: *id,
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
            field,
            warnings,
        } => of_field(id, *field, Some(warnings.as_slice()))?,
        HistoryEvent::FieldNotSet { id, field } => of_field(id, *field, None)?,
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
    match &process.get_element(element)?.behavior {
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
                assignee,
                candidate_users,
                candidate_groups,
                due_date,
                follow_up_date,
                priority,
                form,
            } = task;
            match (field, form) {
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
        _ => None,
    }
}

/// At most [`MAX_EXPRESSION`] bytes, without half of a character.
fn shortened(source: &str) -> &str {
    &source[..source.floor_char_boundary(MAX_EXPRESSION)]
}

/// The most memory that writing the history of a command takes, with the steps that
/// it is made from.
pub(super) fn writing_memory(process: &CompiledProcess, history: &[HistoryEvent]) -> usize {
    let mut started = BTreeMap::new();
    let (mut rows, mut texts) = (0_usize, 0_usize);
    for event in history {
        rows += 1;
        if let HistoryEvent::ElementStarted { id, element, .. } = event {
            started.insert(*id, *element);
            texts = texts.saturating_add(element_id(process, *element).map_or(0, str::len));
        }
        let Some(Some(entry)) = entry(process, &started, event) else {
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
