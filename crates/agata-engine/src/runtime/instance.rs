//! Loading and storing one process instance (ENG-1).
//!
//! **The names in the rows are kept for as long as instances run**: the kinds of
//! waiting elements, the types of elements, the fields of tasks and the bindings
//! of forms. An earlier or later version reads them, so a name never changes.
//!
//! What is loaded is checked like input: a row that the core cannot have left
//! like this is an error that names it, and never a panic. The messages contain
//! no values.

use std::fmt;

use agata_model::CompiledProcess;
use agata_model::diagnostics::quote;
use agata_model::model::{Behavior, BusinessRule, ElementIdx, FlowIdx, GatewayKind};
use agata_store_pg::StoreError;
use agata_store_pg::instance::{self as rows, LoadedElement, LoadedRow, LoadedVariable};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::core::{
    Changes, Definition, ElementInstance, ExternalTaskRow, Field, Form, FormBinding, InstanceRow,
    InstanceState, Kind, Outcome, RowChange, UserTaskRow, check_joins,
};
use crate::id::new_id;
use crate::variable::{JsonError, Variable};

#[derive(Debug, thiserror::Error)]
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
    #[error("the paths that wait at the join '{}' do not fit its incoming flows", quote(.element))]
    Arrivals { element: String },
    #[error("the element instance {id} is in an unknown scope")]
    ElementScope { id: Uuid },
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
    fn sizes(&self) -> Result<(usize, usize), RuntimeError> {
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
fn loading_memory(size: usize, json_size: usize) -> usize {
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
    connection: &mut PgConnection,
    instance: Uuid,
) -> Result<Option<LockedInstance>, RuntimeError> {
    let row = rows::lock(connection, instance).await?;
    Ok(row.map(|row| LockedInstance { id: instance, row }))
}

/// Loads the state of an instance, as the last command has left it.
///
/// # Errors
///
/// [`RuntimeError::Damaged`] if the rows make no sense for this definition.
pub async fn load(
    connection: &mut PgConnection,
    instance: &LockedInstance,
    definition: &Definition,
) -> Result<InstanceState, RuntimeError> {
    let (_, json_size) = instance.sizes()?;
    let state = read(connection, instance, definition, Some(json_size)).await?;
    check(&state, definition).map_err(|damage| instance.damaged(damage))?;
    Ok(state)
}

/// Loads what [`Command::Cancel`](crate::core::Command::Cancel) needs: only the
/// elements. So neither large nor damaged variables stand in its way, nor
/// elements that do not wait as they should. The state has no variables, and
/// [`store`] deletes them all the same.
///
/// # Errors
///
/// [`RuntimeError::Damaged`] if an element, a flow or a kind is unknown, or
/// nothing waits.
pub async fn load_to_cancel(
    connection: &mut PgConnection,
    instance: &LockedInstance,
    definition: &Definition,
) -> Result<InstanceState, RuntimeError> {
    read(connection, instance, definition, None).await
}

/// Reads the rows. `json_size` is what all variables may take as text; `None`
/// leaves them out, and also the checks that only matter if the instance goes on.
async fn read(
    connection: &mut PgConnection,
    instance: &LockedInstance,
    definition: &Definition,
    json_size: Option<usize>,
) -> Result<InstanceState, RuntimeError> {
    let process = definition.process();
    let mut state = InstanceState::new(instance.id);
    state.business_key.clone_from(&instance.row.business_key);
    let mut json_left = json_size.unwrap_or_default();
    let goes_on = json_size.is_some();
    rows::load(connection, instance.id, goes_on, |row| {
        match row {
            LoadedRow::Element(row) => {
                let id = row.id;
                element(process, row, goes_on).map(|element| {
                    state.elements.insert(id, element);
                })
            }
            LoadedRow::Variable(row) => {
                let key = (row.scope, row.name.clone());
                variable(row, &mut json_left).map(|variable| {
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

fn element(
    process: &CompiledProcess,
    row: LoadedElement,
    goes_on: bool,
) -> Result<ElementInstance, Damage> {
    let id = row.id;
    let flow = |flow: String| match process.flow_by_id.get(&flow) {
        Some(idx) => Ok(*idx),
        None => Err(Damage::UnknownFlow { id, flow }),
    };
    let Some(idx) = process.by_id.get(&row.element).copied() else {
        return Err(Damage::UnknownElement {
            id,
            element: row.element,
        });
    };
    let kind = match row.kind.as_str() {
        ASYNC_BEFORE => Kind::AsyncBefore {
            arrived_by: row.flow.map(flow).transpose()?,
        },
        ASYNC_AFTER => Kind::AsyncAfter {
            flow: row.flow.map(flow).transpose()?,
        },
        JOIN => Kind::Join {
            // Without an entry, `check` finds that the arrivals do not fit.
            arrivals: match row.arrivals.unwrap_or_default().into_iter().collect() {
                Some(arrivals) => {
                    let arrivals: Vec<String> = arrivals;
                    arrivals.into_iter().map(flow).collect::<Result<_, _>>()?
                }
                None => Vec::new(),
            },
        },
        EXTERNAL_TASK => Kind::ExternalTask,
        USER_TASK => Kind::UserTask,
        _ => return Err(Damage::UnknownKind { id, kind: row.kind }),
    };
    let expected = process.get_element(idx).map(|e| type_name(&e.behavior));
    if goes_on && expected != Some(&row.element_type) {
        return Err(Damage::ElementType {
            id,
            element: row.element,
            element_type: row.element_type,
        });
    }
    Ok(ElementInstance {
        element: idx,
        parent: row.parent,
        kind,
    })
}

/// `json_left` is the size of the variables that are still to come.
fn variable(row: LoadedVariable<'_>, json_left: &mut usize) -> Result<Variable, Damage> {
    let json = row.value.ok_or(JsonError::MissingValue);
    *json_left = json_left
        .checked_sub(json.as_ref().map_or(0, |json| json.len()))
        .ok_or(Damage::Size)?;
    json.and_then(|json| Variable::from_stored(&row.kind, json))
        .map_err(|error| Damage::Variable {
            name: row.name,
            error,
        })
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
        // An element is never in itself.
        let scope = instance.parent.unwrap_or(state.id);
        if scope != state.id && (scope == *id || !state.elements.contains_key(&scope)) {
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
                    None => idx == definition.start(),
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
        Kind::ExternalTask => matches!(
            element.behavior,
            Behavior::ServiceTask(_) | Behavior::BusinessRuleTask(BusinessRule::External(_))
        ),
        Kind::UserTask => matches!(element.behavior, Behavior::UserTask(_)),
    }
}

/// Stores what a command has changed. `definition_id` is the row of
/// `definition`. If the instance has ended, all its rows are deleted; if it has
/// started and ended in this command, there is nothing to store.
///
/// # Errors
///
/// [`StoreError::RowsMissing`] if the stored instance is not the one that the
/// command started from. After any error, the transaction must be rolled back.
pub async fn store(
    connection: &mut PgConnection,
    definition_id: Uuid,
    definition: &Definition,
    outcome: &Outcome,
) -> Result<(), RuntimeError> {
    let instance = outcome.state.id;
    let start = match &outcome.changes.instance {
        Some(RowChange::Delete) => return Ok(rows::delete(connection, instance).await?),
        None if !outcome.state.is_running() => return Ok(()),
        None => None,
        Some(RowChange::Insert(row)) => Some(row),
        Some(RowChange::Update(_)) => return Err(RuntimeError::UnexpectedChange(instance)),
    };
    let write = changed_rows(definition_id, definition.process(), outcome, start)
        .ok_or(RuntimeError::UnexpectedChange(instance))?;
    Ok(rows::write(connection, &write).await?)
}

/// `None` if the changes do not fit together.
fn changed_rows<'a>(
    definition: Uuid,
    process: &'a CompiledProcess,
    outcome: &'a Outcome,
    start: Option<&'a InstanceRow>,
) -> Option<rows::Write<'a>> {
    let Outcome { state, changes, .. } = outcome;
    // Every field, so that none can be forgotten.
    let Changes {
        instance: _,
        elements,
        external_tasks,
        user_tasks,
        variables,
    } = changes;
    let json_sizes = state.variables.values().map(Variable::json_len);
    let mut write = rows::Write {
        instance: state.id,
        is_new: start.is_some(),
        definition,
        definition_key: &process.key,
        business_key: state.business_key.as_deref(),
        start_user: start.and_then(|row| row.start_user.as_deref()),
        stuck: outcome.stuck.is_some(),
        variables_size: number(state.variables_size()),
        variables_json_size: number(json_sizes.fold(0, usize::saturating_add)),
        at: outcome.at,
        new_elements: Vec::new(),
        changed_elements: Vec::new(),
        deleted_elements: Vec::new(),
        new_external_tasks: Vec::new(),
        deleted_external_tasks: Vec::new(),
        new_user_tasks: Vec::new(),
        deleted_user_tasks: Vec::new(),
        new_variables: Vec::new(),
        changed_variables: Vec::new(),
        deleted_variables: Vec::new(),
    };
    for (id, change) in elements {
        match change {
            RowChange::Insert(row) => write.new_elements.push(element_row(process, *id, row)?),
            RowChange::Update(row) => write.changed_elements.push(element_row(process, *id, row)?),
            RowChange::Delete => write.deleted_elements.push(*id),
        }
    }
    // The core only creates and deletes tasks.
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
) -> Option<rows::Element<'a>> {
    let element = process.get_element(instance.element)?;
    let flow_id = |flow: FlowIdx| Some(process.get_flow(flow)?.id.as_str());
    let (flow, arrivals) = match &instance.kind {
        Kind::AsyncBefore { arrived_by: flow } | Kind::AsyncAfter { flow } => (*flow, None),
        Kind::Join { arrivals } => (None, Some(arrivals)),
        Kind::ExternalTask | Kind::UserTask => (None, None),
    };
    Some(rows::Element {
        id,
        parent: instance.parent,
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

fn element_id(process: &CompiledProcess, idx: ElementIdx) -> Option<&str> {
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
            row.form_binding = Some(match binding {
                FormBinding::Latest => "latest",
                FormBinding::Deployment => "deployment",
                FormBinding::Version(version) => {
                    row.form_version = Some(*version);
                    "version"
                }
                FormBinding::VersionTag(tag) => {
                    row.form_version_tag = Some(tag);
                    "version_tag"
                }
            });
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

fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::AsyncBefore { .. } => ASYNC_BEFORE,
        Kind::AsyncAfter { .. } => ASYNC_AFTER,
        Kind::Join { .. } => JOIN,
        Kind::ExternalTask => EXTERNAL_TASK,
        Kind::UserTask => USER_TASK,
    }
}

/// The element of BPMN that behaves like this. A send task is a `serviceTask`,
/// as the compiled process does not tell them apart.
fn type_name(behavior: &Behavior) -> &'static str {
    match behavior {
        Behavior::StartEvent(_) => "startEvent",
        Behavior::EndEvent(_) => "endEvent",
        Behavior::IntermediateThrowEvent => "intermediateThrowEvent",
        Behavior::Gateway(GatewayKind::Exclusive) => "exclusiveGateway",
        Behavior::Gateway(GatewayKind::Parallel) => "parallelGateway",
        Behavior::Gateway(GatewayKind::Inclusive) => "inclusiveGateway",
        Behavior::Gateway(GatewayKind::EventBased) => "eventBasedGateway",
        Behavior::ServiceTask(_) => "serviceTask",
        Behavior::UserTask(_) => "userTask",
        Behavior::BusinessRuleTask(_) => "businessRuleTask",
        Behavior::ManualTask => "manualTask",
        Behavior::Task => "task",
    }
}

fn field_names(fields: &[Field]) -> Vec<&'static str> {
    let name = |field: &Field| match field {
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
    };
    fields.iter().map(name).collect()
}
