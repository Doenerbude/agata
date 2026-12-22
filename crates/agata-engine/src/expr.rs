//! The expressions of a process model, compiled (ENG-12, ADR-0022 point 3).
//!
//! [`compile_expressions`] turns the expression table of a
//! [`CompiledProcess`] into a parallel table and reports every mistake in it
//! (DEP-3, ADR-0036). Nothing is evaluated here.

use std::collections::BTreeMap;

use agata_feel::{CompileError, CompileErrorKind, Expr, Limits, Names};
use agata_model::diagnostics::quote;
use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::{Code, CompiledProcess, Diagnostic, Severity};

/// How to compile the expressions of a process.
///
/// The caps apply to one process. A caller that compiles several processes,
/// such as those of one deployment, must share them out.
#[derive(Debug, Clone)]
pub struct ExprOptions {
    /// Limits for each FEEL expression (ADR-0037).
    pub limits: Limits,
    /// Total length in bytes of the FEEL sources of the process. When it is
    /// reached, `feel-limit` is reported and no further FEEL is compiled.
    pub max_total_source: usize,
    /// Errors reported before `too-many-diagnostics`.
    pub max_diagnostics: usize,
}

impl Default for ExprOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            max_total_source: 1024 * 1024,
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
    let mut report = Report::new(options.max_diagnostics);
    // `None` once the total source limit is reached.
    let mut source_left = Some(options.max_total_source);
    let entries = process
        .expressions
        .iter()
        .map(|expression| match expression.dialect {
            Dialect::Literal => CompiledExpression::Literal(expression.source.clone()),
            Dialect::Juel => CompiledExpression::NotTranslated,
            Dialect::Feel => {
                let Some(left) = source_left else {
                    return CompiledExpression::Failed;
                };
                source_left = left.checked_sub(expression.source.len());
                if source_left.is_none() {
                    let message = format!(
                        "the FEEL expressions of the process are longer than {} bytes",
                        options.max_total_source
                    );
                    report.add(process, expression, Code::FeelLimit, &message, 0);
                    return CompiledExpression::Failed;
                }
                match agata_feel::compile(&expression.source, &names, &options.limits) {
                    Ok(compiled) => CompiledExpression::Feel(compiled),
                    Err(error) => {
                        report.compile_error(process, expression, &error);
                        CompiledExpression::Failed
                    }
                }
            }
        })
        .collect();
    (CompiledExpressions { entries }, report.finish())
}

/// The first errors in document order, at most `max` of them.
struct Report {
    max: usize,
    /// Keyed by line, column and order of arrival.
    first: BTreeMap<(u32, u32, usize), Diagnostic>,
    count: usize,
}

impl Report {
    fn new(max: usize) -> Self {
        Self {
            max,
            first: BTreeMap::new(),
            count: 0,
        }
    }

    fn compile_error(
        &mut self,
        process: &CompiledProcess,
        expression: &Expression,
        error: &CompileError,
    ) {
        let code = match error.kind {
            CompileErrorKind::UnknownFunction => Code::FeelUnknownFunction,
            CompileErrorKind::WrongArguments => Code::FeelWrongArguments,
            CompileErrorKind::Unsupported => Code::FeelUnsupported,
            CompileErrorKind::Limit => Code::FeelLimit,
            // `CompileErrorKind` may grow.
            _ => Code::FeelSyntax,
        };
        self.add(process, expression, code, &error.message, error.span.start);
    }

    /// Adds an error at byte `at` of the source of `expression`.
    fn add(
        &mut self,
        process: &CompiledProcess,
        expression: &Expression,
        code: Code,
        message: &str,
        at: usize,
    ) {
        let (line, column) = position(expression, at);
        let key = (line, column, self.count);
        self.count += 1;
        let full = self.first.len() >= self.max;
        if full
            && self
                .first
                .last_key_value()
                .is_none_or(|(last, _)| key > *last)
        {
            return;
        }
        let element_id = match expression.owner {
            Owner::Process => Some(process.key.clone()),
            Owner::Element(idx) => process.get_element(idx).map(|e| e.id.clone()),
            Owner::Flow(idx) => process.get_flow(idx).map(|f| f.id.clone()),
        };
        self.first.insert(
            key,
            Diagnostic {
                severity: Severity::Error,
                code,
                message: quote(message),
                element_id,
                line: Some(line),
                column: Some(column),
            },
        );
        if full {
            self.first.pop_last();
        }
    }

    fn finish(self) -> Vec<Diagnostic> {
        let dropped = self.count > self.first.len();
        let mut diagnostics: Vec<_> = self.first.into_values().collect();
        if dropped {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Code::TooManyDiagnostics,
                message: "there are more errors; only the first ones are listed".to_owned(),
                element_id: None,
                line: None,
                column: None,
            });
        }
        diagnostics
    }
}

/// Line and UTF-16 column of byte `at` of the source. Approximate
/// (ADR-0023) if the document writes the source with XML escapes, splits it
/// with CDATA sections or comments, or has it in an attribute with line
/// breaks or `&#10;`.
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
