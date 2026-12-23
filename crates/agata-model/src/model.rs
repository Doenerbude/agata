//! Compiled process model (ADR-0022). Grows with each M1a step; this is the
//! step 3 shape (processes, start and end events).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::expr::{ExprId, Expression};

/// Index into [`CompiledProcess::elements`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ElementIdx(pub u32);

/// Index into the flows of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FlowIdx(pub u32);

/// A validated, self-contained executable process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledProcess {
    /// The BPMN process `id`.
    pub key: String,
    pub name: Option<String>,
    pub version_tag: Option<String>,
    pub history_ttl_days: Option<u32>,
    pub startable_in_tasklist: bool,
    /// `camunda:taskPriority`: that of external tasks without one (ADR-0062).
    pub task_priority: Option<ExprId>,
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
pub struct Element {
    pub id: String,
    pub name: Option<String>,
    pub parent: Option<ElementIdx>,
    pub behavior: Behavior,
    /// In `sequenceFlow` document order, not in `<outgoing>` order.
    pub incoming: Vec<FlowIdx>,
    pub outgoing: Vec<FlowIdx>,
    pub default_flow: Option<FlowIdx>,
    pub asynchrony: Async,
    /// `camunda:failedJobRetryTimeCycle` (a value field).
    pub retry_time_cycle: Option<ExprId>,
    pub io: IoMapping,
    /// `camunda:properties` in document order.
    pub properties: Vec<(String, String)>,
    /// Byte offset of the start tag in the source.
    pub offset: u32,
    /// 1-based line of the start tag.
    pub line: u32,
}

/// Async continuations (`camunda:asyncBefore`, `asyncAfter`, `exclusive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Async {
    pub before: bool,
    pub after: bool,
    /// Defaults to true, as in Camunda 7.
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
pub struct IoMapping {
    pub inputs: Vec<IoParam>,
    pub outputs: Vec<IoParam>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IoParam {
    /// The target variable; literal only, never an expression.
    pub name: String,
    pub value: MappingValue,
}

/// The value of an I/O parameter: text, `camunda:list` or `camunda:map`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
pub enum MapKey {
    /// Checked by the parser: not blank, limited, no unsafe characters.
    Literal(String),
    /// The result is unknown here; the engine checks it.
    Expr(ExprId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Behavior {
    StartEvent(StartEventDef),
    EndEvent(EndResult),
    /// A none intermediate throw event: passes through (owner decision Q1).
    IntermediateThrowEvent,
    Gateway(GatewayKind),
    /// An external task; Java delegates map here too (ADR-0025).
    ServiceTask(ExternalTaskDef),
    UserTask(UserTaskDef),
    BusinessRuleTask(BusinessRule),
    ManualTask,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GatewayKind {
    Exclusive,
    Parallel,
    /// Parsed but always rejected in M1a (ENG-4).
    Inclusive,
    /// Parsed but always rejected in M1a (ENG-4).
    EventBased,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SequenceFlow {
    pub id: String,
    pub name: Option<String>,
    pub source: ElementIdx,
    pub target: ElementIdx,
    pub condition: Option<ExprId>,
    pub offset: u32,
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartEventDef {
    /// `camunda:initiator`: the variable that receives the starting user.
    pub initiator: Option<String>,
    pub form: Option<FormDef>,
}

/// A task handled by external workers, fetched by `topic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTaskDef {
    pub topic: ExprId,
    pub origin: TopicOrigin,
    /// `camunda:taskPriority`.
    pub priority: Option<ExprId>,
}

/// Where an external task's topic came from (ADR-0025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
pub struct UserTaskDef {
    pub assignee: Option<ExprId>,
    pub candidate_users: Vec<ExprId>,
    pub candidate_groups: Vec<ExprId>,
    pub due_date: Option<ExprId>,
    pub follow_up_date: Option<ExprId>,
    pub priority: Option<ExprId>,
    pub form: Option<FormDef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FormDef {
    /// `camunda:formKey`.
    Key(ExprId),
    /// `camunda:formRef` with its binding.
    Ref { form_id: ExprId, binding: Binding },
}

/// Which version of a form or decision is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Binding {
    Latest,
    Deployment,
    Version(ExprId),
    VersionTag(ExprId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusinessRule {
    /// `camunda:decisionRef`.
    Decision(DecisionRefDef),
    /// An external task or a mapped Java delegate.
    External(ExternalTaskDef),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionRefDef {
    pub decision: ExprId,
    pub binding: Binding,
    pub tenant_id: Option<ExprId>,
    pub result_variable: Option<String>,
    pub map_result: MapDecisionResult,
}

/// `camunda:mapDecisionResult`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MapDecisionResult {
    SingleEntry,
    SingleResult,
    CollectEntries,
    #[default]
    ResultList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndResult {
    None,
    Terminate,
}
