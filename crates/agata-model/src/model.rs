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
    /// Byte offset of the start tag in the source.
    pub offset: u32,
    /// 1-based line of the start tag.
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Behavior {
    StartEvent(StartEventDef),
    EndEvent(EndResult),
    /// A none intermediate throw event: passes through (owner decision Q1).
    IntermediateThrowEvent,
    Gateway(GatewayKind),
    // The task variants gain their definitions in step 6.
    ServiceTask,
    UserTask,
    BusinessRuleTask,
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
pub struct StartEventDef {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndResult {
    None,
    Terminate,
}
