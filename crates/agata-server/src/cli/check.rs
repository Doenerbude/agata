//! `agata check`: the problems of a BPMN model (DEP-3).

use std::path::PathBuf;

use agata_engine::expr::{CompiledExpression, ExprOptions, compile_processes};
use agata_engine::model::expr::Dialect;
use agata_engine::model::{ParseOptions, Severity, parse_bpmn};
use serde::Serialize;

use super::{Failure, JSON_VERSION, Problem, Report, escape, is_valid, name, read, to_json};

#[derive(clap::Args)]
pub struct CheckArgs {
    /// BPMN file, or `-` for stdin
    file: PathBuf,
    /// Print JSON for programs
    #[arg(long)]
    json: bool,
    /// Report JUEL without a translation to FEEL as an error, not a warning
    #[arg(long)]
    strict_expressions: bool,
}

#[derive(Serialize)]
struct Json<'a> {
    version: u32,
    valid: bool,
    /// `None` if the errors of the structure hide the expressions.
    unchecked: Option<usize>,
    problems: &'a [Problem],
}

/// The expressions of a model that could not be checked.
#[derive(Clone, Copy, Default)]
struct Unchecked {
    /// JUEL without a translation to FEEL (ADR-0039).
    untranslated: usize,
    /// FEEL and JUEL behind the limit for all expressions together.
    skipped: usize,
    /// How many of `skipped` are JUEL.
    skipped_juel: usize,
}

pub(super) fn run(args: &CheckArgs) -> Result<Report, Failure> {
    let options = ParseOptions::default();
    let xml = read(&args.file, options.limits.max_bytes)?;
    let expr_options = ExprOptions {
        strict_expressions: args.strict_expressions,
        ..ExprOptions::default()
    };
    let (problems, unchecked) = problems(&xml, &options, &expr_options);
    let valid = is_valid(&problems);
    let text = if args.json {
        to_json(&Json {
            version: JSON_VERSION,
            valid,
            // Only JUEL, as version 1 of the format promises (ADR-0050).
            unchecked: unchecked.map(|u| u.untranslated + u.skipped_juel),
            problems: &problems,
        })?
    } else {
        text(&name(&args.file), &problems, unchecked)
    };
    Ok(Report { text, valid })
}

/// The problems in document order, and what could not be checked. That is `None`
/// if the parser finds an error, because the expressions are unknown.
fn problems(
    xml: &[u8],
    options: &ParseOptions,
    expr_options: &ExprOptions,
) -> (Vec<Problem>, Option<Unchecked>) {
    let parsed = match parse_bpmn(xml, options) {
        Ok(parsed) => parsed,
        Err(error) => {
            return (
                error.diagnostics.into_iter().map(Into::into).collect(),
                None,
            );
        }
    };
    let (tables, found) = compile_processes(&parsed.processes, expr_options);
    let mut problems: Vec<Problem> = parsed
        .warnings
        .into_iter()
        .chain(found)
        .map(Into::into)
        .collect();
    // Those without a position, such as `too-many-diagnostics`, come last.
    problems.sort_by_key(|p| (p.line.is_none(), p.line, p.column));
    let mut unchecked = Unchecked::default();
    for (process, table) in parsed.processes.iter().zip(&tables) {
        for (expression, entry) in process.expressions.iter().zip(table.iter()) {
            match entry {
                CompiledExpression::NotTranslated => unchecked.untranslated += 1,
                CompiledExpression::Skipped => {
                    unchecked.skipped += 1;
                    unchecked.skipped_juel += usize::from(expression.dialect == Dialect::Juel);
                }
                _ => {}
            }
        }
    }
    (problems, Some(unchecked))
}

fn text(file: &str, problems: &[Problem], unchecked: Option<Unchecked>) -> String {
    let mut text: String = problems.iter().map(Problem::to_text).collect();
    let mut summary = if problems.is_empty() {
        "no problems".to_owned()
    } else {
        let errors = problems
            .iter()
            .filter(|p| p.severity == Severity::Error)
            .count();
        let warnings = plural(problems.len() - errors, "warning");
        format!("{}, {warnings}", plural(errors, "error"))
    };
    match unchecked {
        None => {
            text += "note: the expressions were not checked\n";
            summary += ", expressions not checked";
        }
        Some(unchecked) => {
            let Unchecked {
                untranslated,
                skipped,
                ..
            } = unchecked;
            if untranslated > 0 {
                let expressions = plural(untranslated, "JUEL expression");
                let rest = if untranslated == 1 {
                    "has no translation to FEEL and fails when it is evaluated"
                } else {
                    "have no translation to FEEL and fail when they are evaluated"
                };
                text += &format!("note: {expressions} {rest}\n");
                summary += &format!(", {expressions} not translated");
            }
            if skipped > 0 {
                let expressions = plural(skipped, "expression");
                let verb = if skipped == 1 { "was" } else { "were" };
                text += &format!(
                    "note: {expressions} {verb} not checked, because the model has too much text in expressions\n"
                );
                summary += &format!(", {expressions} not checked");
            }
        }
    }
    // Fixed text comes first, see `escape`.
    text + &format!("checked {}: {summary}\n", escape(file))
}

fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}
