//! `agata check`: the problems of a BPMN model (DEP-3).

use std::path::PathBuf;

use agata_engine::expr::ExprOptions;
use agata_engine::model::Severity;
use agata_engine::runtime::{DeploymentOptions, ModelFile, UncheckedExpressions, check_model};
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
    /// `None` if no expression was checked: the structure has errors, or there are
    /// too many processes.
    unchecked: Option<usize>,
    problems: &'a [Problem],
}

pub(super) fn run(args: &CheckArgs) -> Result<Report, Failure> {
    // The rules and limits of a deployment (ADR-0051).
    let options = DeploymentOptions {
        expressions: ExprOptions {
            strict_expressions: args.strict_expressions,
            ..ExprOptions::default()
        },
        ..DeploymentOptions::default()
    };
    let file = ModelFile {
        name: name(&args.file),
        content: read(&args.file, options.parse.limits.max_bytes)?,
    };
    let checked = check_model(&file, &options).map_err(|e| Failure::Internal(e.to_string()))?;
    let problems: Vec<Problem> = checked.diagnostics.into_iter().map(Into::into).collect();
    let unchecked = checked.unchecked;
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
        text(&file.name, &problems, unchecked)
    };
    Ok(Report::new(text, valid))
}

fn text(file: &str, problems: &[Problem], unchecked: Option<UncheckedExpressions>) -> String {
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
            let UncheckedExpressions {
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
