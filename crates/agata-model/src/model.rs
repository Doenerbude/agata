//! Compiled process model (ADR-0022).
//!
//! The JSON of these types is stored for years (ADR-0063): the names of fields
//! and variants are the format. A new field needs a default that is left out, and
//! a definition that uses anything new needs a higher format. See
//! `agata_engine::core::Definition::encode`, which stores the whole process.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::expr::{ExprId, Expression};

/// Index into [`CompiledProcess::elements`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ElementIdx(pub u32);

/// Index into the flows of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FlowIdx(pub u32);

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_true(value: &bool) -> bool {
    *value
}

/// A validated, self-contained executable process.
///
/// Its own JSON is only for tests and for showing it. It cannot be read, because
/// that needs the checks of `agata_engine::core::Definition::decode`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompiledProcess {
    /// The BPMN process `id`.
    pub key: String,
    pub name: Option<String>,
    pub version_tag: Option<String>,
    pub history_ttl_days: Option<u32>,
    pub startable_in_tasklist: bool,
    /// `camunda:taskPriority`: that of external tasks without one (ADR-0062).
    pub task_priority: Option<ExprId>,
    /// `camunda:jobPriority`: that of jobs whose element has none (ADR-0075).
    pub job_priority: Option<ExprId>,
    pub elements: Vec<Element>,
    /// Sequence flows in document order.
    pub flows: Vec<SequenceFlow>,
    /// Every expression of the process (ADR-0023); see [`ExprId`].
    pub expressions: Vec<Expression>,
    /// Elements that are not nested in another element, in document order.
    pub root: Vec<ElementIdx>,
    pub by_id: BTreeMap<String, ElementIdx>,
    pub flow_by_id: BTreeMap<String, FlowIdx>,
    /// 1-based line of the `<process>` start tag.
    pub line: u32,
}

impl CompiledProcess {
    /// The element at `idx`, or `None` if `idx` is out of range.
    pub fn get_element(&self, idx: ElementIdx) -> Option<&Element> {
        self.elements.get(idx.0 as usize)
    }

    /// The flow at `idx`, or `None` if `idx` is out of range.
    pub fn get_flow(&self, idx: FlowIdx) -> Option<&SequenceFlow> {
        self.flows.get(idx.0 as usize)
    }

    /// The expression with `id`, or `None` if `id` is out of range.
    pub fn get_expression(&self, id: ExprId) -> Option<&Expression> {
        self.expressions.get(id.0 as usize)
    }

    /// The element at `idx`. Panics if `idx` is not from this process.
    pub fn element(&self, idx: ElementIdx) -> &Element {
        &self.elements[idx.0 as usize]
    }

    /// The flow at `idx`. Panics if `idx` is not from this process.
    pub fn flow(&self, idx: FlowIdx) -> &SequenceFlow {
        &self.flows[idx.0 as usize]
    }

    /// The expression with `id`. Panics if `id` is not from this process.
    pub fn expression(&self, id: ExprId) -> &Expression {
        &self.expressions[id.0 as usize]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Element {
    pub id: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub parent: Option<ElementIdx>,
    pub behavior: Behavior,
    /// In `sequenceFlow` document order, not in `<outgoing>` order. Not stored:
    /// both lists follow from the flows.
    #[serde(skip)]
    pub incoming: Vec<FlowIdx>,
    #[serde(skip)]
    pub outgoing: Vec<FlowIdx>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub default_flow: Option<FlowIdx>,
    #[serde(rename = "async", default, skip_serializing_if = "is_default")]
    pub asynchrony: Async,
    /// `camunda:failedJobRetryTimeCycle` (a value field).
    #[serde(default, skip_serializing_if = "is_default")]
    pub retry_time_cycle: Option<ExprId>,
    /// `camunda:jobPriority` (a value field, ADR-0075).
    #[serde(default, skip_serializing_if = "is_default")]
    pub job_priority: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub io: IoMapping,
    /// `camunda:properties` in document order.
    #[serde(default, skip_serializing_if = "is_default")]
    pub properties: Vec<(String, String)>,
    /// Byte offset of the start tag in the source.
    pub offset: u32,
    /// 1-based line of the start tag.
    pub line: u32,
}

/// Async continuations (`camunda:asyncBefore`, `asyncAfter`, `exclusive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Async {
    #[serde(skip_serializing_if = "is_default")]
    pub before: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub after: bool,
    /// Defaults to true, as in Camunda 7.
    #[serde(skip_serializing_if = "is_true")]
    pub exclusive: bool,
}

impl Default for Async {
    fn default() -> Self {
        Self {
            before: false,
            after: false,
            exclusive: true,
        }
    }
}

/// `camunda:inputOutput`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IoMapping {
    #[serde(default, skip_serializing_if = "is_default")]
    pub inputs: Vec<IoParam>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub outputs: Vec<IoParam>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IoParam {
    /// The target variable; literal only, never an expression.
    pub name: String,
    pub value: MappingValue,
}

/// The value of an I/O parameter: text, `camunda:list` or `camunda:map`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MappingValue {
    /// An empty parameter or item.
    Null,
    Expr(ExprId),
    List(Vec<MappingValue>),
    /// Entries in document order.
    Map(Vec<(MapKey, MappingValue)>),
}

/// The key of a `camunda:entry`. Neither form is trimmed, as in Camunda 7.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MapKey {
    /// Checked by the parser: not blank, limited, no unsafe characters.
    Literal(String),
    /// The result is unknown here; the engine checks it.
    Expr(ExprId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Behavior {
    StartEvent(StartEventDef),
    EndEvent(EndResult),
    /// A none intermediate throw event: passes through (owner decision Q1).
    IntermediateThrowEvent,
    IntermediateCatchEvent(CatchEvent),
    BoundaryEvent(BoundaryEventDef),
    Gateway(GatewayKind),
    /// An external task; Java delegates map here too (ADR-0025).
    ServiceTask(ExternalTaskDef),
    /// An external task, as a service task (`BpmnParse.parseSendTask`).
    SendTask(ExternalTaskDef),
    /// A message throw event with an implementation; without one, it is an
    /// [`Behavior::IntermediateThrowEvent`].
    MessageThrowEvent(ExternalTaskDef),
    /// Waits for a message, as a message catch event does.
    ReceiveTask(MessageDef),
    UserTask(UserTaskDef),
    BusinessRuleTask(BusinessRule),
    ManualTask,
    Task,
}

impl Behavior {
    /// The timer of an element that waits for one, except for a boundary event.
    pub fn timer(&self) -> Option<&TimerDef> {
        match self {
            Self::IntermediateCatchEvent(CatchEvent::Timer(timer)) => Some(timer),
            _ => None,
        }
    }

    /// The timer that starts the process.
    pub fn start_timer(&self) -> Option<&RepeatingTimerDef> {
        match self {
            Self::StartEvent(start) => start.timer.as_ref(),
            _ => None,
        }
    }

    pub fn boundary(&self) -> Option<&BoundaryEventDef> {
        match self {
            Self::BoundaryEvent(event) => Some(event),
            _ => None,
        }
    }

    /// The timer of a start event or a boundary event, which can fire more than once.
    pub fn repeating_timer(&self) -> Option<&RepeatingTimerDef> {
        match self {
            Self::BoundaryEvent(event) => match &event.trigger {
                BoundaryTrigger::Timer(timer) => Some(timer),
                BoundaryTrigger::Message(_) => None,
            },
            _ => self.start_timer(),
        }
    }

    /// The expression that says when a timer fires, of any kind.
    pub fn time(&self) -> Option<ExprId> {
        let repeating = || self.repeating_timer().map(RepeatingTimerDef::expression);
        self.timer().map(TimerDef::expression).or_else(repeating)
    }

    /// The message that an element waits for, also at a boundary event.
    pub fn message(&self) -> Option<&MessageDef> {
        match self {
            Self::ReceiveTask(message)
            | Self::IntermediateCatchEvent(CatchEvent::Message(message))
            | Self::BoundaryEvent(BoundaryEventDef {
                trigger: BoundaryTrigger::Message(message),
                ..
            }) => Some(message),
            _ => None,
        }
    }

    /// The external task that runs this element, if a worker does.
    pub fn external_task(&self) -> Option<&ExternalTaskDef> {
        match self {
            Self::ServiceTask(task)
            | Self::SendTask(task)
            | Self::MessageThrowEvent(task)
            | Self::EndEvent(EndResult::Message(task))
            | Self::BusinessRuleTask(BusinessRule::External(task)) => Some(task),
            _ => None,
        }
    }

    /// Whether boundary events can be attached to it.
    pub fn is_activity(&self) -> bool {
        match self {
            Self::ServiceTask(_)
            | Self::SendTask(_)
            | Self::ReceiveTask(_)
            | Self::UserTask(_)
            | Self::BusinessRuleTask(_)
            | Self::ManualTask
            | Self::Task => true,
            Self::StartEvent(_)
            | Self::EndEvent(_)
            | Self::IntermediateThrowEvent
            | Self::MessageThrowEvent(_)
            | Self::IntermediateCatchEvent(_)
            | Self::BoundaryEvent(_)
            | Self::Gateway(_) => false,
        }
    }
}

/// What an intermediate catch event waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CatchEvent {
    Timer(TimerDef),
    Message(MessageDef),
}

/// The longest name of a message in bytes, in a model and at run time (ADR-0078). It is the
/// same on every node, because the names are in an index.
pub const MAX_MESSAGE_NAME: usize = 256;

/// A message that an element waits for (ADR-0078).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageDef {
    /// The `name` of the `bpmn:message`. The engine evaluates it once, when the element begins
    /// to wait.
    pub name: ExprId,
}

/// When a timer fires (ADR-0077). The engine evaluates it when the element begins to
/// wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimerDef {
    /// `timeDate`
    Date(ExprId),
    /// `timeDuration`
    Duration(ExprId),
}

impl TimerDef {
    pub fn expression(&self) -> ExprId {
        let (Self::Date(id) | Self::Duration(id)) = self;
        *id
    }
}

/// An event at the border of an activity, which waits as long as the activity does
/// (ADR-0079).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundaryEventDef {
    /// An activity in the same scope.
    pub attached_to: ElementIdx,
    /// `cancelActivity`: whether the activity ends when the event fires. Otherwise a new
    /// path begins beside it.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub interrupts: bool,
    pub trigger: BoundaryTrigger,
}

fn yes() -> bool {
    true
}

/// What a boundary event waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BoundaryTrigger {
    Timer(RepeatingTimerDef),
    Message(MessageDef),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GatewayKind {
    Exclusive,
    Parallel,
    /// Parsed but always rejected in M1a (ENG-4).
    Inclusive,
    /// Parsed but always rejected in M1a (ENG-4).
    EventBased,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SequenceFlow {
    pub id: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub name: Option<String>,
    pub source: ElementIdx,
    pub target: ElementIdx,
    #[serde(default, skip_serializing_if = "is_default")]
    pub condition: Option<ExprId>,
    pub offset: u32,
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartEventDef {
    /// `camunda:initiator`: the variable that receives the starting user.
    #[serde(default, skip_serializing_if = "is_default")]
    pub initiator: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub form: Option<FormDef>,
    /// When the process starts without anybody. It can be started by hand, too.
    #[serde(default, skip_serializing_if = "is_default")]
    pub timer: Option<RepeatingTimerDef>,
}

/// When a timer fires that can do so again and again (ADR-0077 points 4 to 8). That of a
/// start event is evaluated at the deployment, without variables, and that of a boundary
/// event when its activity starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepeatingTimerDef {
    /// `timeDate`
    Date(ExprId),
    /// `timeDuration`
    Duration(ExprId),
    /// `timeCycle`: a cycle of ISO 8601 or cron.
    Cycle(ExprId),
}

impl RepeatingTimerDef {
    pub fn expression(&self) -> ExprId {
        let (Self::Date(id) | Self::Duration(id) | Self::Cycle(id)) = self;
        *id
    }
}

/// A task handled by external workers, fetched by `topic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalTaskDef {
    pub topic: ExprId,
    pub origin: TopicOrigin,
    /// `camunda:taskPriority`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub priority: Option<ExprId>,
}

/// Where an external task's topic came from (ADR-0025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TopicOrigin {
    /// `camunda:type="external"` with `camunda:topic`.
    External,
    /// `camunda:class`.
    JavaClass,
    /// `camunda:delegateExpression`.
    DelegateExpression,
    /// `camunda:expression`.
    Expression,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserTaskDef {
    /// The name of the element, if it has an expression (ADR-0073). Otherwise,
    /// [`Element::name`] is all there is.
    #[serde(default, skip_serializing_if = "is_default")]
    pub name: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub assignee: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub candidate_users: Vec<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub candidate_groups: Vec<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub due_date: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub follow_up_date: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub priority: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub form: Option<FormDef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FormDef {
    /// `camunda:formKey`.
    Key(ExprId),
    /// `camunda:formRef` with its binding.
    Ref { form_id: ExprId, binding: Binding },
}

/// Which version of a form or decision is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Binding {
    Latest,
    Deployment,
    Version(ExprId),
    VersionTag(ExprId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BusinessRule {
    /// `camunda:decisionRef`.
    Decision(DecisionRefDef),
    /// An external task or a mapped Java delegate.
    External(ExternalTaskDef),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionRefDef {
    pub decision: ExprId,
    pub binding: Binding,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tenant_id: Option<ExprId>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub result_variable: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub map_result: MapDecisionResult,
}

/// `camunda:mapDecisionResult`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MapDecisionResult {
    SingleEntry,
    SingleResult,
    CollectEntries,
    #[default]
    ResultList,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndResult {
    None,
    Terminate,
    /// A message end event with an implementation; without one, it is a
    /// [`EndResult::None`].
    Message(ExternalTaskDef),
}
