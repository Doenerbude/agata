//! Loading and storing one process instance (ENG-1).
//!
//! **The names in the rows are kept for as long as instances run**: the kinds of
//! waiting elements, the types of elements, the fields of tasks and the bindings
//! of forms. An earlier or later version reads them, so a name never changes.
//!
//! What is loaded is checked like input: a row that the core cannot have left
//! like this is an error that names it, and never a panic. The messages contain
//! no values.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use agata_model::CompiledProcess;
use agata_model::diagnostics::quote;
use agata_model::model::{Behavior, ElementIdx, FlowIdx, GatewayKind};
use agata_store_pg::StoreError;
use agata_store_pg::instance::{self as rows, LoadedElement, LoadedRow, LoadedVariable, Target};
use jiff::Timestamp;
use sqlx::PgTransaction;
use uuid::Uuid;

use super::history;
use crate::core::{
    Changes, Ctx, Definition, ElementInstance, End, ExecutionError, ExternalTaskRow, Field, Form,
    FormBinding, InstanceState, JobKind, JobRow, Kind, Outcome, RowChange, SubscriptionRow,
    UserTaskRow, cancel, check_joins,
};
use crate::id::new_id;
use crate::variable::{JsonError, Variable};

#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum RuntimeError {
    #[error("the stored process instance {instance} is damaged: {damage}")]
    Damaged { instance: Uuid, damage: Damage },
    /// The outcome is not one of the core, or belongs to another definition.
    #[error("the changes of the process instance {0} do not fit together")]
    UnexpectedChange(Uuid),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Only the message, as for [`StoreError`].
impl fmt::Debug for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RuntimeError({self})")
    }
}

/// What is wrong with the rows of an instance.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Damage {
    #[error("the element instance {id} is at the unknown element '{}'", quote(.element))]
    UnknownElement { id: Uuid, element: String },
    #[error("the element instance {id} has the unknown flow '{}'", quote(.flow))]
    UnknownFlow { id: Uuid, flow: String },
    #[error("the element instance {id} has the unknown kind '{}'", quote(.kind))]
    UnknownKind { id: Uuid, kind: String },
    #[error("the element '{}' has the type '{}' in the element instance {id}", quote(.element), quote(.element_type))]
    ElementType {
        id: Uuid,
        element: String,
        element_type: String,
    },
    /// The element never waits like this, or the flow is not one of it.
    #[error("the element '{}' cannot wait as '{kind}' in the element instance {id}", quote(.element))]
    Kind {
        id: Uuid,
        element: String,
        kind: &'static str,
    },
    /// Only other kinds of elements have a value there.
    #[error("the element instance {id} has a value in '{column}'")]
    UnexpectedValue { id: Uuid, column: &'static str },
    #[error("the paths that wait at the join '{}' do not fit its incoming flows", quote(.element))]
    Arrivals { element: String },
    #[error("the element instance {id} is in an unknown scope")]
    ElementScope { id: Uuid },
    #[error("the element instance {id} cannot be attached where it is")]
    Attached { id: Uuid },
    #[error("the variable '{}' belongs to an unknown scope", quote(.name))]
    VariableScope { name: String },
    #[error("the variable '{}' cannot be read: {error}", quote(.name))]
    Variable { name: String, error: JsonError },
    /// Loading ends before more memory is used than
    /// [`LockedInstance::loading_memory`] has said.
    #[error("its variables are larger than recorded")]
    Size,
    #[error("nothing waits in it")]
    Nothing,
}

/// An instance that this transaction has locked. Whatever is loaded for it
/// belongs to the same transaction.
pub struct LockedInstance {
    pub id: Uuid,
    row: rows::LockedRow,
}

/// Does not show the business key, which can be personal data.
impl fmt::Debug for LockedInstance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LockedInstance")
            .field("id", &self.id)
            .field("definition", &self.row.definition_id)
            .finish_non_exhaustive()
    }
}

impl LockedInstance {
    /// The ID of its process definition.
    pub fn definition(&self) -> Uuid {
        self.row.definition_id
    }

    /// The oldest format that a node must know to change the instance. `None` if its
    /// definition is missing.
    pub(super) fn format(&self) -> Option<i16> {
        self.row.format
    }

    /// The most memory that [`load`] takes at once for the variables, the loaded
    /// state included. It is known before any of them is read.
    ///
    /// # Errors
    ///
    /// [`Damage::Size`] if the row has impossible sizes.
    pub fn loading_memory(&self) -> Result<usize, RuntimeError> {
        self.sizes()
            .map(|(size, json_size)| loading_memory(size, json_size))
    }

    /// The sums of [`Variable::written`] and [`Variable::json_len`].
    pub(super) fn sizes(&self) -> Result<(usize, usize), RuntimeError> {
        let size = usize::try_from(self.row.variables_size);
        let json_size = usize::try_from(self.row.variables_json_size);
        match (size, json_size) {
            (Ok(size), Ok(json_size)) => Ok((size, json_size)),
            _ => Err(self.damaged(Damage::Size)),
        }
    }

    fn damaged(&self, damage: Damage) -> RuntimeError {
        RuntimeError::Damaged {
            instance: self.id,
            damage,
        }
    }
}

/// The factors are measured (`tests/pg_memory.rs`). Many small variables take up
/// to six times what they count. While a large text is received, buffers that
/// double have almost four times its JSON.
pub(super) fn loading_memory(size: usize, json_size: usize) -> usize {
    size.saturating_mul(6)
        .saturating_add(json_size.saturating_mul(4))
}

/// Locks an instance until the end of the transaction. `None` if there is no such
/// instance or another transaction has locked it: this never waits (ADR-0064).
///
/// # Errors
///
/// Only those of the database.
pub async fn lock(
    transaction: &mut PgTransaction<'_>,
    instance: Uuid,
) -> Result<Option<LockedInstance>, RuntimeError> {
    lock_target(transaction, Target::Instance(instance)).await
}

/// As [`lock`], also for the instance of a task.
pub(super) async fn lock_target(
    transaction: &mut PgTransaction<'_>,
    target: Target,
) -> Result<Option<LockedInstance>, RuntimeError> {
    let row = rows::lock(transaction, target).await?;
    Ok(row.map(|row| LockedInstance { id: row.id, row }))
}

/// Loads the state of an instance, as the last command has left it.
///
/// # Errors
///
/// [`RuntimeError::Damaged`] if the rows make no sense for this definition.
pub async fn load(
    transaction: &mut PgTransaction<'_>,
    instance: &LockedInstance,
    definition: &Definition,
) -> Result<InstanceState, RuntimeError> {
    let state = read(transaction, instance, definition).await?;
    check(&state, definition).map_err(|damage| instance.damaged(damage))?;
    Ok(state)
}

/// An instance that was loaded without its variables, and perhaps without some
/// elements, so all it can do is end.
#[derive(Debug)]
pub struct ToCancel(InstanceState);

impl ToCancel {
    /// Does the same as [`Command::Cancel`](crate::core::Command::Cancel).
    /// [`store`] then deletes the instance and completes its history, also with the
    /// variables that were not loaded.
    ///
    /// # Errors
    ///
    /// None is known: nothing is evaluated, and no limit applies.
    pub fn cancel(self, definition: &Definition, ctx: &Ctx<'_>) -> Result<Outcome, ExecutionError> {
        cancel(definition, self.0, ctx)
    }
}

/// Loads what is needed to cancel an instance: only its elements, and of these
/// only what the history names. No damage of the rows stands in the way: an
/// element that nobody knows any more is left out, and the log says so. [`store`]
/// deletes everything all the same, and the history says that all of it was
/// canceled.
///
/// # Errors
///
/// Only those of the database.
pub async fn load_to_cancel(
    transaction: &mut PgTransaction<'_>,
    instance: &LockedInstance,
    definition: &Definition,
) -> Result<ToCancel, RuntimeError> {
    let mut state = InstanceState::new(instance.id);
    let mut unknown = 0_usize;
    let mut first = None;
    rows::load(transaction, instance.id, false, |row| {
        if let LoadedRow::Element(row) = row {
            match element_to_cancel(definition.process(), &row) {
                Ok(element) => {
                    state.elements.insert(row.id, element);
                }
                Err(damage) => {
                    unknown += 1;
                    first.get_or_insert(damage);
                }
            }
        }
        Ok::<_, RuntimeError>(())
    })
    .await?;
    if let Some(damage) = first {
        let instance = instance.id;
        tracing::warn!(%instance, unknown, %damage, "canceling a damaged process instance");
    }
    Ok(ToCancel(state))
}

/// Reads all rows of an instance that goes on.
async fn read(
    transaction: &mut PgTransaction<'_>,
    instance: &LockedInstance,
    definition: &Definition,
) -> Result<InstanceState, RuntimeError> {
    let process = definition.process();
    let mut state = InstanceState::new(instance.id);
    state.business_key.clone_from(&instance.row.business_key);
    let (mut size_left, mut json_left) = instance.sizes()?;
    rows::load(transaction, instance.id, true, |row| {
        match row {
            LoadedRow::Element(row) => {
                let id = row.id;
                element(process, row).map(|element| {
                    state.elements.insert(id, element);
                })
            }
            LoadedRow::Variable(row) => {
                let key = (row.scope, row.name.clone());
                variable(row, &mut size_left, &mut json_left).map(|variable| {
                    state.variables.insert(key, variable);
                })
            }
        }
        .map_err(|damage| instance.damaged(damage))
    })
    .await?;
    if state.elements.is_empty() {
        return Err(instance.damaged(Damage::Nothing));
    }
    Ok(state)
}

fn element(process: &CompiledProcess, row: LoadedElement) -> Result<ElementInstance, Damage> {
    let ElementInstance {
        element,
        parent,
        attached_to,
        kind,
    } = element_to_cancel(process, &row)?;
    let LoadedElement {
        id,
        element: name,
        element_type,
        flow,
        arrivals,
        ..
    } = row;
    let find = |flow: String| match process.flow_by_id.get(&flow) {
        Some(idx) => Ok(*idx),
        None => Err(Damage::UnknownFlow { id, flow }),
    };
    let unexpected = |column| Err(Damage::UnexpectedValue { id, column });
    if arrivals.is_some() && !matches!(kind, Kind::Join { .. }) {
        return unexpected("join_arrivals");
    }
    let kind = match kind {
        Kind::AsyncBefore { .. } => Kind::AsyncBefore {
            arrived_by: flow.map(find).transpose()?,
        },
        Kind::AsyncAfter { .. } => Kind::AsyncAfter {
            flow: flow.map(find).transpose()?,
        },
        _ if flow.is_some() => return unexpected("flow_id"),
        Kind::Join { .. } => {
            // Without an entry, `check` finds that the arrivals do not fit.
            let arrivals: Option<Vec<String>> = arrivals.unwrap_or_default().into_iter().collect();
            let arrivals = arrivals.unwrap_or_default().into_iter().map(find);
            Kind::Join {
                arrivals: arrivals.collect::<Result<_, _>>()?,
            }
        }
        kind @ (Kind::ExternalTask | Kind::UserTask | Kind::Timer | Kind::Message) => kind,
    };
    let expected = process.get_element(element).map(|e| type_name(&e.behavior));
    if expected != Some(&element_type) {
        return Err(Damage::ElementType {
            id,
            element: name,
            element_type,
        });
    }
    Ok(ElementInstance {
        element,
        parent,
        attached_to,
        kind,
    })
}

/// The element and its kind, without the flows.
fn element_to_cancel(
    process: &CompiledProcess,
    row: &LoadedElement,
) -> Result<ElementInstance, Damage> {
    let id = row.id;
    let Some(element) = process.by_id.get(&row.element).copied() else {
        let element = row.element.clone();
        return Err(Damage::UnknownElement { id, element });
    };
    let kind = match row.kind.as_str() {
        ASYNC_BEFORE => Kind::AsyncBefore { arrived_by: None },
        ASYNC_AFTER => Kind::AsyncAfter { flow: None },
        JOIN => Kind::Join {
            arrivals: Vec::new(),
        },
        EXTERNAL_TASK => Kind::ExternalTask,
        USER_TASK => Kind::UserTask,
        TIMER => Kind::Timer,
        MESSAGE => Kind::Message,
        _ => {
            let kind = row.kind.clone();
            return Err(Damage::UnknownKind { id, kind });
        }
    };
    Ok(ElementInstance {
        element,
        parent: row.parent,
        attached_to: row.attached_to,
        kind,
    })
}

/// `size_left` and `json_left` are the sizes of the variables that are still to
/// come, as the instance has recorded them.
fn variable(
    row: LoadedVariable<'_>,
    size_left: &mut usize,
    json_left: &mut usize,
) -> Result<Variable, Damage> {
    let take = |left: &mut usize, size| {
        *left = left.checked_sub(size).ok_or(Damage::Size)?;
        Ok(())
    };
    let read = match row.value {
        Some(json) => {
            take(json_left, json.len())?;
            Variable::from_stored(&row.kind, json)
        }
        None => Err(JsonError::MissingValue),
    };
    match read {
        Ok(variable) => {
            take(size_left, variable.written(&row.name))?;
            Ok(variable)
        }
        Err(error) => Err(Damage::Variable {
            name: row.name,
            error,
        }),
    }
}

/// Whether the core can go on with the state.
fn check(state: &InstanceState, definition: &Definition) -> Result<(), Damage> {
    let process = definition.process();
    let name = |idx| {
        let element = process.get_element(idx);
        element.map(|e| e.id.clone()).unwrap_or_default()
    };
    for (id, instance) in &state.elements {
        if !can_wait(definition, instance) {
            return Err(Damage::Kind {
                id: *id,
                element: name(instance.element),
                kind: kind_name(&instance.kind),
            });
        }
        // Only a boundary event is attached, in the scope of its activity, which works.
        if let Some(activity) = instance.attached_to {
            let activity = state.elements.get(&activity);
            let event = process.get_element(instance.element);
            let event = event.and_then(|event| event.behavior.boundary());
            let fits = |a: &ElementInstance| {
                a.parent == instance.parent
                    && a.attached_to.is_none()
                    && matches!(a.kind, Kind::ExternalTask | Kind::UserTask | Kind::Message)
                    && event.is_some_and(|event| event.attached_to == a.element)
            };
            if !activity.is_some_and(fits) {
                return Err(Damage::Attached { id: *id });
            }
        }
    }
    if state.elements.values().any(|e| e.parent.is_some()) {
        // Every scope is there, and none is in itself.
        let known = state.with_inner(|_, instance| instance.parent.is_none());
        if let Some(id) = state.elements.keys().find(|id| !known.contains(id)) {
            return Err(Damage::ElementScope { id: *id });
        }
    }
    check_joins(process, state).map_err(|idx| Damage::Arrivals { element: name(idx) })?;
    for (scope, name) in state.variables.keys() {
        if *scope != state.id && !state.elements.contains_key(scope) {
            return Err(Damage::VariableScope { name: name.clone() });
        }
    }
    Ok(())
}

/// Whether the element can wait like this. [`check_joins`] looks at the joins.
fn can_wait(definition: &Definition, instance: &ElementInstance) -> bool {
    let process = definition.process();
    let idx = instance.element;
    let Some(element) = process.get_element(idx) else {
        return false;
    };
    match instance.kind {
        Kind::AsyncBefore { arrived_by } => {
            element.asynchrony.before
                && match arrived_by.map(|flow| process.get_flow(flow)) {
                    Some(flow) => flow.is_some_and(|flow| flow.target == idx),
                    None => idx == definition.start() || element.behavior.boundary().is_some(),
                }
        }
        Kind::AsyncAfter { flow } => {
            element.asynchrony.after
                && match flow.map(|flow| process.get_flow(flow)) {
                    Some(flow) => flow.is_some_and(|flow| flow.source == idx),
                    None => element.outgoing.is_empty(),
                }
        }
        Kind::Join { .. } => true,
        Kind::ExternalTask => element.behavior.external_task().is_some(),
        Kind::UserTask => matches!(element.behavior, Behavior::UserTask(_)),
        Kind::Timer if instance.attached_to.is_some() => {
            element.behavior.boundary().is_some() && element.behavior.time().is_some()
        }
        Kind::Timer => element.behavior.timer().is_some(),
        Kind::Message => {
            let is_event = element.behavior.boundary().is_some();
            element.behavior.message().is_some() && is_event == instance.attached_to.is_some()
        }
    }
}

/// How large the variables of an instance are after a command, and what it writes.
/// Adding this up takes a while for many variables, so it is done once, together
/// with the command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Sizes {
    /// The sums of [`Variable::written`] and [`Variable::json_len`]; 0 if the
    /// instance has ended.
    variables: (usize, usize),
    /// The sum of [`Variable::written`] of the final variables.
    last_variables: usize,
    /// The bytes of the new and changed rows: the JSON of variables, and texts.
    written: usize,
    /// The memory for the steps and warnings of the history.
    history: usize,
}

impl Sizes {
    pub(super) fn new(process: &CompiledProcess, outcome: &Outcome) -> Self {
        let Some(end) = &outcome.end else {
            let variables = outcome.state.variables.values().map(Variable::json_len);
            let json_size = variables.fold(0, usize::saturating_add);
            return Self {
                variables: (outcome.state.variables_size(), json_size),
                last_variables: 0,
                written: written(&outcome.changes),
                history: history::writing_memory(process, &outcome.history),
            };
        };
        // PostgreSQL copies the variables, so this sends nothing that grows.
        if end.canceled {
            return Self::default();
        }
        let last = end.variables.iter();
        let last = last.map(|(name, variable)| variable.written(name));
        let sent = changed_variables(end)
            .map(|(name, variable)| variable.json_len().saturating_add(name.len() + ROW));
        Self {
            variables: (0, 0),
            last_variables: last.fold(0, usize::saturating_add),
            written: sent.fold(ROW, usize::saturating_add),
            history: history::writing_memory(process, &outcome.history),
        }
    }

    /// What [`load`] needs for the instance afterwards.
    pub(super) fn loading_memory(self) -> usize {
        loading_memory(self.variables.0, self.variables.1)
    }

    /// The most memory that the state and [`store`] take together. The factors are
    /// measured (`tests/pg_memory.rs`): each value is a text first, and is then
    /// copied to a buffer that doubles when it is full.
    pub(super) fn writing_memory(self) -> usize {
        self.variables
            .0
            .saturating_add(self.last_variables)
            .saturating_mul(6)
            .saturating_add(self.written.saturating_mul(6))
            .saturating_add(self.history)
    }
}

/// What a command reserves before it writes; public only for tests.
#[doc(hidden)]
pub fn writing_memory(definition: &Definition, outcome: &Outcome) -> usize {
    Sizes::new(definition.process(), outcome).writing_memory()
}

/// More than the columns and lists of a row without its texts and JSON.
const ROW: usize = 512;

/// The least that [`Sizes::writing_memory`] will be if the instance gets these
/// variables.
pub(super) fn memory_for(variables: &BTreeMap<String, Variable>) -> usize {
    let sizes = variables.iter().map(|(name, variable)| {
        let row = variable.json_len().saturating_add(name.len() + ROW);
        variable.written(name).saturating_add(row).saturating_mul(6)
    });
    sizes.fold(0, usize::saturating_add)
}

/// The bytes of all rows that [`store`] sends, with [`ROW`] for each.
fn written(changes: &Changes) -> usize {
    /// A candidate with its place in a list.
    const TEXT: usize = 32;

    fn new<K, T>(rows: &BTreeMap<K, RowChange<T>>) -> impl Iterator<Item = &T> {
        rows.values().filter_map(|change| match change {
            RowChange::Insert(row) | RowChange::Update(row) => Some(row),
            RowChange::Delete => None,
        })
    }
    let texts = |list: &[String]| list.iter().map(|text| text.len() + TEXT).sum::<usize>();
    let len = |text: &Option<String>| text.as_ref().map_or(0, String::len);
    let rows = changes.elements.len()
        + changes.external_tasks.len()
        + changes.user_tasks.len()
        + changes.jobs.len()
        + changes.subscriptions.len()
        + changes.variables.len()
        + 1;
    let variables = changes.variables.iter().map(|((_, name), change)| {
        let json = match change {
            RowChange::Insert(row) | RowChange::Update(row) => row.json_len(),
            RowChange::Delete => 0,
        };
        json.saturating_add(name.len())
    });
    let arrivals = new(&changes.elements).map(|element| match &element.kind {
        Kind::Join { arrivals } => arrivals.len() * TEXT,
        _ => 0,
    });
    let topics = new(&changes.external_tasks).map(|task| task.topic.len());
    let tasks = new(&changes.user_tasks).map(|task| {
        let form = match &task.form {
            None => 0,
            Some(Form::Key(key)) => key.len(),
            Some(Form::Ref { id, binding }) => {
                id.len()
                    + match binding {
                        FormBinding::VersionTag(tag) => tag.len(),
                        _ => 0,
                    }
            }
        };
        len(&task.name)
            + len(&task.assignee)
            + texts(&task.candidate_users)
            + texts(&task.candidate_groups)
            + form
    });
    let cycles = new(&changes.jobs).map(|job| {
        let repeat = match &job.kind {
            JobKind::Timer {
                repeat: Some(repeat),
                ..
            } => repeat.cycle.len(),
            JobKind::Timer { .. } | JobKind::Async => 0,
        };
        job.retry_cycle.as_str().len() + repeat
    });
    let messages = new(&changes.subscriptions).map(|row| row.name.len());
    variables
        .chain(cycles)
        .chain(messages)
        .chain(arrivals)
        .chain(topics)
        .chain(tasks)
        .fold(rows.saturating_mul(ROW), usize::saturating_add)
}

/// Stores what a command has changed, and its history (ADR-0070). `definition_id`
/// is the row of `definition`. If the instance has ended, all its rows are deleted,
/// and only the history is left.
///
/// # Errors
///
/// [`StoreError::RowsMissing`] if the stored instance is not the one that the
/// command started from. After any error, the transaction must be rolled back.
pub async fn store(
    transaction: &mut PgTransaction<'_>,
    definition_id: Uuid,
    definition: &Definition,
    outcome: &Outcome,
) -> Result<(), RuntimeError> {
    let sizes = Sizes::new(definition.process(), outcome);
    store_rows(transaction, definition_id, definition, outcome, sizes).await?;
    store_warnings(transaction, definition, outcome).await
}

/// The first part of [`store`], with the [`Sizes`] of the outcome: everything but
/// the warnings, in one statement.
pub(super) async fn store_rows(
    transaction: &mut PgTransaction<'_>,
    definition_id: Uuid,
    definition: &Definition,
    outcome: &Outcome,
    sizes: Sizes,
) -> Result<(), RuntimeError> {
    let instance = outcome.state.id;
    let process = definition.process();
    let unexpected = || RuntimeError::UnexpectedChange(instance);
    let steps = history::steps(process, &outcome.history).ok_or_else(unexpected)?;
    match (&outcome.end, &outcome.changes.instance) {
        (Some(end), row) if end.started.is_some() == row.is_none() => {
            let end = ended_rows(definition_id, process, outcome, end, steps);
            let known = rows::end(transaction, &end.ok_or_else(unexpected)?).await?;
            warn_of_missing(instance, usize::from(!known));
        }
        (None, None | Some(RowChange::Insert(_))) => {
            let write = changed_rows(definition_id, process, outcome, sizes, steps);
            let missing = rows::write(transaction, &write.ok_or_else(unexpected)?).await?;
            warn_of_missing(instance, missing);
        }
        _ => return Err(unexpected()),
    }
    Ok(())
}

/// The second part of [`store`]: one more statement if there are warnings.
pub(super) async fn store_warnings(
    transaction: &mut PgTransaction<'_>,
    definition: &Definition,
    outcome: &Outcome,
) -> Result<(), RuntimeError> {
    let instance = outcome.state.id;
    let warnings = history::warnings(definition.process(), &outcome.history)
        .ok_or(RuntimeError::UnexpectedChange(instance))?;
    Ok(rows::write_warnings(transaction, instance, outcome.at, &warnings).await?)
}

/// Ends an instance whose definition cannot be loaded, as a `Cancel` does.
pub(super) async fn end_without_definition(
    transaction: &mut PgTransaction<'_>,
    instance: &LockedInstance,
    at: Timestamp,
) -> Result<(), RuntimeError> {
    let end = rows::End {
        instance: instance.id,
        start: None,
        state: rows::TERMINATED,
        element: None,
        at,
        steps: rows::Steps::default(),
        variables: Vec::new(),
    };
    let known = rows::end(transaction, &end).await?;
    warn_of_missing(instance.id, usize::from(!known));
    Ok(())
}

/// The history is no reason to stop an instance. It can lack rows only if somebody
/// has deleted them, or if an earlier version has written the instance.
fn warn_of_missing(instance: Uuid, rows: usize) {
    if rows > 0 {
        tracing::warn!(%instance, rows, "the history of a process instance lacks rows");
    }
}

/// The final variables that have no row with their value.
fn changed_variables(end: &End) -> impl Iterator<Item = (&String, &Variable)> {
    let changed = end.changed.iter();
    changed.filter_map(|name| end.variables.get_key_value(name))
}

/// `None` if the end does not fit to the process.
fn ended_rows<'a>(
    definition: Uuid,
    process: &'a CompiledProcess,
    outcome: &'a Outcome,
    end: &'a End,
    steps: rows::Steps<'a>,
) -> Option<rows::End<'a>> {
    let instance = outcome.state.id;
    let start = end.started.as_ref();
    Some(rows::End {
        instance,
        start: start.map(|row| rows::Started {
            definition,
            definition_key: &process.key,
            business_key: row.business_key.as_deref(),
            start_user: row.start_user.as_deref(),
        }),
        state: if end.canceled {
            rows::TERMINATED
        } else {
            rows::COMPLETED
        },
        element: match end.element {
            Some(element) => Some(element_id(process, element)?),
            None => None,
        },
        at: outcome.at,
        steps,
        variables: changed_variables(end)
            .map(|(name, variable)| (new_id(), variable_row(instance, name, variable)))
            .collect(),
    })
}

/// `None` if the changes do not fit together.
fn changed_rows<'a>(
    definition: Uuid,
    process: &'a CompiledProcess,
    outcome: &'a Outcome,
    sizes: Sizes,
    history: rows::Steps<'a>,
) -> Option<rows::Write<'a>> {
    let Outcome { state, changes, .. } = outcome;
    // Every field, so that none can be forgotten.
    let Changes {
        instance,
        elements,
        external_tasks,
        user_tasks,
        jobs,
        subscriptions,
        variables,
    } = changes;
    let start = match instance {
        Some(RowChange::Insert(row)) => Some(row),
        _ => None,
    };
    let mut write = rows::Write {
        instance: state.id,
        is_new: start.is_some(),
        definition,
        definition_key: &process.key,
        business_key: state.business_key.as_deref(),
        start_user: start.and_then(|row| row.start_user.as_deref()),
        stuck: outcome.stuck.is_some(),
        variables_size: number(sizes.variables.0),
        variables_json_size: number(sizes.variables.1),
        at: outcome.at,
        new_elements: Vec::new(),
        changed_elements: Vec::new(),
        deleted_elements: Vec::new(),
        new_external_tasks: Vec::new(),
        deleted_external_tasks: Vec::new(),
        new_user_tasks: Vec::new(),
        deleted_user_tasks: Vec::new(),
        new_jobs: Vec::new(),
        deleted_jobs: Vec::new(),
        new_subscriptions: Vec::new(),
        deleted_subscriptions: Vec::new(),
        new_variables: Vec::new(),
        changed_variables: Vec::new(),
        deleted_variables: Vec::new(),
        history,
    };
    // Whatever has others in it or attached to it gets the first of them together with its
    // row. So this finds all of them, and for one that it did not, storing is an error.
    let new = elements.values().filter_map(|change| match change {
        RowChange::Insert(row) => Some(row.outer()),
        RowChange::Update(_) | RowChange::Delete => None,
    });
    let outer: BTreeSet<Uuid> = new.flatten().collect();
    for (id, change) in elements {
        let row = |row| element_row(process, *id, row, outer.contains(id));
        match change {
            RowChange::Insert(new) => write.new_elements.push(row(new)?),
            RowChange::Update(changed) => write.changed_elements.push(row(changed)?),
            RowChange::Delete => write.deleted_elements.push(*id),
        }
    }
    // The core only creates and deletes tasks, jobs and subscriptions.
    let element = |id: &Uuid| element_id(process, state.elements.get(id)?.element);
    for (id, change) in external_tasks {
        match change {
            RowChange::Insert(row) => {
                let task = external_task_row(*id, element(id)?, row);
                write.new_external_tasks.push(task);
            }
            RowChange::Update(_) => return None,
            RowChange::Delete => write.deleted_external_tasks.push(*id),
        }
    }
    for (id, change) in user_tasks {
        match change {
            RowChange::Insert(row) => {
                let task = user_task_row(*id, element(id)?, row);
                write.new_user_tasks.push(task);
            }
            RowChange::Update(_) => return None,
            RowChange::Delete => write.deleted_user_tasks.push(*id),
        }
    }
    for (id, change) in jobs {
        match change {
            RowChange::Insert(JobRow {
                kind,
                retry_cycle,
                priority,
            }) => {
                let (kind, planned_at, pause, repeat) = match kind {
                    JobKind::Async => (rows::ASYNC_JOB, None, Duration::ZERO, None),
                    JobKind::Timer { at, pause, repeat } => {
                        let repeat = repeat.as_ref();
                        let repeat = repeat.map(|repeat| (repeat.cycle.as_str(), repeat.from));
                        let pause = pause.unsigned_abs();
                        (rows::TIMER_JOB, Some(*at), pause, repeat)
                    }
                };
                write.new_jobs.push(rows::Job {
                    id: *id,
                    kind,
                    planned_at,
                    pause,
                    retries: i32::try_from(retry_cycle.attempts()).ok()?,
                    retry_policy: retry_cycle.as_str(),
                    priority: *priority,
                    repeat,
                });
            }
            RowChange::Update(_) => return None,
            RowChange::Delete => write.deleted_jobs.push(*id),
        }
    }
    for (id, change) in subscriptions {
        match change {
            RowChange::Insert(SubscriptionRow { name }) => {
                write.new_subscriptions.push(rows::Subscription {
                    id: *id,
                    element: element(id)?,
                    name,
                });
            }
            RowChange::Update(_) => return None,
            RowChange::Delete => write.deleted_subscriptions.push(*id),
        }
    }
    for ((scope, name), change) in variables {
        match change {
            RowChange::Insert(row) => {
                let variable = variable_row(*scope, name, row);
                write.new_variables.push((new_id(), variable));
            }
            RowChange::Update(row) => {
                let variable = variable_row(*scope, name, row);
                write.changed_variables.push(variable);
            }
            RowChange::Delete => write.deleted_variables.push((*scope, name)),
        }
    }
    Some(write)
}

fn element_row<'a>(
    process: &'a CompiledProcess,
    id: Uuid,
    instance: &ElementInstance,
    is_outer: bool,
) -> Option<rows::Element<'a>> {
    let element = process.get_element(instance.element)?;
    let flow_id = |flow: FlowIdx| Some(process.get_flow(flow)?.id.as_str());
    let (flow, arrivals) = match &instance.kind {
        Kind::AsyncBefore { arrived_by: flow } | Kind::AsyncAfter { flow } => (*flow, None),
        Kind::Join { arrivals } => (None, Some(arrivals)),
        Kind::ExternalTask | Kind::UserTask | Kind::Timer | Kind::Message => (None, None),
    };
    Some(rows::Element {
        id,
        parent: instance.parent,
        attached_to: instance.attached_to,
        is_outer,
        element: &element.id,
        element_type: type_name(&element.behavior),
        kind: kind_name(&instance.kind),
        flow: match flow {
            Some(flow) => Some(flow_id(flow)?),
            None => None,
        },
        arrivals: match arrivals {
            Some(arrivals) => {
                let ids = arrivals.iter().map(|flow| flow_id(*flow));
                Some(ids.collect::<Option<_>>()?)
            }
            None => None,
        },
    })
}

pub(super) fn element_id(process: &CompiledProcess, idx: ElementIdx) -> Option<&str> {
    Some(process.get_element(idx)?.id.as_str())
}

fn external_task_row<'a>(
    id: Uuid,
    element: &'a str,
    task: &'a ExternalTaskRow,
) -> rows::ExternalTask<'a> {
    let ExternalTaskRow {
        topic,
        priority,
        not_set,
    } = task;
    rows::ExternalTask {
        id,
        element,
        topic,
        priority: *priority,
        not_set: field_names(not_set),
    }
}

fn user_task_row<'a>(id: Uuid, element: &'a str, task: &'a UserTaskRow) -> rows::UserTask<'a> {
    let UserTaskRow {
        name,
        assignee,
        candidate_users,
        candidate_groups,
        due_at,
        follow_up_at,
        priority,
        form,
        not_set,
    } = task;
    let mut row = rows::UserTask {
        id,
        element,
        name: name.as_deref(),
        assignee: assignee.as_deref(),
        candidate_users,
        candidate_groups,
        due_at: *due_at,
        follow_up_at: *follow_up_at,
        priority: *priority,
        not_set: field_names(not_set),
        ..rows::UserTask::default()
    };
    match form {
        None => {}
        Some(Form::Key(key)) => row.form_key = Some(key),
        Some(Form::Ref { id, binding }) => {
            row.form_ref = Some(id);
            row.form_binding = Some(binding_name(binding));
            match binding {
                FormBinding::Latest | FormBinding::Deployment => {}
                FormBinding::Version(version) => row.form_version = Some(*version),
                FormBinding::VersionTag(tag) => row.form_version_tag = Some(tag),
            }
        }
    }
    row
}

fn variable_row<'a>(scope: Uuid, name: &'a str, variable: &Variable) -> rows::Variable<'a> {
    rows::Variable {
        scope,
        name,
        kind: variable.stored().type_tag(),
        value: variable.to_stored(),
        size: number(variable.written(name)),
        json_size: number(variable.json_len()),
    }
}

fn number(size: usize) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

// ---- Names in the rows ----

const ASYNC_BEFORE: &str = "async_before";
const ASYNC_AFTER: &str = "async_after";
const JOIN: &str = "join";
const EXTERNAL_TASK: &str = "external_task";
const USER_TASK: &str = "user_task";
const TIMER: &str = "timer";
const MESSAGE: &str = "message";

fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::AsyncBefore { .. } => ASYNC_BEFORE,
        Kind::AsyncAfter { .. } => ASYNC_AFTER,
        Kind::Join { .. } => JOIN,
        Kind::ExternalTask => EXTERNAL_TASK,
        Kind::UserTask => USER_TASK,
        Kind::Timer => TIMER,
        Kind::Message => MESSAGE,
    }
}

/// The element of BPMN that behaves like this.
pub(super) fn type_name(behavior: &Behavior) -> &'static str {
    match behavior {
        Behavior::StartEvent(_) => "startEvent",
        Behavior::EndEvent(_) => "endEvent",
        Behavior::IntermediateThrowEvent | Behavior::MessageThrowEvent(_) => {
            "intermediateThrowEvent"
        }
        Behavior::IntermediateCatchEvent(_) => "intermediateCatchEvent",
        Behavior::BoundaryEvent(_) => "boundaryEvent",
        Behavior::Gateway(GatewayKind::Exclusive) => "exclusiveGateway",
        Behavior::Gateway(GatewayKind::Parallel) => "parallelGateway",
        Behavior::Gateway(GatewayKind::Inclusive) => "inclusiveGateway",
        Behavior::Gateway(GatewayKind::EventBased) => "eventBasedGateway",
        Behavior::ServiceTask(_) => "serviceTask",
        Behavior::SendTask(_) => "sendTask",
        Behavior::ReceiveTask(_) => "receiveTask",
        Behavior::UserTask(_) => "userTask",
        Behavior::BusinessRuleTask(_) => "businessRuleTask",
        Behavior::ManualTask => "manualTask",
        Behavior::Task => "task",
    }
}

fn binding_name(binding: &FormBinding) -> &'static str {
    match binding {
        FormBinding::Latest => "latest",
        FormBinding::Deployment => "deployment",
        FormBinding::Version(_) => "version",
        FormBinding::VersionTag(_) => "version_tag",
    }
}

fn field_names(fields: &[Field]) -> Vec<&'static str> {
    fields.iter().copied().map(field_name).collect()
}

pub(super) fn field_name(field: Field) -> &'static str {
    match field {
        Field::Topic => "topic",
        Field::Priority => "priority",
        Field::ProcessPriority => "process_priority",
        Field::Assignee => "assignee",
        Field::CandidateUsers => "candidate_users",
        Field::CandidateGroups => "candidate_groups",
        Field::DueDate => "due_date",
        Field::FollowUpDate => "follow_up_date",
        Field::FormKey => "form_key",
        Field::FormRef => "form_ref",
        Field::FormVersion => "form_version",
        Field::Name => "name",
        Field::RetryCycle => "retry_cycle",
        Field::JobPriority => "job_priority",
        Field::ProcessJobPriority => "process_job_priority",
        Field::TimerDate => "timer_date",
        Field::TimerDuration => "timer_duration",
        Field::TimerCycle => "timer_cycle",
        Field::MessageName => "message_name",
    }
}

#[cfg(test)]
mod tests {
    use agata_model::expr::ExprId;
    use agata_model::model::{
        BoundaryEventDef, BoundaryTrigger, BusinessRule, EndResult, ExternalTaskDef,
        RepeatingTimerDef, StartEventDef, TopicOrigin, UserTaskDef,
    };

    use super::*;

    /// Rows with these names exist, so no text here may ever change.
    #[test]
    fn the_names_in_the_rows_stay() {
        let flow = None;
        for (kind, name) in [
            (Kind::AsyncBefore { arrived_by: flow }, "async_before"),
            (Kind::AsyncAfter { flow }, "async_after"),
            (Kind::Join { arrivals: vec![] }, "join"),
            (Kind::ExternalTask, "external_task"),
            (Kind::UserTask, "user_task"),
            (Kind::Timer, "timer"),
            (Kind::Message, "message"),
        ] {
            assert_eq!(kind_name(&kind), name);
        }

        for (field, name) in [
            (Field::Topic, "topic"),
            (Field::Priority, "priority"),
            (Field::ProcessPriority, "process_priority"),
            (Field::Assignee, "assignee"),
            (Field::CandidateUsers, "candidate_users"),
            (Field::CandidateGroups, "candidate_groups"),
            (Field::DueDate, "due_date"),
            (Field::FollowUpDate, "follow_up_date"),
            (Field::FormKey, "form_key"),
            (Field::FormRef, "form_ref"),
            (Field::FormVersion, "form_version"),
            (Field::Name, "name"),
            (Field::RetryCycle, "retry_cycle"),
            (Field::JobPriority, "job_priority"),
            (Field::ProcessJobPriority, "process_job_priority"),
            (Field::TimerDate, "timer_date"),
            (Field::TimerDuration, "timer_duration"),
            (Field::TimerCycle, "timer_cycle"),
        ] {
            assert_eq!(field_names(&[field]), [name]);
        }

        for (binding, name) in [
            (FormBinding::Latest, "latest"),
            (FormBinding::Deployment, "deployment"),
            (FormBinding::Version(1), "version"),
            (FormBinding::VersionTag("v1".into()), "version_tag"),
        ] {
            assert_eq!(binding_name(&binding), name);
        }
    }

    #[test]
    fn the_types_of_elements_stay() {
        let task = ExternalTaskDef {
            topic: ExprId(0),
            origin: TopicOrigin::External,
            priority: None,
        };
        let rule = BusinessRule::External(task.clone());
        let boundary = BoundaryEventDef {
            attached_to: ElementIdx(0),
            interrupts: true,
            trigger: BoundaryTrigger::Timer(RepeatingTimerDef::Date(ExprId(0))),
        };
        for (behavior, name) in [
            (Behavior::StartEvent(StartEventDef::default()), "startEvent"),
            (Behavior::EndEvent(EndResult::None), "endEvent"),
            (Behavior::IntermediateThrowEvent, "intermediateThrowEvent"),
            (Behavior::BoundaryEvent(boundary), "boundaryEvent"),
            (
                Behavior::Gateway(GatewayKind::Exclusive),
                "exclusiveGateway",
            ),
            (Behavior::Gateway(GatewayKind::Parallel), "parallelGateway"),
            (
                Behavior::Gateway(GatewayKind::Inclusive),
                "inclusiveGateway",
            ),
            (
                Behavior::Gateway(GatewayKind::EventBased),
                "eventBasedGateway",
            ),
            (Behavior::ServiceTask(task.clone()), "serviceTask"),
            (Behavior::SendTask(task.clone()), "sendTask"),
            (
                Behavior::MessageThrowEvent(task.clone()),
                "intermediateThrowEvent",
            ),
            (Behavior::EndEvent(EndResult::Message(task)), "endEvent"),
            (Behavior::UserTask(UserTaskDef::default()), "userTask"),
            (Behavior::BusinessRuleTask(rule), "businessRuleTask"),
            (Behavior::ManualTask, "manualTask"),
            (Behavior::Task, "task"),
        ] {
            assert_eq!(type_name(&behavior), name);
        }
    }
}
