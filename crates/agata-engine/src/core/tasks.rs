//! External tasks and user tasks (ENG-5): creating them with their fields, and
//! completing them.
//!
//! The state only knows that an element waits, and for what. No command reads a
//! field of a task again, so the fields are only in the rows of [`Changes`] and
//! in the history.
//!
//! [`Changes`]: super::Changes

use std::collections::BTreeMap;
use std::fmt;

use agata_feel::{Variables, Warning, WarningKind};
use agata_model::expr::ExprId;
use agata_model::model::{Binding, ElementIdx, ExternalTaskDef, FormDef, TimerDef, UserTaskDef};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

use super::changes::{HistoryEvent, RowChange};
use super::execute::{Cause, Run, warnings_size};
use super::state::{ElementInstance, Kind, Visible, hidden};
use crate::expr::{CompiledExpressions, Evaluation, ExprError, Typed};
use crate::retry::RetryCycle;
use crate::variable::{MIN_WRITTEN, Variable};

/// The priority of an external task if neither it nor its process has one, as in
/// Camunda 7.
const EXTERNAL_TASK_PRIORITY: i32 = 0;
/// The priority of a job if neither its element nor its process has one, as in Camunda 7.
pub(crate) const JOB_PRIORITY: i32 = 0;
/// A timer right after a timer waits at least so long, as in cycles (ADR-0077).
const TIMER_PAUSE: SignedDuration = SignedDuration::from_secs(1);
/// The priority of a user task without one (`Task.PRIORITY_NORMAL` of Camunda 7).
const USER_TASK_PRIORITY: i32 = 50;

/// The names of all tasks of a command may write this part of
/// [`max_written`](super::CommandLimits::max_written), in addition to it (ADR-0073).
const NAMES_PART: usize = 16;

/// A new external task. Its key is the ID of the element instance, and it was
/// created at [`Outcome::at`](super::Outcome::at).
///
/// `Debug` does not show the topic: it can come from a variable.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalTaskRow {
    pub topic: String,
    pub priority: i32,
    /// The fields that the model has, but whose expressions gave no value, in
    /// the order of their evaluation (ADR-0061).
    pub not_set: Vec<Field>,
}

impl fmt::Debug for ExternalTaskRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalTaskRow")
            .field("topic", &"hidden")
            .field("priority", &self.priority)
            .field("not_set", &self.not_set)
            .finish()
    }
}

/// A new user task, with the same key and time as an [`ExternalTaskRow`].
///
/// `Debug` does not show the people, which are personal data, nor the name, which can
/// come from variables.
#[derive(Clone, PartialEq, Eq)]
pub struct UserTaskRow {
    /// The value of a name with an expression (ADR-0073). `None` if the name of the
    /// model applies: it has no expression, or it has failed. Also `None` if
    /// `not_set` has [`Field::Name`]; then the task has no name.
    pub name: Option<String>,
    pub assignee: Option<String>,
    pub candidate_users: Vec<String>,
    pub candidate_groups: Vec<String>,
    pub due_at: Option<Timestamp>,
    pub follow_up_at: Option<Timestamp>,
    pub priority: i32,
    pub form: Option<Form>,
    /// As for an [`ExternalTaskRow`], and also candidates that are an empty list.
    pub not_set: Vec<Field>,
}

impl fmt::Debug for UserTaskRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserTaskRow")
            .field("name", &hidden(self.name.as_ref()))
            .field("assignee", &hidden(self.assignee.as_ref()))
            .field("candidate_users", &self.candidate_users.len())
            .field("candidate_groups", &self.candidate_groups.len())
            .field("due_at", &self.due_at)
            .field("follow_up_at", &self.follow_up_at)
            .field("priority", &self.priority)
            .field("form", &self.form)
            .field("not_set", &self.not_set)
            .finish()
    }
}

/// The cycle of a timer that fires again and again (ADR-0077 point 4).
///
/// `Debug` does not show the text: it can come from a variable.
#[derive(Clone, PartialEq, Eq)]
pub struct Repeat {
    pub cycle: String,
    /// The time from which it counts.
    pub from: Timestamp,
}

impl fmt::Debug for Repeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Repeat")
            .field("cycle", &"hidden")
            .field("from", &self.from)
            .finish()
    }
}

/// What the job of a cycle hands on to the next one. No state has it, so it comes with
/// [`Command::FireTimer`](super::Command::FireTimer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueCycle {
    pub repeat: Repeat,
    /// The time that is due.
    pub planned_at: Timestamp,
    pub retry_cycle: RetryCycle,
    pub priority: i32,
}

/// What a job does when it is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    /// Goes on behind an async boundary, at once.
    Async,
    /// Fires a timer. `at` can be in the past. The job is due then, but not before `pause`
    /// is over, counted from now (ADR-0077).
    Timer {
        at: Timestamp,
        pause: SignedDuration,
        /// Only at a boundary event that does not end its activity.
        repeat: Option<Repeat>,
    },
}

/// A new job. Its key is the ID of the async boundary or of the element that waits
/// (ADR-0066).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub kind: JobKind,
    /// [`CommandLimits::default_retry_cycle`](super::CommandLimits) if the model has
    /// none, or if it is `null`.
    pub retry_cycle: RetryCycle,
    /// A higher one runs first. That of the element, else that of the process, else 0
    /// (ADR-0075).
    pub priority: i32,
}

/// The form of a user task. Whether it exists is not checked.
///
/// `Debug` shows only the variants: the texts can come from variables.
#[derive(Clone, PartialEq, Eq)]
pub enum Form {
    /// `camunda:formKey`
    Key(String),
    /// `camunda:formRef`
    Ref { id: String, binding: FormBinding },
}

impl fmt::Debug for Form {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(_) => f.write_str("Key"),
            Self::Ref { binding, .. } => write!(f, "Ref({binding:?})"),
        }
    }
}

/// Which version of a form a user task shows. `Debug` shows only the variant.
#[derive(Clone, PartialEq, Eq)]
pub enum FormBinding {
    Latest,
    /// The one that was deployed together with the process.
    Deployment,
    /// From 1 on.
    Version(i32),
    VersionTag(String),
}

impl fmt::Debug for FormBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Latest => "Latest",
            Self::Deployment => "Deployment",
            Self::Version(_) => "Version",
            Self::VersionTag(_) => "VersionTag",
        })
    }
}

/// A field of a task or job that is evaluated when the task or job is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Field {
    Topic,
    /// Of an external task or a user task.
    Priority,
    /// The priority of an external task that comes from the process.
    ProcessPriority,
    Assignee,
    CandidateUsers,
    CandidateGroups,
    DueDate,
    FollowUpDate,
    FormKey,
    FormRef,
    FormVersion,
    /// Of a user task.
    Name,
    /// Of a job.
    RetryCycle,
    /// Of a job.
    JobPriority,
    /// The priority of a job that comes from the process.
    ProcessJobPriority,
    /// When a timer fires, from `timeDate`.
    TimerDate,
    /// The same, from `timeDuration`.
    TimerDuration,
    /// The same, from `timeCycle`.
    TimerCycle,
    /// The name of the message that an element waits for.
    MessageName,
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Topic => "topic",
            Self::Priority => "priority",
            Self::ProcessPriority => "priority of the process",
            Self::Assignee => "assignee",
            Self::CandidateUsers => "candidate users",
            Self::CandidateGroups => "candidate groups",
            Self::DueDate => "due date",
            Self::FollowUpDate => "follow-up date",
            Self::FormKey => "form key",
            Self::FormRef => "form reference",
            Self::FormVersion => "form version",
            Self::Name => "name",
            Self::RetryCycle => "retry cycle",
            Self::JobPriority => "job priority",
            Self::ProcessJobPriority => "job priority of the process",
            Self::TimerDate => "date of the timer",
            Self::TimerDuration => "duration of the timer",
            Self::TimerCycle => "cycle of the timer",
            Self::MessageName => "name of the message",
        })
    }
}

/// A function of [`CompiledExpressions`] for one type of field.
type Evaluate<T> = fn(
    &CompiledExpressions,
    ExprId,
    &dyn Variables,
    &mut Evaluation<'_>,
) -> Result<Typed<T>, ExprError>;

/// A task or job whose fields are being evaluated.
pub(super) struct Task<'s> {
    /// The instance of the element, or the boundary.
    id: Uuid,
    element: ElementIdx,
    scopes: &'s [Uuid],
    /// Of the row.
    not_set: Vec<Field>,
}

impl<'s> Task<'s> {
    pub(super) fn new(id: Uuid, element: ElementIdx, scopes: &'s [Uuid]) -> Self {
        let not_set = Vec::new();
        Self {
            id,
            element,
            scopes,
            not_set,
        }
    }
}

impl Run<'_> {
    /// The order of the fields is that of `ExternalTaskActivityBehavior` of
    /// Camunda 7.24.0. The priority of the process is evaluated only if the task
    /// has none (ADR-0062).
    pub(super) fn create_external_task(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        def: &ExternalTaskDef,
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        self.wait(idx, id, Kind::ExternalTask)?;
        self.charge_task()?;
        let task = &mut Task::new(id, idx, scopes);
        let evaluate = CompiledExpressions::priority;
        let mut priority = self.optional(task, Field::Priority, def.priority, evaluate)?;
        if priority.is_none() {
            let of_process = self.definition.process().task_priority;
            priority = self.optional(task, Field::ProcessPriority, of_process, evaluate)?;
        }
        let topic = self.identifier(task, Field::Topic, def.topic)?;
        let row = ExternalTaskRow {
            topic,
            priority: priority.unwrap_or(EXTERNAL_TASK_PRIORITY),
            not_set: std::mem::take(&mut task.not_set),
        };
        RowChange::Insert(row.clone()).add_to(&mut self.changes.external_tasks, id);
        self.record_charged(HistoryEvent::ExternalTaskCreated { id, task: row });
        Ok(())
    }

    /// The order of the fields is that of `TaskDecorator` of Camunda 7.24.0. The
    /// form comes last: Camunda 7 evaluates it only when somebody reads the task
    /// (`TaskEntity.initializeFormKey`), but here it is stored.
    pub(super) fn create_user_task(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        def: &UserTaskDef,
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        self.wait(idx, id, Kind::UserTask)?;
        self.charge_task()?;
        let task = &mut Task::new(id, idx, scopes);
        let name = self.name(task, def.name);
        let date = CompiledExpressions::timestamp;
        let due_at = self.optional(task, Field::DueDate, def.due_date, date)?;
        let follow_up_at = self.optional(task, Field::FollowUpDate, def.follow_up_date, date)?;
        let priority = CompiledExpressions::priority;
        let priority = self.optional(task, Field::Priority, def.priority, priority)?;
        let assignee = self.optional_identifier(task, Field::Assignee, def.assignee)?;
        let row = UserTaskRow {
            name,
            assignee,
            candidate_users: self.candidates(task, Field::CandidateUsers, &def.candidate_users)?,
            candidate_groups: self.candidates(
                task,
                Field::CandidateGroups,
                &def.candidate_groups,
            )?,
            due_at,
            follow_up_at,
            priority: priority.unwrap_or(USER_TASK_PRIORITY),
            form: match &def.form {
                Some(form) => self.form(task, form)?,
                None => None,
            },
            not_set: std::mem::take(&mut task.not_set),
        };
        RowChange::Insert(row.clone()).add_to(&mut self.changes.user_tasks, id);
        self.record_charged(HistoryEvent::UserTaskCreated { id, task: row });
        Ok(())
    }

    /// Creates the job of the async boundary `id`. Its priority and its retry cycle are
    /// those of the element, before and after it. They see only the variables of the
    /// instance: the element has not started yet, or has ended with its local variables.
    pub(super) fn create_async_job(&mut self, idx: ElementIdx, id: Uuid) -> Result<(), Cause> {
        let scopes = [self.state.id];
        self.create_job(&mut Task::new(id, idx, &scopes), JobKind::Async)
    }

    /// Lets the element instance `id` wait for its timer. When it fires is computed once,
    /// now. It and the settings of the job see the inputs of the element. Right after
    /// another timer, it waits at least as long as a cycle does (ADR-0077).
    pub(super) fn create_timer(
        &mut self,
        idx: ElementIdx,
        id: Uuid,
        timer: &TimerDef,
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        self.wait(idx, id, Kind::Timer)?;
        let task = &mut Task::new(id, idx, scopes);
        let field = match timer {
            TimerDef::Date(_) => Field::TimerDate,
            TimerDef::Duration(_) => Field::TimerDuration,
        };
        let at = self.field(task, field, |expressions, visible, evaluation| {
            expressions.timer(timer, visible, evaluation)
        })?;
        let (pause, repeat) = (self.timer_pause(), None);
        self.create_job(task, JobKind::Timer { at, pause, repeat })
    }

    /// How long a new timer waits at least.
    pub(super) fn timer_pause(&self) -> SignedDuration {
        if self.fires_timer {
            TIMER_PAUSE
        } else {
            SignedDuration::ZERO
        }
    }

    pub(super) fn add_job(&mut self, id: Uuid, row: JobRow) {
        RowChange::Insert(row).add_to(&mut self.changes.jobs, id);
    }

    /// The priority of the process is evaluated only if the element has none (ADR-0075).
    pub(super) fn create_job(&mut self, task: &mut Task<'_>, kind: JobKind) -> Result<(), Cause> {
        self.charge(match &kind {
            JobKind::Timer {
                repeat: Some(repeat),
                ..
            } => repeat.cycle.len(),
            JobKind::Timer { .. } | JobKind::Async => 0,
        })?;
        let process = self.definition.process();
        let element = process.element(task.element);
        let (cycle, own, of_process) = (
            element.retry_time_cycle,
            element.job_priority,
            process.job_priority,
        );
        let evaluate = CompiledExpressions::priority;
        let mut priority = self.optional(task, Field::JobPriority, own, evaluate)?;
        if priority.is_none() {
            priority = self.optional(task, Field::ProcessJobPriority, of_process, evaluate)?;
        }
        let evaluate = CompiledExpressions::retry_cycle;
        let retry_cycle = self.optional(task, Field::RetryCycle, cycle, evaluate)?;
        let retry_cycle = match retry_cycle {
            Some(cycle) => {
                self.charge(cycle.as_str().len())?;
                cycle
            }
            None => {
                let cycle = &self.ctx.limits.default_retry_cycle;
                // The job stores the text, and that of a setting can be long.
                if cycle.as_str().len() > MIN_WRITTEN {
                    self.charge(cycle.as_str().len())?;
                }
                cycle.clone()
            }
        };
        let row = JobRow {
            kind,
            retry_cycle,
            priority: priority.unwrap_or(JOB_PRIORITY),
        };
        self.add_job(task.id, row);
        Ok(())
    }

    /// Goes on behind the timer `id`. `due` is the cycle of its job, if it has one.
    pub(super) fn fire_timer(&mut self, id: Uuid, due: Option<DueCycle>) -> Result<(), Cause> {
        self.fires_timer = true;
        let (idx, Kind::Timer) = self.waiting(id)? else {
            return Err(Cause::WrongKind {
                expected: "a timer",
            });
        };
        let activity = self.state.elements.get(&id).and_then(|e| e.attached_to);
        match activity {
            Some(activity) => self.fire_timer_event(idx, id, activity, due),
            None => self.leave(idx, id),
        }
    }

    /// Sets the result of a task and leaves it. The result comes before the
    /// local variables, as in Camunda 7.24.0
    /// (`ExternalTaskEntity.ensureVariablesSet`), so it never changes one of them.
    pub(super) fn complete(
        &mut self,
        id: Uuid,
        kind: &Kind,
        variables: BTreeMap<String, Variable>,
        local_variables: BTreeMap<String, Variable>,
    ) -> Result<(), Cause> {
        let (idx, found) = self.waiting(id)?;
        if found != kind {
            let expected = match kind {
                Kind::ExternalTask => "an external task",
                _ => "a user task",
            };
            return Err(Cause::WrongKind { expected });
        }
        let scopes = self.scopes(self.definition.process().element(idx), id);
        for (name, value) in variables {
            self.set_variable(&scopes, name, value)?;
        }
        for (name, value) in local_variables {
            self.set_local(id, name, value)?;
        }
        self.leave(idx, id)
    }

    /// The element that waits with the ID `id`, and for what. From now on, an error
    /// names it, and what starts is in its scope.
    pub(super) fn waiting(&mut self, id: Uuid) -> Result<(ElementIdx, &Kind), Cause> {
        let process = self.definition.process();
        match self.state.elements.get(&id) {
            // The state can be one of another process.
            Some(instance) if process.get_element(instance.element).is_some() => {
                self.current = Some(instance.element);
                self.scope = instance.parent;
                Ok((instance.element, &instance.kind))
            }
            _ => Err(Cause::NoSuchElementInstance(id)),
        }
    }

    /// Finds room for one more path that waits.
    pub(super) fn add_waiting_path(&mut self) -> Result<(), Cause> {
        let max = self.ctx.limits.max_waiting;
        if self.waiting >= max {
            return Err(Cause::TooManyWaiting { max });
        }
        self.waiting += 1;
        Ok(())
    }

    /// Adds a waiting element with one path, if there is room for one more.
    pub(super) fn wait(&mut self, element: ElementIdx, id: Uuid, kind: Kind) -> Result<(), Cause> {
        self.wait_attached(element, id, kind, None)
    }

    /// [`wait`](Self::wait) for an event that is attached to an activity.
    pub(super) fn wait_attached(
        &mut self,
        element: ElementIdx,
        id: Uuid,
        kind: Kind,
        attached_to: Option<Uuid>,
    ) -> Result<(), Cause> {
        self.add_waiting_path()?;
        self.charge(self.arrivals_len(&kind))?;
        let instance = ElementInstance {
            element,
            parent: self.scope,
            attached_to,
            kind,
        };
        self.state.elements.insert(id, instance.clone());
        RowChange::Insert(instance).add_to(&mut self.changes.elements, id);
        Ok(())
    }

    /// Removes the row of the element instance `id` and of its task, job or subscription, if
    /// it waits.
    pub(super) fn remove_waiting(&mut self, id: Uuid) {
        let Some(instance) = self.state.elements.remove(&id) else {
            return;
        };
        self.waiting = self.waiting.saturating_sub(instance.paths());
        RowChange::Delete.add_to(&mut self.changes.elements, id);
        match instance.kind {
            Kind::ExternalTask => RowChange::Delete.add_to(&mut self.changes.external_tasks, id),
            Kind::UserTask => RowChange::Delete.add_to(&mut self.changes.user_tasks, id),
            Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } | Kind::Timer => {
                RowChange::Delete.add_to(&mut self.changes.jobs, id);
            }
            Kind::Message => RowChange::Delete.add_to(&mut self.changes.subscriptions, id),
            Kind::Join { .. } => {}
        }
    }

    /// Counts the row of a task and its event, without their texts.
    fn charge_task(&mut self) -> Result<(), Cause> {
        self.charge(0)?;
        self.charge(0)
    }

    /// Counts a text of a task, for its row and for its event.
    fn charge_text(&mut self, text: &str) -> Result<(), Cause> {
        self.charge(text.len().max(MIN_WRITTEN).saturating_mul(2))
    }

    /// The value of a field. Its warnings go to the history (ADR-0036 point 4).
    pub(super) fn field<T>(
        &mut self,
        task: &Task<'_>,
        field: Field,
        evaluate: impl FnOnce(
            &CompiledExpressions,
            &Visible<'_>,
            &mut Evaluation<'_>,
        ) -> Result<Typed<T>, ExprError>,
    ) -> Result<T, Cause> {
        let Typed {
            value,
            mut warnings,
        } = evaluate(
            self.definition.expressions(),
            &self.state.visible(task.scopes),
            &mut self.evaluation,
        )
        .map_err(|error| Cause::Field { field, error })?;
        if !warnings.is_empty() {
            warnings.shrink_to_fit();
            let size = warnings_size(&warnings);
            let (id, element) = (task.id, task.element);
            self.record(
                size,
                HistoryEvent::FieldWarnings {
                    id,
                    element,
                    field,
                    warnings,
                },
            )?;
        }
        Ok(value)
    }

    /// A field with one expression.
    fn single<T>(
        &mut self,
        task: &Task<'_>,
        field: Field,
        expression: ExprId,
        evaluate: Evaluate<T>,
    ) -> Result<T, Cause> {
        self.field(task, field, |expressions, visible, evaluation| {
            evaluate(expressions, expression, visible, evaluation)
        })
    }

    fn identifier(
        &mut self,
        task: &Task<'_>,
        field: Field,
        expression: ExprId,
    ) -> Result<String, Cause> {
        let text = self.single(task, field, expression, CompiledExpressions::identifier)?;
        self.charge_text(&text)?;
        Ok(text)
    }

    /// A field that may be missing. If the model has it, but it is `null`, the
    /// history and the row say so (ADR-0061).
    fn optional<T>(
        &mut self,
        task: &mut Task<'_>,
        field: Field,
        expression: Option<ExprId>,
        evaluate: Evaluate<Option<T>>,
    ) -> Result<Option<T>, Cause> {
        let Some(expression) = expression else {
            return Ok(None);
        };
        let value = self.single(task, field, expression, evaluate)?;
        if value.is_none() {
            self.not_set(task, field)?;
        }
        Ok(value)
    }

    fn not_set(&mut self, task: &mut Task<'_>, field: Field) -> Result<(), Cause> {
        let (id, element) = (task.id, task.element);
        self.record(0, HistoryEvent::FieldNotSet { id, element, field })?;
        task.not_set.push(field);
        Ok(())
    }

    fn optional_identifier(
        &mut self,
        task: &mut Task<'_>,
        field: Field,
        expression: Option<ExprId>,
    ) -> Result<Option<String>, Cause> {
        let evaluate = CompiledExpressions::optional_identifier;
        let text = self.optional(task, field, expression, evaluate)?;
        if let Some(text) = &text {
            self.charge_text(text)?;
        }
        Ok(text)
    }

    /// The name of a user task (ADR-0073). It never ends the command: if it has no
    /// result, the name of the model applies, and the history has the reason.
    fn name(&mut self, task: &mut Task<'_>, expression: Option<ExprId>) -> Option<String> {
        let expression = expression?;
        let result = self.definition.expressions().name(
            expression,
            &self.state.visible(task.scopes),
            &mut self.evaluation,
        );
        let (result, mut warnings) = match result {
            Ok(Typed { value, warnings }) => (Ok(value), warnings),
            Err(error) => (Err(error.to_string()), error.warnings().to_vec()),
        };
        let size = |name: &String| name.len().max(MIN_WRITTEN).saturating_mul(2);
        let result = result.and_then(|name| match name {
            Some(name) if !self.charge_name(size(&name)) => {
                Err("the names of the command are too long together".to_owned())
            }
            name => Ok(name),
        });
        if !warnings.is_empty() && !self.charge_name(warnings_size(&warnings)) {
            warnings.clear();
        }
        let (id, element, field) = (task.id, task.element, Field::Name);
        // These steps count nowhere. There is at most one of each for a task, and they
        // are short.
        let (name, is_set) = match result {
            Ok(name) => {
                let is_set = name.is_some();
                (name, is_set)
            }
            Err(problem) => {
                let problem = Warning {
                    kind: WarningKind::NoResult,
                    span: 0..0,
                    message: format!("the task has the name of the model: {problem}"),
                };
                warnings.insert(0, problem);
                (None, true)
            }
        };
        if !warnings.is_empty() {
            warnings.shrink_to_fit();
            self.record_charged(HistoryEvent::FieldWarnings {
                id,
                element,
                field,
                warnings,
            });
        }
        if !is_set {
            self.record_charged(HistoryEvent::FieldNotSet { id, element, field });
            task.not_set.push(field);
        }
        name
    }

    /// Takes room for what a name writes, if there is any. Names have their own, so that
    /// they take nothing from what the process needs.
    fn charge_name(&mut self, size: usize) -> bool {
        let written = self.names_written.saturating_add(size);
        let fits = written <= self.ctx.limits.max_written / NAMES_PART;
        if fits {
            self.names_written = written;
        }
        fits
    }

    /// The candidates of one field. They are limited together
    /// ([`CompiledExpressions::identifier_list`]), and count before the next
    /// field is evaluated.
    fn candidates(
        &mut self,
        task: &mut Task<'_>,
        field: Field,
        ids: &[ExprId],
    ) -> Result<Vec<String>, Cause> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut names = self.field(task, field, |expressions, visible, evaluation| {
            expressions.identifier_list(ids, visible, evaluation)
        })?;
        if names.is_empty() {
            self.not_set(task, field)?;
        }
        for name in &names {
            self.charge_text(name)?;
        }
        names.shrink_to_fit();
        Ok(names)
    }

    /// `None` if the key or the reference is `null`. The version of a reference
    /// is not evaluated then, as in Camunda 7.
    fn form(&mut self, task: &mut Task<'_>, form: &FormDef) -> Result<Option<Form>, Cause> {
        let (form_id, binding) = match form {
            FormDef::Key(key) => {
                let key = self.optional_identifier(task, Field::FormKey, Some(*key))?;
                return Ok(key.map(Form::Key));
            }
            FormDef::Ref { form_id, binding } => (form_id, binding),
        };
        let Some(id) = self.optional_identifier(task, Field::FormRef, Some(*form_id))? else {
            return Ok(None);
        };
        let version = Field::FormVersion;
        let binding = match binding {
            Binding::Latest => FormBinding::Latest,
            Binding::Deployment => FormBinding::Deployment,
            Binding::Version(expression) => FormBinding::Version(self.single(
                task,
                version,
                *expression,
                CompiledExpressions::version,
            )?),
            Binding::VersionTag(tag) => {
                FormBinding::VersionTag(self.identifier(task, version, *tag)?)
            }
        };
        Ok(Some(Form::Ref { id, binding }))
    }
}
