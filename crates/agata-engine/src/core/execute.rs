//! Running one command.

use std::collections::BTreeMap;

use agata_model::diagnostics::quote;
use agata_model::identifier::{self, IdentifierError};
use agata_model::model::{Behavior, BusinessRule, Element, ElementIdx, EndResult, FlowIdx};
use jiff::Timestamp;
use uuid::Uuid;

use super::changes::{Changes, HistoryEvent, InstanceRow, RowChange};
use super::definition::Definition;
use super::state::InstanceState;
use crate::Clock;
use crate::expr::{Evaluation, ExprOptions};
use crate::variable::{Variable, VariableError};

/// What a row or a step counts at least (ADR-0059).
const MIN_WRITTEN: usize = 64;

/// What to do with a process instance.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Starts the instance. Its state is [`InstanceState::new`].
    Start(Start),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Start {
    pub business_key: Option<String>,
    /// The variables of the process instance.
    pub variables: BTreeMap<String, Variable>,
    pub start_user: Option<String>,
}

/// What a command needs from outside.
pub struct Ctx<'a> {
    /// Read once per command.
    pub clock: &'a dyn Clock,
    /// Every call returns another ID.
    pub new_id: &'a dyn Fn() -> Uuid,
    /// The options that the expressions of the process were compiled with.
    pub options: &'a ExprOptions,
    pub limits: &'a CommandLimits,
}

/// The limits of one command (ADR-0059). The one for all its expressions is
/// [`ExprOptions::max_command_steps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLimits {
    /// Elements that are entered; 10,000 by default.
    pub max_elements: usize,
    /// Bytes written to rows and to the history, each at least 64; 64 MiB by
    /// default. A variable counts for its row and for its history.
    pub max_written: usize,
}

impl Default for CommandLimits {
    fn default() -> Self {
        Self {
            max_elements: 10_000,
            max_written: 64 * 1024 * 1024,
        }
    }
}

/// The result of a command.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub state: InstanceState,
    pub changes: Changes,
    /// Every step in order.
    pub history: Vec<HistoryEvent>,
    /// The time of the command and of all its steps.
    pub at: Timestamp,
}

/// Why a command failed. The instance stays as it was. The messages contain no
/// values of variables.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}{cause}", .element.as_ref().map(|id| format!("element '{id}': ")).unwrap_or_default())]
pub struct ExecutionError {
    /// The BPMN ID of the element; `None` if no element was reached.
    pub element: Option<String>,
    pub cause: Cause,
}

#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Cause {
    /// A part of the model that the engine does not know yet.
    #[error("{0} cannot be executed yet")]
    NotSupported(&'static str),
    #[error("the process instance has already started")]
    AlreadyStarted,
    /// The element is the first one that was too many.
    #[error("the command enters more than {max} elements without a wait state")]
    TooManyElements { max: usize },
    #[error("the command writes more than {max} bytes")]
    TooMuchWritten { max: usize },
    #[error("the name of a variable cannot be used: {0}")]
    VariableName(IdentifierError),
    #[error("the variable '{}' cannot be stored: {error}", quote(.name))]
    Variable { name: String, error: VariableError },
}

/// Runs `command` until every path waits or has ended. A path runs as far as it
/// can before the next one starts, in the document order of the flows.
///
/// # Errors
///
/// An [`ExecutionError`] if any step fails or a limit is exceeded.
pub fn execute(
    definition: &Definition,
    state: InstanceState,
    command: Command,
    ctx: &Ctx<'_>,
) -> Result<Outcome, ExecutionError> {
    let now = ctx.clock.now();
    let mut run = Run {
        definition,
        ctx,
        evaluation: Evaluation::new(&now, ctx.options),
        state,
        changes: Changes::default(),
        history: Vec::new(),
        open: Vec::new(),
        current: None,
        entered: 0,
        written: 0,
    };
    let result = match command {
        Command::Start(start) => run.start(start),
    };
    match result.and_then(|()| run.follow_flows()) {
        Ok(()) => Ok(Outcome {
            state: run.state,
            changes: run.changes,
            history: run.history,
            at: run.evaluation.clock.now(),
        }),
        Err(cause) => Err(ExecutionError {
            element: run
                .current
                .map(|idx| definition.process().element(idx).id.clone()),
            cause,
        }),
    }
}

/// A command while it runs.
struct Run<'a> {
    definition: &'a Definition,
    ctx: &'a Ctx<'a>,
    /// Shared by all expressions of the command. Its clock stands still.
    evaluation: Evaluation<'a>,
    state: InstanceState,
    changes: Changes,
    history: Vec<HistoryEvent>,
    /// The paths that have not started yet: for each element that was left, the
    /// rest of its flows. The last entry goes first. There is at most one entry
    /// per entered element, however many flows it has.
    open: Vec<std::slice::Iter<'a, FlowIdx>>,
    /// The element that an error names.
    current: Option<ElementIdx>,
    entered: usize,
    written: usize,
}

impl Run<'_> {
    fn start(&mut self, start: Start) -> Result<(), Cause> {
        if self.state != InstanceState::new(self.state.id) {
            return Err(Cause::AlreadyStarted);
        }
        let Start {
            business_key,
            variables,
            start_user,
        } = start;
        let len = |text: &Option<String>| text.as_ref().map_or(0, String::len);
        let size = len(&business_key).saturating_add(len(&start_user));
        self.charge(size)?;
        self.state.business_key.clone_from(&business_key);
        self.changes.instance = Some(RowChange::Insert(InstanceRow {
            business_key: business_key.clone(),
            start_user: start_user.clone(),
        }));
        self.record(
            size,
            HistoryEvent::InstanceStarted {
                business_key,
                start_user,
            },
        )?;
        for (name, value) in variables {
            self.create_variable(name, value)?;
        }
        self.enter(self.definition.start())
    }

    /// Creates a variable of the process instance.
    fn create_variable(&mut self, name: String, value: Variable) -> Result<(), Cause> {
        let options = self.ctx.options;
        identifier::check_exact(&name, options.max_identifier_len).map_err(Cause::VariableName)?;
        let size = value.stored().size();
        let max = options.max_variable_size;
        if size > max {
            return Err(Cause::Variable {
                name,
                error: VariableError::TooLarge { max },
            });
        }
        let size = size.saturating_add(name.len());
        self.charge(size)?;
        let key = (self.state.id, name.clone());
        RowChange::Insert(value.clone()).add_to(&mut self.changes.variables, key.clone());
        self.state.variables.insert(key, value.clone());
        self.record(
            size,
            HistoryEvent::VariableSet {
                scope: self.state.id,
                name,
                value,
            },
        )
    }

    /// Runs every open path, and ends the instance if nothing waits then.
    fn follow_flows(&mut self) -> Result<(), Cause> {
        while let Some(flows) = self.open.last_mut() {
            let Some(flow) = flows.next() else {
                self.open.pop();
                continue;
            };
            let flow = self.definition.process().flow(*flow);
            if flow.condition.is_some() {
                self.current = Some(flow.source);
                return Err(Cause::NotSupported("a condition"));
            }
            self.enter(flow.target)?;
        }
        if self.state.elements.is_empty() {
            self.end_instance()?;
        }
        Ok(())
    }

    /// Runs one element and leaves it.
    fn enter(&mut self, idx: ElementIdx) -> Result<(), Cause> {
        self.current = Some(idx);
        let max = self.ctx.limits.max_elements;
        if self.entered >= max {
            return Err(Cause::TooManyElements { max });
        }
        self.entered += 1;

        let element = self.definition.process().element(idx);
        if let Some(part) = unsupported(element) {
            return Err(Cause::NotSupported(part));
        }
        let id = (self.ctx.new_id)();
        self.record(
            0,
            HistoryEvent::ElementStarted {
                id,
                parent: None,
                element: idx,
            },
        )?;
        self.record(0, HistoryEvent::ElementEnded { id })?;
        self.open.push(element.outgoing.iter());
        Ok(())
    }

    fn end_instance(&mut self) -> Result<(), Cause> {
        let ended = InstanceState::new(self.state.id);
        for key in std::mem::replace(&mut self.state, ended)
            .variables
            .into_keys()
        {
            RowChange::Delete.add_to(&mut self.changes.variables, key);
        }
        self.changes.instance = RowChange::Delete.after(self.changes.instance.take());
        self.record(0, HistoryEvent::InstanceEnded)
    }

    /// Adds a step to the history. `size` is that of its texts and values.
    fn record(&mut self, size: usize, event: HistoryEvent) -> Result<(), Cause> {
        self.charge(size)?;
        self.history.push(event);
        Ok(())
    }

    /// Counts one row or step that is written.
    fn charge(&mut self, size: usize) -> Result<(), Cause> {
        let max = self.ctx.limits.max_written;
        self.written = self.written.saturating_add(size.max(MIN_WRITTEN));
        if self.written > max {
            return Err(Cause::TooMuchWritten { max });
        }
        Ok(())
    }
}

/// The part of `element` that cannot be executed yet, if there is one.
/// Conditions are found when their flow is followed.
fn unsupported(element: &Element) -> Option<&'static str> {
    let behavior = match &element.behavior {
        Behavior::StartEvent(event) => event.initiator.as_ref().map(|_| "an initiator"),
        Behavior::EndEvent(EndResult::Terminate) => Some("a terminate end event"),
        Behavior::Gateway(_) => Some("a gateway"),
        Behavior::ServiceTask(_) | Behavior::BusinessRuleTask(BusinessRule::External(_)) => {
            Some("an external task")
        }
        // `Definition::new` refuses it.
        Behavior::BusinessRuleTask(BusinessRule::Decision(_)) => Some("a DMN decision"),
        Behavior::UserTask(_) => Some("a user task"),
        Behavior::EndEvent(EndResult::None)
        | Behavior::IntermediateThrowEvent
        | Behavior::ManualTask
        | Behavior::Task => None,
    };
    if behavior.is_some() {
        behavior
    } else if element.asynchrony.before || element.asynchrony.after {
        Some("an async boundary")
    } else if !element.io.inputs.is_empty() || !element.io.outputs.is_empty() {
        Some("an input or output parameter")
    } else if element.default_flow.is_some() {
        Some("a default flow")
    } else {
        None
    }
}
