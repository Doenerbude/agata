//! The expressions of a process model, compiled (ENG-12, ADR-0022 point 3).
//!
//! [`compile_expressions`] turns the expression table of a
//! [`CompiledProcess`] into a parallel table and reports every mistake in it
//! (DEP-3, ADR-0036). Nothing is evaluated here.

use agata_feel::{CompileError, CompileErrorKind, Expr, Limits, Names};
use agata_model::diagnostics::quote;
use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::{Code, CompiledProcess, Diagnostic, Severity};

/// How to compile the expressions of a process.
#[derive(Debug, Clone)]
pub struct ExprOptions {
    /// Limits for each FEEL expression (ADR-0037).
    pub limits: Limits,
    /// Errors reported before `too-many-diagnostics`.
    pub max_diagnostics: usize,
}

impl Default for ExprOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            max_diagnostics: 200,
        }
    }
}

/// The compiled form of one expression.
#[derive(Debug, Clone)]
pub enum CompiledExpression {
    /// A constant string.
    Literal(String),
    Feel(Expr),
    /// JUEL, which is not translated to FEEL yet (ADR-0039).
    NotTranslated,
    /// FEEL with a mistake; [`compile_expressions`] reported it.
    Failed,
}

/// One entry per [`CompiledProcess::expressions`], indexed by [`ExprId`].
#[derive(Debug, Clone)]
pub struct CompiledExpressions {
    entries: Vec<CompiledExpression>,
}

impl CompiledExpressions {
    /// The entry for `id`, or `None` if `id` is out of range.
    pub fn get(&self, id: ExprId) -> Option<&CompiledExpression> {
        self.entries.get(id.0 as usize)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Compiles every expression of `process`.
///
/// The diagnostics are all errors, in document order. With any of them, the
/// process must not be deployed.
pub fn compile_expressions(
    process: &CompiledProcess,
    options: &ExprOptions,
) -> (CompiledExpressions, Vec<Diagnostic>) {
    // A name in a process model is one identifier (ADR-0038 point 1).
    let names = Names::default();
    let mut diagnostics = Vec::new();
    let entries = process
        .expressions
        .iter()
        .map(|expression| match expression.dialect {
            Dialect::Literal => CompiledExpression::Literal(expression.source.clone()),
            Dialect::Juel => CompiledExpression::NotTranslated,
            Dialect::Feel => {
                match agata_feel::compile(&expression.source, &names, &options.limits) {
                    Ok(compiled) => CompiledExpression::Feel(compiled),
                    Err(error) => {
                        diagnostics.push(diagnostic(process, expression, &error));
                        CompiledExpression::Failed
                    }
                }
            }
        })
        .collect();
    diagnostics.sort_by_key(|d| (d.line, d.column));
    if diagnostics.len() > options.max_diagnostics {
        diagnostics.truncate(options.max_diagnostics);
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: Code::TooManyDiagnostics,
            message: "there are more errors; only the first ones are listed".to_owned(),
            element_id: None,
            line: None,
            column: None,
        });
    }
    (CompiledExpressions { entries }, diagnostics)
}

fn diagnostic(
    process: &CompiledProcess,
    expression: &Expression,
    error: &CompileError,
) -> Diagnostic {
    let code = match error.kind {
        CompileErrorKind::UnknownFunction => Code::FeelUnknownFunction,
        CompileErrorKind::WrongArguments => Code::FeelWrongArguments,
        CompileErrorKind::Unsupported => Code::FeelUnsupported,
        CompileErrorKind::Limit => Code::FeelLimit,
        // `CompileErrorKind` may grow.
        _ => Code::FeelSyntax,
    };
    let element_id = match expression.owner {
        Owner::Process => Some(process.key.clone()),
        Owner::Element(idx) => process.get_element(idx).map(|e| e.id.clone()),
        Owner::Flow(idx) => process.get_flow(idx).map(|f| f.id.clone()),
    };
    let (line, column) = position(expression, error.span.start);
    Diagnostic {
        severity: Severity::Error,
        code,
        message: quote(&error.message),
        element_id,
        line: Some(line),
        column: Some(column),
    }
}

/// Line and UTF-16 column of byte `at` of the source. Approximate if the
/// document writes the source with XML escapes (ADR-0023).
fn position(expression: &Expression, at: usize) -> (u32, u32) {
    let mut at = at.min(expression.source.len());
    while !expression.source.is_char_boundary(at) {
        at -= 1;
    }
    let mut line = expression.line;
    let mut column = expression.column;
    for c in expression.source[..at].chars() {
        if c == '\n' {
            line = line.saturating_add(1);
            column = 1;
        } else {
            column = column.saturating_add(if c.len_utf16() == 2 { 2 } else { 1 });
        }
    }
    (line, column)
}
