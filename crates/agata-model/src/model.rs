//! Compiled process model (ADR-0022). Grows with each M1a step; this is the
//! step 3 shape (processes, start and end events).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
    /// Elements that are not nested in another element, in document order.
    pub root: Vec<ElementIdx>,
    pub by_id: BTreeMap<String, ElementIdx>,
    /// 1-based line of the `<process>` start tag.
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    pub id: String,
    pub name: Option<String>,
    pub parent: Option<ElementIdx>,
    pub behavior: Behavior,
    /// Byte offset of the start tag in the source.
    pub offset: u32,
    /// 1-based line of the start tag.
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Behavior {
    StartEvent(StartEventDef),
    EndEvent(EndResult),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartEventDef {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndResult {
    None,
    Terminate,
}
