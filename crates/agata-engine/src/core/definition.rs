//! A process that can be executed.

use agata_model::CompiledProcess;
use agata_model::expr::Owner;
use agata_model::model::{Behavior, BusinessRule, ElementIdx, FlowIdx};

use crate::expr::{CompiledExpression, CompiledExpressions};

/// A process with its expressions, checked once for all its instances.
#[derive(Debug, Clone)]
pub struct Definition {
    process: CompiledProcess,
    expressions: CompiledExpressions,
    start: ElementIdx,
}

/// Why a process cannot be executed at all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DefinitionError {
    #[error("the process '{process}' needs exactly one start event")]
    StartEvent { process: String },
    #[error("element '{element}': a DMN decision cannot be executed yet")]
    Decision { element: String },
    /// `owner` is the ID of the element, flow or process.
    #[error("'{owner}' has an expression that was not compiled")]
    Expression { owner: String },
    #[error("the expressions belong to another process than '{process}'")]
    OtherExpressions { process: String },
    /// Not possible for a process that comes from the parser.
    #[error("the process '{process}' refers to an element or flow that it does not have")]
    Reference { process: String },
}

impl Definition {
    /// `expressions` is what
    /// [`compile_expressions`](crate::expr::compile_expressions) returned for
    /// `process`.
    ///
    /// # Errors
    ///
    /// A [`DefinitionError`] for the first problem.
    pub fn new(
        process: CompiledProcess,
        expressions: CompiledExpressions,
    ) -> Result<Self, DefinitionError> {
        let name = || process.key.clone();
        if !references_exist(&process) {
            return Err(DefinitionError::Reference { process: name() });
        }
        if expressions.len() != process.expressions.len() {
            return Err(DefinitionError::OtherExpressions { process: name() });
        }
        for (expression, compiled) in process.expressions.iter().zip(expressions.iter()) {
            if matches!(
                compiled,
                CompiledExpression::Skipped | CompiledExpression::Failed
            ) {
                let owner = match expression.owner {
                    Owner::Process => None,
                    Owner::Element(idx) => process.get_element(idx).map(|e| e.id.clone()),
                    Owner::Flow(idx) => process.get_flow(idx).map(|f| f.id.clone()),
                };
                return Err(DefinitionError::Expression {
                    owner: owner.unwrap_or_else(name),
                });
            }
        }
        let mut starts = Vec::new();
        for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
            match &element.behavior {
                Behavior::StartEvent(_) => starts.push(idx),
                Behavior::BusinessRuleTask(BusinessRule::Decision(_)) => {
                    return Err(DefinitionError::Decision {
                        element: element.id.clone(),
                    });
                }
                _ => {}
            }
        }
        let [start] = starts[..] else {
            return Err(DefinitionError::StartEvent { process: name() });
        };
        Ok(Self {
            process,
            expressions,
            start,
        })
    }

    pub fn process(&self) -> &CompiledProcess {
        &self.process
    }

    pub fn expressions(&self) -> &CompiledExpressions {
        &self.expressions
    }

    /// The start event.
    pub fn start(&self) -> ElementIdx {
        self.start
    }
}

/// Whether every index of the graph is valid, so that later lookups cannot
/// panic.
fn references_exist(process: &CompiledProcess) -> bool {
    let element = |idx: ElementIdx| process.get_element(idx).is_some();
    let flow = |idx: &FlowIdx| process.get_flow(*idx).is_some();
    process
        .flows
        .iter()
        .all(|f| element(f.source) && element(f.target))
        && process.elements.iter().all(|e| {
            e.parent.is_none_or(element)
                && e.incoming.iter().all(flow)
                && e.outgoing.iter().all(flow)
                && e.default_flow.iter().all(flow)
        })
}
