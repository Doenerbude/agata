//! BPMN 2.0 / DMN 1.3 model for Agata.
//!
//! This crate is pure (no I/O) so it can be reused by the engine, the CLI
//! (`agata migrate check`) and a future WASM build for the modeler.
//!
//! [`parse_bpmn`] turns untrusted BPMN 2.0 XML (Camunda Modeler 5.x, Operaton,
//! bpmn-js) into validated [`CompiledProcess`] values for the supported
//! element subset. Every problem and every ignored part is reported as a
//! [`Diagnostic`] with a stable [`Code`], the element ID and the position.
//! Expressions are kept as tagged source text and neither parsed nor
//! evaluated here (ADR-0023). See the crate README for the codes.
//!
//! ```
//! use agata_model::{ParseOptions, parse_bpmn};
//!
//! let xml = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
//!   <bpmn:process id="P" isExecutable="true">
//!     <bpmn:startEvent id="S"/>
//!     <bpmn:endEvent id="E"/>
//!     <bpmn:sequenceFlow id="F" sourceRef="S" targetRef="E"/>
//!   </bpmn:process>
//! </bpmn:definitions>"#;
//! let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).unwrap();
//! assert_eq!(parsed.processes[0].key, "P");
//! assert!(parsed.warnings.is_empty());
//! ```

#![forbid(unsafe_code)]

mod compile;
pub mod diagnostics;
pub mod expr;
mod ext;
pub mod model;
pub mod options;
mod xml;

pub use diagnostics::{Code, Diagnostic, ParseError, Severity};
pub use model::CompiledProcess;
pub use options::{JavaDelegatePolicy, Limits, ParseOptions};

use serde::{Deserialize, Serialize};

/// The result of a successful parse: every executable process, plus the
/// warnings in document order.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedBpmn {
    pub processes: Vec<CompiledProcess>,
    pub warnings: Vec<Diagnostic>,
}

/// Parses untrusted BPMN 2.0 XML into compiled processes (DEP-3, ADR-0021).
///
/// Every problem is reported as a [`Diagnostic`]; any error fails the whole
/// document. Never panics.
///
/// # Errors
///
/// Returns a [`ParseError`] with all diagnostics (errors and warnings, in
/// document order) if the input is not valid, supported BPMN or exceeds a
/// limit of [`ParseOptions::limits`].
pub fn parse_bpmn(xml: &[u8], opts: &ParseOptions) -> Result<ParsedBpmn, ParseError> {
    let document = xml::load(xml, &opts.limits).map_err(|d| ParseError {
        diagnostics: vec![d],
    })?;
    compile::compile(&document, opts)
}

/// XML namespaces whose extension attributes Agata understands. The three
/// are treated as equivalent (requirement DEP-5).
pub mod ns {
    pub const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
    pub const AGATA: &str = "http://agata.dev/schema/1.0/bpmn";
    pub const CAMUNDA: &str = "http://camunda.org/schema/1.0/bpmn";
    pub const OPERATON: &str = "http://operaton.org/schema/1.0/bpmn";

    /// Returns true if `uri` is one of the vendor extension namespaces we map to `agata:`.
    pub fn is_extension(uri: &str) -> bool {
        matches!(uri, AGATA | CAMUNDA | OPERATON)
    }
}

/// The BPMN element kinds the engine executes. Elements outside this list
/// are rejected at deployment time (DEP-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    Process,
    StartEvent,
    EndEvent,
    IntermediateCatchEvent,
    IntermediateThrowEvent,
    BoundaryEvent,
    ExclusiveGateway,
    ParallelGateway,
    InclusiveGateway,
    EventBasedGateway,
    ServiceTask,
    UserTask,
    ReceiveTask,
    SendTask,
    ScriptTask,
    BusinessRuleTask,
    ManualTask,
    Task,
    SubProcess,
    CallActivity,
    SequenceFlow,
}

impl ElementKind {
    /// Maps a BPMN XML local name (e.g. `userTask`) to an element kind.
    pub fn from_xml_name(name: &str) -> Option<Self> {
        use ElementKind::*;
        Some(match name {
            "process" => Process,
            "startEvent" => StartEvent,
            "endEvent" => EndEvent,
            "intermediateCatchEvent" => IntermediateCatchEvent,
            "intermediateThrowEvent" => IntermediateThrowEvent,
            "boundaryEvent" => BoundaryEvent,
            "exclusiveGateway" => ExclusiveGateway,
            "parallelGateway" => ParallelGateway,
            "inclusiveGateway" => InclusiveGateway,
            "eventBasedGateway" => EventBasedGateway,
            "serviceTask" => ServiceTask,
            "userTask" => UserTask,
            "receiveTask" => ReceiveTask,
            "sendTask" => SendTask,
            "scriptTask" => ScriptTask,
            "businessRuleTask" => BusinessRuleTask,
            "manualTask" => ManualTask,
            "task" => Task,
            "subProcess" => SubProcess,
            "callActivity" => CallActivity,
            "sequenceFlow" => SequenceFlow,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_xml_names() {
        assert_eq!(
            ElementKind::from_xml_name("userTask"),
            Some(ElementKind::UserTask)
        );
        assert_eq!(ElementKind::from_xml_name("complexGateway"), None);
    }

    #[test]
    fn camunda_and_operaton_are_extensions() {
        assert!(ns::is_extension(ns::CAMUNDA));
        assert!(ns::is_extension(ns::OPERATON));
        assert!(!ns::is_extension(ns::BPMN));
    }
}
