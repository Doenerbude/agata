//! A process that can be executed.

use std::collections::HashSet;

use agata_model::model::{Behavior, BusinessRule, ElementIdx, FlowIdx};
use agata_model::{CompiledProcess, Diagnostic, Severity};

use crate::expr::{CompiledExpressions, ExprOptions, compile_expressions};

/// A process with its compiled expressions, checked once for all its instances.
#[derive(Debug, Clone)]
pub struct Definition {
    process: CompiledProcess,
    expressions: CompiledExpressions,
    options: ExprOptions,
    start: ElementIdx,
    /// The elements with a condition on an outgoing flow.
    conditional: HashSet<ElementIdx>,
}

/// Why a process cannot be executed at all.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum DefinitionError {
    #[error("the process '{process}' needs exactly one start event")]
    StartEvent { process: String },
    #[error("element '{element}': a DMN decision cannot be executed yet")]
    Decision { element: String },
    /// The errors and warnings, at most `max_diagnostics` of
    /// [`ExprOptions`].
    #[error("the process has expressions with mistakes")]
    Expressions(Vec<Diagnostic>),
    /// Not possible for a process that comes from the parser.
    #[error("the elements and flows of the process '{process}' do not fit together")]
    Reference { process: String },
}

impl Definition {
    /// Compiles the expressions of `process` and checks it. Its commands use
    /// the same `options`. The diagnostics are the warnings about expressions.
    ///
    /// The limits for expressions apply to this process alone. For those of a
    /// whole document (ADR-0046), call
    /// [`compile_processes`](crate::expr::compile_processes) at the deployment.
    ///
    /// # Errors
    ///
    /// A [`DefinitionError`] for the first problem, or with all diagnostics if
    /// there are mistakes in expressions.
    pub fn new(
        process: CompiledProcess,
        options: &ExprOptions,
    ) -> Result<(Self, Vec<Diagnostic>), DefinitionError> {
        let name = || process.key.clone();
        if !is_consistent(&process) {
            return Err(DefinitionError::Reference { process: name() });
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
        let (expressions, diagnostics) = compile_expressions(&process, options);
        if diagnostics.iter().any(|d| d.severity == Severity::Error) {
            return Err(DefinitionError::Expressions(diagnostics));
        }
        let conditional = process
            .flows
            .iter()
            .filter(|flow| flow.condition.is_some())
            .map(|flow| flow.source)
            .collect();
        let definition = Self {
            process,
            expressions,
            options: options.clone(),
            start,
            conditional,
        };
        Ok((definition, diagnostics))
    }

    pub fn process(&self) -> &CompiledProcess {
        &self.process
    }

    pub fn expressions(&self) -> &CompiledExpressions {
        &self.expressions
    }

    /// The options that the expressions were compiled with.
    pub fn options(&self) -> &ExprOptions {
        &self.options
    }

    /// The start event.
    pub fn start(&self) -> ElementIdx {
        self.start
    }

    /// Whether an outgoing flow of the element has a condition.
    pub(super) fn has_conditions(&self, element: ElementIdx) -> bool {
        self.conditional.contains(&element)
    }
}

/// Whether elements and flows name each other: every flow is once in the list
/// of its source and of its target, in document order, and a default flow
/// leaves its element. Then no lookup with one of these indices can panic.
///
/// An `ExprId` is not checked here: the functions of [`CompiledExpressions`]
/// return an error for one that does not exist.
fn is_consistent(process: &CompiledProcess) -> bool {
    let mut incoming = 0;
    let mut outgoing = 0;
    for (idx, element) in (0..).map(ElementIdx).zip(&process.elements) {
        let leaves = |flow: &FlowIdx| process.get_flow(*flow).is_some_and(|f| f.source == idx);
        let arrives = |flow: &FlowIdx| process.get_flow(*flow).is_some_and(|f| f.target == idx);
        let fits = element.outgoing.iter().all(leaves)
            && element.outgoing.is_sorted_by(|a, b| a < b)
            && element.incoming.iter().all(arrives)
            && element.incoming.is_sorted_by(|a, b| a < b)
            && element.default_flow.iter().all(leaves)
            && element
                .parent
                .is_none_or(|parent| process.get_element(parent).is_some());
        if !fits {
            return false;
        }
        incoming += element.incoming.len();
        outgoing += element.outgoing.len();
    }
    // No flow is in two lists, so none is missing.
    incoming == process.flows.len() && outgoing == process.flows.len()
}
