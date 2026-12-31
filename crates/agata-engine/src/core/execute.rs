//! Running one command.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use agata_feel::Warning;
use agata_model::diagnostics::quote;
use agata_model::identifier::{self, IdentifierError};
use agata_model::model::{
    Behavior, BusinessRule, CatchEvent, Element, ElementIdx, EndResult, FlowIdx, GatewayKind,
    StartEventDef,
};
use jiff::Timestamp;
use uuid::Uuid;

use super::cancel::Part;
use super::changes::{Changes, HistoryEvent, InstanceRow, RowChange};
use super::definition::Definition;
use super::joins::{Joins, Stuck, is_join};
use super::paths::Paths;
use super::state::{ElementInstance, InstanceState, Kind, hidden};
use super::tasks::{DueCycle, Field};
use super::variables::{Direction, MappingError, VariablesSize};
use crate::Clock;
use crate::expr::{Condition, Evaluation, ExprError};
use crate::retry::RetryCycle;
use crate::variable::{MIN_WRITTEN, Variable, VariableError, VariableValue};

/// What to do with a process instance.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Starts the instance. Its state is [`InstanceState::new`] with a new ID.
    /// An ended instance has the same state as one that has not started, so
    /// `execute` cannot refuse its ID: after [`HistoryEvent::InstanceEnded`],
    /// never use it again.
    Start(Start),
    /// A worker has done the external task of an element instance.
    CompleteExternalTask {
        element_instance: Uuid,
        /// The result. Each one changes the nearest variable of its name, from
        /// the task on, or creates one in the process instance (ADR-0058).
        variables: BTreeMap<String, Variable>,
        /// Only the conditions and outputs of the task see them.
        local_variables: BTreeMap<String, Variable>,
    },
    /// Somebody has done the user task of an element instance.
    CompleteUserTask {
        element_instance: Uuid,
        /// As for an external task.
        variables: BTreeMap<String, Variable>,
    },
    /// Goes on behind an async boundary, before or after an element.
    ContinueAsync {
        /// The ID of the boundary, which is not that of the element.
        element_instance: Uuid,
    },
    /// Goes on behind a timer. Whether its time has come is not checked: the job is due
    /// by the clock of the database.
    FireTimer {
        element_instance: Uuid,
        /// The cycle that its job has. `None` for every other timer.
        due: Option<DueCycle>,
    },
    /// A message has arrived for the element that waits for it. Whether it fits is not
    /// checked: that is a question to the rows (ADR-0078).
    ReceiveMessage {
        element_instance: Uuid,
        /// Each one changes the nearest variable of its name, from the element on, or creates
        /// one in the process instance. At a boundary event, from its activity on, or from
        /// outside of it if the event ends it.
        variables: BTreeMap<String, Variable>,
        /// Only the conditions and outputs of the element see them.
        local_variables: BTreeMap<String, Variable>,
    },
    /// Ends the instance at once: nothing that waits goes on. The history names
    /// each element that was waiting.
    Cancel,
}

/// `Debug` does not show the business key and the user, which can be personal
/// data.
#[derive(Clone, Default, PartialEq)]
pub struct Start {
    /// At most `max_identifier_len` bytes of
    /// [`ExprOptions`](crate::expr::ExprOptions), without control and invisible
    /// characters, as every identifier. It can be empty or blank, as in Camunda 7
    /// (`ProcessDefinitionEntity.createProcessInstance`, 7.24.0).
    pub business_key: Option<String>,
    /// The variables of the process instance.
    pub variables: BTreeMap<String, Variable>,
    /// An identifier, so not empty.
    pub start_user: Option<String>,
}

impl fmt::Debug for Start {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Start")
            .field("business_key", &hidden(self.business_key.as_ref()))
            .field("variables", &self.variables)
            .field("start_user", &hidden(self.start_user.as_ref()))
            .finish()
    }
}

/// What a command needs from outside.
pub struct Ctx<'a> {
    /// Read once per command.
    pub clock: &'a dyn Clock,
    /// Every call returns another ID.
    pub new_id: &'a dyn Fn() -> Uuid,
    pub limits: &'a CommandLimits,
}

/// The limits of one command (ADR-0059). The one for all its expressions is
/// [`max_command_steps`](crate::expr::ExprOptions::max_command_steps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLimits {
    /// Elements that are entered; 10,000 by default. Also the most chosen flows
    /// that may wait to be followed, if not all flows of an element are chosen.
    /// An element with `asyncBefore` counts in the command that continues it.
    /// A parallel join counts once for all its paths; each path counts as written.
    pub max_elements: usize,
    /// Bytes written to rows and to the history, each at least 64; 64 MiB by
    /// default. A variable counts for its row and for its history, with at
    /// least 64 for every value and every key in it. So does a task, with at
    /// least 64 for every text and every candidate. Evaluated names of tasks do not
    /// count here: they may write a sixteenth of this in addition (ADR-0073).
    pub max_written: usize,
    /// Paths that wait in the instance, also those of earlier commands; 10,000
    /// by default. Each task and each async boundary is one, and each path that
    /// has arrived at a parallel join. The last path of a round does not wait.
    pub max_waiting: usize,
    /// Bytes of all variables that the instance has when the command ends, each
    /// counted as [`Variable::written`]; 32 MiB by default (ADR-0065). An
    /// instance that is already above it must only not grow.
    pub max_instance_variables: usize,
    /// For the jobs of elements without a `failedJobRetryTimeCycle`; `PT10S,PT1M` by
    /// default, which is 3 attempts (ADR-0066).
    pub default_retry_cycle: RetryCycle,
}

impl Default for CommandLimits {
    fn default() -> Self {
        Self {
            max_elements: 10_000,
            max_written: 64 * 1024 * 1024,
            max_waiting: 10_000,
            max_instance_variables: 32 * 1024 * 1024,
            default_retry_cycle: RetryCycle::default(),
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
    /// Set if the instance has ended.
    pub end: Option<End>,
    /// Set if the instance runs but can never go on (ADR-0057).
    pub stuck: Option<Stuck>,
    /// The time of the command and of all its steps.
    pub at: Timestamp,
}

/// How an instance has ended (ADR-0070 point 3).
#[derive(Debug, Clone, PartialEq)]
pub struct End {
    /// Set if the instance has also started in this command, so that it never had
    /// a row.
    pub started: Option<InstanceRow>,
    /// The last element that the instance has reached; `None` after a
    /// [`Command::Cancel`].
    pub element: Option<ElementIdx>,
    /// Whether [`Command::Cancel`] has ended it, and not an element, also not a
    /// terminate end event.
    pub canceled: bool,
    /// The variables of the instance scope as they are at the end. They count
    /// towards no limit. Those that were not in the state are missing: an
    /// instance is canceled without loading them.
    pub variables: BTreeMap<String, Variable>,
    /// The names of those that this command has set. The rows of all others
    /// already have the value.
    pub changed: BTreeSet<String>,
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
    /// It has not started, or has ended.
    #[error("the process instance is not running")]
    NotRunning,
    /// It never existed, or it has gone on already.
    #[error("no element of the process instance waits with the ID {0}")]
    NoSuchElementInstance(Uuid),
    #[error("the element does not wait as {expected}")]
    WrongKind { expected: &'static str },
    /// A mistake of the engine: the command has removed what the element with this ID
    /// is in or attached to, but not the element itself.
    #[error("the element instance {0} would be left behind")]
    LeftBehind(Uuid),
    /// The state is damaged, or one of another process.
    #[error("the paths that wait at the parallel join do not fit its incoming flows")]
    DamagedJoin,
    /// The job of a timer has lost its cycle, or has one that no version wrote.
    #[error("the cycle of the timer is damaged")]
    DamagedCycle,
    /// The element is the first one that was too many, or the one that is left
    /// if too many chosen flows wait to be followed.
    #[error("the command enters more than {max} elements without a wait state")]
    TooManyElements { max: usize },
    #[error("the command writes more than {max} bytes")]
    TooMuchWritten { max: usize },
    /// The element is the one that the first path too many has reached.
    #[error("more than {max} paths of the process instance wait")]
    TooManyWaiting { max: usize },
    /// The element is the one that has set the variable; `None` at the start.
    #[error("with the variable '{}', all variables of the process instance are larger than {max} bytes", quote(.variable))]
    TooManyVariables {
        /// The one that has grown most in the command.
        variable: String,
        max: usize,
    },
    /// Only `true` and `false` are answers. The default flow is not taken.
    #[error("the condition of the flow '{flow}' cannot be used: {error}")]
    Condition {
        /// The BPMN ID of the sequence flow.
        flow: String,
        error: ExprError,
    },
    #[error("the {direction} parameter '{}' cannot be set: {error}", quote(.parameter))]
    Mapping {
        direction: Direction,
        /// The name of the parameter.
        parameter: String,
        error: MappingError,
    },
    /// A field of a new task.
    #[error("the {field} cannot be used: {error}")]
    Field { field: Field, error: ExprError },
    #[error("no outgoing flow matches, and there is no default flow")]
    NoMatchingFlow,
    #[error("the business key cannot be used: {0}")]
    BusinessKey(IdentifierError),
    #[error("the start user cannot be used: {0}")]
    StartUser(IdentifierError),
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
    let mut run = Run::new(definition, state, ctx, &now);
    let result = match command {
        Command::Start(start) => run.start(start),
        _ if !run.state.is_running() => Err(Cause::NotRunning),
        Command::CompleteExternalTask {
            element_instance,
            variables,
            local_variables,
        } => run.complete(
            element_instance,
            &Kind::ExternalTask,
            variables,
            local_variables,
        ),
        Command::CompleteUserTask {
            element_instance,
            variables,
        } => run.complete(
            element_instance,
            &Kind::UserTask,
            variables,
            BTreeMap::new(),
        ),
        Command::ContinueAsync { element_instance } => run.continue_async(element_instance),
        Command::FireTimer {
            element_instance,
            due,
        } => run.fire_timer(element_instance, due),
        Command::ReceiveMessage {
            element_instance,
            variables,
            local_variables,
        } => run.receive(element_instance, variables, local_variables),
        Command::Cancel => {
            run.cancel();
            Ok(())
        }
    };
    finish(run, result)
}

/// [`Command::Cancel`] for a state that can lack elements, also all of them.
pub(crate) fn cancel(
    definition: &Definition,
    state: InstanceState,
    ctx: &Ctx<'_>,
) -> Result<Outcome, ExecutionError> {
    let now = ctx.clock.now();
    let mut run = Run::new(definition, state, ctx, &now);
    run.cancel();
    finish(run, Ok(()))
}

/// Cancels one element instance with everything in it and attached to it, and goes on
/// with the rest of the instance. No command does only this, so it is public only for
/// tests: a boundary event also goes on with a path of its own.
///
/// # Errors
///
/// [`Cause::NoSuchElementInstance`] and [`Cause::NotRunning`], as for a command.
#[doc(hidden)]
pub fn cancel_element(
    definition: &Definition,
    state: InstanceState,
    element_instance: Uuid,
    ctx: &Ctx<'_>,
) -> Result<Outcome, ExecutionError> {
    let now = ctx.clock.now();
    let mut run = Run::new(definition, state, ctx, &now);
    let result = if run.state.is_running() {
        let found = run.waiting(element_instance).map(|_| ());
        found.map(|()| run.cancel_part(Part::Element(element_instance)))
    } else {
        Err(Cause::NotRunning)
    };
    finish(run, result)
}

/// Follows what the command has begun, and checks the end.
fn finish(mut run: Run<'_>, result: Result<(), Cause>) -> Result<Outcome, ExecutionError> {
    let result = result.and_then(|()| run.follow_flows());
    match result.and_then(|stuck| run.check_size().map(|()| stuck)) {
        Ok(stuck) => Ok(Outcome {
            state: run.state,
            changes: run.changes,
            history: run.history,
            end: run.end,
            stuck,
            at: run.evaluation.clock.now(),
        }),
        Err(cause) => Err(ExecutionError {
            element: run
                .current
                .map(|idx| run.definition.process().element(idx).id.clone()),
            cause,
        }),
    }
}

/// A command while it runs.
pub(super) struct Run<'a> {
    pub(super) definition: &'a Definition,
    pub(super) ctx: &'a Ctx<'a>,
    /// Shared by all expressions of the command. Its clock stands still.
    pub(super) evaluation: Evaluation<'a>,
    pub(super) state: InstanceState,
    pub(super) changes: Changes,
    history: Vec<HistoryEvent>,
    end: Option<End>,
    pub(super) not_started: Paths<'a>,
    /// Loaded when the first path arrives at a join.
    pub(super) joins: Option<Joins>,
    /// The element that an error names.
    pub(super) current: Option<ElementIdx>,
    entered: usize,
    written: usize,
    /// What the names of tasks write. It does not count in `written` (ADR-0073).
    pub(super) names_written: usize,
    /// The paths that wait now, see [`CommandLimits::max_waiting`].
    pub(super) waiting: usize,
    pub(super) size: VariablesSize,
    /// The scope of what runs now; `None` is the process instance.
    pub(super) scope: Option<Uuid>,
    /// Whether [`cancel_part`](Self::cancel_part) has run, other than for the events of an
    /// activity that has ended.
    pub(super) canceled: bool,
    /// Whether the command is [`Command::Cancel`].
    is_cancel: bool,
    /// Whether the command is [`Command::FireTimer`].
    pub(super) fires_timer: bool,
}

impl<'a> Run<'a> {
    /// `now` is the time of the command.
    pub(super) fn new(
        definition: &'a Definition,
        state: InstanceState,
        ctx: &'a Ctx<'a>,
        now: &'a Timestamp,
    ) -> Self {
        let waiting = state.elements.values().map(ElementInstance::paths);
        let waiting = waiting.fold(0, usize::saturating_add);
        let size = VariablesSize::new(state.variables_size(), ctx.limits.max_instance_variables);
        Self {
            definition,
            ctx,
            evaluation: Evaluation::new(now, definition.options()),
            state,
            changes: Changes::default(),
            history: Vec::new(),
            end: None,
            not_started: Paths::default(),
            joins: None,
            current: None,
            entered: 0,
            written: 0,
            names_written: 0,
            waiting,
            size,
            scope: None,
            canceled: false,
            is_cancel: false,
            fires_timer: false,
        }
    }

    fn start(&mut self, start: Start) -> Result<(), Cause> {
        if self.state != InstanceState::new(self.state.id) {
            return Err(Cause::AlreadyStarted);
        }
        let Start {
            business_key,
            variables,
            start_user,
        } = start;
        let max_len = self.definition.options().max_identifier_len;
        if let Some(key) = &business_key {
            check_business_key(key, max_len).map_err(Cause::BusinessKey)?;
        }
        if let Some(user) = &start_user {
            identifier::check_exact(user, max_len).map_err(Cause::StartUser)?;
        }
        let len = |text: &Option<String>| text.as_ref().map_or(0, String::len);
        let size = len(&business_key).saturating_add(len(&start_user));
        self.charge(size)?;
        self.state.business_key.clone_from(&business_key);
        let row = InstanceRow {
            business_key,
            start_user,
        };
        self.changes.instance = Some(RowChange::Insert(row.clone()));
        let initiator = self.initiator(&row)?;
        self.record(size, HistoryEvent::InstanceStarted(row))?;
        // As in Camunda 7.24.0, a start variable of the same name wins
        // (`PvmExecutionImpl.start`).
        for (name, value) in initiator.into_iter().chain(variables) {
            self.set_local(self.state.id, name, value)?;
        }
        self.arrive(self.definition.start(), None)
    }

    /// The variable that `camunda:initiator` names. Without a start user it is
    /// `null`, as in Camunda 7.24.0 (`ExecutionEntity.initialize`).
    fn initiator(&self, row: &InstanceRow) -> Result<Option<(String, Variable)>, Cause> {
        let start = self.definition.process().element(self.definition.start());
        let Behavior::StartEvent(StartEventDef {
            initiator: Some(name),
            ..
        }) = &start.behavior
        else {
            return Ok(None);
        };
        let user = match &row.start_user {
            Some(user) => VariableValue::String(user.as_str().into()),
            None => VariableValue::Null,
        };
        let limits = &self.definition.options().limits;
        match Variable::new(user, limits) {
            Ok(value) => Ok(Some((name.clone(), value))),
            Err(error) => Err(Cause::Variable {
                name: name.clone(),
                error,
            }),
        }
    }

    /// Runs every path that has not started, and ends the instance if nothing
    /// waits then. Returns the joins if nothing else waits.
    fn follow_flows(&mut self) -> Result<Option<Stuck>, Cause> {
        while let Some((flow, scope)) = self.not_started.next() {
            self.scope = scope;
            self.arrive(self.definition.process().flow(flow).target, Some(flow))?;
        }
        if self.state.elements.is_empty() {
            self.end_instance()?;
            return Ok(None);
        }
        self.check_nothing_left_behind()?;
        self.stuck()
    }

    /// Starts an element, and leaves it unless it is a task or a join that waits.
    /// The path came by the flow `arrived_by` and has already passed a boundary
    /// before the element, see [`arrive`](Self::arrive).
    pub(super) fn enter(
        &mut self,
        idx: ElementIdx,
        arrived_by: Option<FlowIdx>,
    ) -> Result<(), Cause> {
        self.current = Some(idx);
        let element = self.definition.process().element(idx);
        if is_join(element) {
            return self.arrive_at_join(idx, arrived_by);
        }
        let id = (self.ctx.new_id)();
        self.begin(idx, id)?;
        let scopes = self.scopes(element, id);
        self.run_inputs(&element.io.inputs, (idx, id), &scopes)?;
        self.wait_at_events(idx, id, &scopes)?;
        if let Some(def) = element.behavior.external_task() {
            return self.create_external_task(idx, id, def, &scopes);
        }
        match &element.behavior {
            Behavior::UserTask(def) => self.create_user_task(idx, id, def, &scopes),
            Behavior::IntermediateCatchEvent(CatchEvent::Timer(timer)) => {
                self.create_timer(idx, id, timer, &scopes)
            }
            Behavior::ReceiveTask(message)
            | Behavior::IntermediateCatchEvent(CatchEvent::Message(message)) => {
                self.wait_for_message((idx, id), message, &scopes, None)
            }
            _ => self.leave(idx, id),
        }
    }

    /// Starts the element instance `id`.
    pub(super) fn begin(&mut self, idx: ElementIdx, id: Uuid) -> Result<(), Cause> {
        let max = self.ctx.limits.max_elements;
        if self.entered >= max {
            return Err(Cause::TooManyElements { max });
        }
        self.entered += 1;

        self.check_supported(idx)?;
        self.record(
            0,
            HistoryEvent::ElementStarted {
                id,
                parent: self.scope,
                element: idx,
            },
        )
    }

    /// Runs [`Command::Cancel`].
    fn cancel(&mut self) {
        self.is_cancel = true;
        self.cancel_part(Part::In(None));
    }

    pub(super) fn check_supported(&self, idx: ElementIdx) -> Result<(), Cause> {
        match unsupported(self.definition.process().element(idx)) {
            Some(part) => Err(Cause::NotSupported(part)),
            None => Ok(()),
        }
    }

    /// Ends the element instance `id` in the order of ADR-0058 point 5: the
    /// conditions of its flows do not see its outputs.
    pub(super) fn leave(&mut self, idx: ElementIdx, id: Uuid) -> Result<(), Cause> {
        let element = self.definition.process().element(idx);
        let scopes = self.scopes(element, id);
        let flows = self.choose_flows(idx, id, &scopes)?;
        self.run_outputs(&element.io.outputs, (idx, id), &scopes)?;
        if !self.definition.boundary_events(idx).is_empty() {
            self.cancel_part(Part::AttachedTo(id));
        }
        if scopes.first() == Some(&id) {
            self.remove_scope(id);
        }
        self.remove_waiting(id);
        self.record(0, HistoryEvent::ElementEnded { id })?;
        if element.asynchrony.after {
            return self.wait_after(idx, &flows);
        }
        let max = self.ctx.limits.max_elements;
        if !self.not_started.add(flows, self.scope, max) {
            return Err(Cause::TooManyElements { max });
        }
        Ok(())
    }

    /// The flows to follow after the element instance `id`, as in Camunda 7
    /// (`BpmnActivityBehavior`, `ExclusiveGatewayActivityBehavior`, 7.24.0).
    /// The default flow is only taken if no other one matches.
    fn choose_flows(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        scopes: &[Uuid],
    ) -> Result<Cow<'a, [FlowIdx]>, Cause> {
        let element = self.definition.process().element(idx);
        let outgoing = element.outgoing.as_slice();
        if matches!(element.behavior, Behavior::Gateway(GatewayKind::Parallel)) {
            return Ok(Cow::Borrowed(outgoing));
        }
        let default = element.default_flow;
        let only_first = matches!(element.behavior, Behavior::Gateway(GatewayKind::Exclusive));
        if !only_first && default.is_none() && !self.definition.has_conditions(idx) {
            return Ok(Cow::Borrowed(outgoing));
        }
        let mut chosen = Vec::new();
        for flow in outgoing {
            if default == Some(*flow) || !self.matches(*flow, id, scopes)? {
                continue;
            }
            if only_first {
                return Ok(Cow::Borrowed(std::slice::from_ref(flow)));
            }
            chosen.push(*flow);
        }
        if chosen.is_empty() {
            // An element without outgoing flows is done above, unless it is a
            // gateway, which must go on.
            return match &element.default_flow {
                Some(flow) => Ok(Cow::Borrowed(std::slice::from_ref(flow))),
                None => Err(Cause::NoMatchingFlow),
            };
        }
        if chosen.len() == outgoing.len() {
            return Ok(Cow::Borrowed(outgoing));
        }
        Ok(Cow::Owned(chosen))
    }

    /// Whether the flow has no condition or a true one, when the element
    /// instance `id` is left. `scopes` are those of the element.
    fn matches(&mut self, flow: FlowIdx, id: Uuid, scopes: &[Uuid]) -> Result<bool, Cause> {
        let sequence_flow = self.definition.process().flow(flow);
        let Some(condition) = sequence_flow.condition else {
            return Ok(true);
        };
        let Condition {
            holds,
            mut warnings,
        } = self
            .definition
            .expressions()
            .condition(condition, &self.state.visible(scopes), &mut self.evaluation)
            .map_err(|error| Cause::Condition {
                flow: sequence_flow.id.clone(),
                error,
            })?;
        if !warnings.is_empty() {
            // A loop can keep hundreds of thousands of these lists.
            warnings.shrink_to_fit();
            let size = warnings_size(&warnings);
            self.record(size, HistoryEvent::ConditionWarnings { id, flow, warnings })?;
        }
        Ok(holds)
    }

    /// Only for an instance that runs.
    fn end_instance(&mut self) -> Result<(), Cause> {
        let ended = InstanceState::new(self.state.id);
        self.size.clear();
        let row = self.changes.instance.take();
        self.changes.instance = RowChange::Delete.after(row.clone());
        let mut end = End {
            started: match row {
                Some(RowChange::Insert(row)) => Some(row),
                _ => None,
            },
            element: self.current,
            canceled: self.is_cancel,
            variables: BTreeMap::new(),
            changed: BTreeSet::new(),
        };
        for (key, variable) in std::mem::replace(&mut self.state, ended).variables {
            if key.0 == self.state.id {
                if self.changes.variables.contains_key(&key) {
                    end.changed.insert(key.1.clone());
                }
                end.variables.insert(key.1.clone(), variable);
            }
            RowChange::Delete.add_to(&mut self.changes.variables, key);
        }
        self.end = Some(end);
        if self.canceled {
            self.record_charged(HistoryEvent::InstanceEnded);
            return Ok(());
        }
        self.record(0, HistoryEvent::InstanceEnded)
    }

    /// Adds a step to the history. `size` is that of its texts and values.
    pub(super) fn record(&mut self, size: usize, event: HistoryEvent) -> Result<(), Cause> {
        self.charge(size)?;
        self.record_charged(event);
        Ok(())
    }

    /// Adds a step that was counted while it was built, or that does not count.
    pub(super) fn record_charged(&mut self, event: HistoryEvent) {
        self.history.push(event);
    }

    /// The bytes that the command may still write.
    pub(super) fn left_to_write(&self) -> usize {
        self.ctx.limits.max_written.saturating_sub(self.written)
    }

    pub(super) fn too_much_written(&self) -> Cause {
        Cause::TooMuchWritten {
            max: self.ctx.limits.max_written,
        }
    }

    /// Counts one row or step that is written.
    pub(super) fn charge(&mut self, size: usize) -> Result<(), Cause> {
        self.written = self.written.saturating_add(size.max(MIN_WRITTEN));
        if self.written > self.ctx.limits.max_written {
            return Err(self.too_much_written());
        }
        Ok(())
    }
}

/// What warnings in the history count.
pub(super) fn warnings_size(warnings: &[Warning]) -> usize {
    warnings
        .iter()
        .map(|warning| MIN_WRITTEN + warning.message.len())
        .sum()
}

/// Like every identifier, except that it can be empty or blank.
fn check_business_key(key: &str, max_len: usize) -> Result<(), IdentifierError> {
    match identifier::check_exact(key, max_len) {
        // A line break is blank, too.
        Err(IdentifierError::Empty) if identifier::unsafe_char(key).is_some() => {
            Err(IdentifierError::UnsafeCharacter)
        }
        Err(IdentifierError::Empty) => Ok(()),
        result => result,
    }
}

/// The part of `element` that cannot be executed yet, if there is one.
fn unsupported(element: &Element) -> Option<&'static str> {
    match &element.behavior {
        // The parser refuses them.
        Behavior::Gateway(GatewayKind::Inclusive | GatewayKind::EventBased) => {
            Some("this kind of gateway")
        }
        // `Definition::new` refuses it.
        Behavior::BusinessRuleTask(BusinessRule::Decision(_)) => Some("a DMN decision"),
        Behavior::StartEvent(_)
        | Behavior::EndEvent(EndResult::None | EndResult::Terminate | EndResult::Message(_))
        | Behavior::Gateway(GatewayKind::Exclusive | GatewayKind::Parallel)
        | Behavior::IntermediateThrowEvent
        | Behavior::IntermediateCatchEvent(CatchEvent::Timer(_) | CatchEvent::Message(_))
        | Behavior::BoundaryEvent(_)
        | Behavior::ServiceTask(_)
        | Behavior::SendTask(_)
        | Behavior::ReceiveTask(_)
        | Behavior::MessageThrowEvent(_)
        | Behavior::BusinessRuleTask(BusinessRule::External(_))
        | Behavior::UserTask(_)
        | Behavior::ManualTask
        | Behavior::Task => None,
    }
}
