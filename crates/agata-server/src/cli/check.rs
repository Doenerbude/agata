//! `agata check`: the problems of a BPMN model (DEP-3).

use std::path::PathBuf;

use agata_engine::expr::{ExprOptions, compile_processes};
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
}

#[derive(Serialize)]
struct Json<'a> {
    version: u32,
    valid: bool,
    /// `None` if the errors of the structure hide the expressions.
    unchecked: Option<usize>,
    problems: &'a [Problem],
}

pub(super) fn run(args: &CheckArgs) -> Result<Report, Failure> {
    let options = ParseOptions::default();
    let xml = read(&args.file, options.limits.max_bytes)?;
    let (problems, unchecked) = problems(&xml, &options);
    let valid = is_valid(&problems);
    let text = if args.json {
        to_json(&Json {
            version: JSON_VERSION,
            valid,
            unchecked,
            problems: &problems,
        })?
    } else {
        text(&name(&args.file), &problems, unchecked)
    };
    Ok(Report { text, valid })
}

/// The problems in document order, and the number of JUEL expressions, which
/// are not translated yet (ADR-0039). If the parser finds an error, there is no
/// number, because the expressions are unknown.
fn problems(xml: &[u8], options: &ParseOptions) -> (Vec<Problem>, Option<usize>) {
    let parsed = match parse_bpmn(xml, options) {
        Ok(parsed) => parsed,
        Err(error) => {
            return (
                error.diagnostics.into_iter().map(Into::into).collect(),
                None,
            );
        }
    };
    let (_, errors) = compile_processes(&parsed.processes, &ExprOptions::default());
    let mut problems: Vec<Problem> = parsed
        .warnings
        .into_iter()
        .chain(errors)
        .map(Into::into)
        .collect();
    // Those without a position, such as `too-many-diagnostics`, come last.
    problems.sort_by_key(|p| (p.line.is_none(), p.line, p.column));
    let unchecked = parsed
        .processes
        .iter()
        .flat_map(|process| &process.expressions)
        .filter(|expression| expression.dialect == Dialect::Juel)
        .count();
    (problems, Some(unchecked))
}

fn text(file: &str, problems: &[Problem], unchecked: Option<usize>) -> String {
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
        Some(0) => {}
        Some(count) => {
            let expressions = plural(count, "JUEL expression");
            let verb = if count == 1 { "was" } else { "were" };
            text += &format!("note: {expressions} {verb} not checked\n");
            summary += &format!(", {expressions} not checked");
        }
    }
    // Fixed text comes first, see `escape`.
    text + &format!("checked {}: {summary}\n", escape(file))
}

fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}
