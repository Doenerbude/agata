//! Commands that work without a configuration, a database and a running engine
//! (API-9, ADR-0051). `docs/cli.md` describes their output and exit codes,
//! which are public interfaces.

mod check;
mod feel;
mod variables;

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use agata_engine::model::diagnostics::is_unsafe_char;
use agata_engine::model::{Diagnostic, Severity};
use serde::Serialize;

pub use check::CheckArgs;
pub use feel::FeelArgs;

/// The version of the JSON output. A new field does not change it.
const JSON_VERSION: u32 = 1;

/// What a command prints to stdout.
struct Report {
    text: String,
    /// Whether there are no errors.
    valid: bool,
}

/// Why a command has no result.
enum Failure {
    /// An argument has an unusable value; clap reports the others.
    Usage(String),
    /// A file cannot be read.
    Unreadable(String),
}

pub fn check(args: &CheckArgs) -> ExitCode {
    finish(check::run(args))
}

pub fn feel(args: &FeelArgs) -> ExitCode {
    finish(feel::run(args))
}

fn finish(result: Result<Report, Failure>) -> ExitCode {
    let (code, message) = match result {
        Ok(report) => match io::stdout().lock().write_all(report.text.as_bytes()) {
            Ok(()) => return ExitCode::from(u8::from(!report.valid)),
            // The reader has seen enough, as in `agata check … | head -1`.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                return ExitCode::from(u8::from(!report.valid));
            }
            Err(error) => (3, format!("cannot write the result: {error}")),
        },
        // The code that clap uses.
        Err(Failure::Usage(message)) => (2, message),
        Err(Failure::Unreadable(message)) => (3, message),
    };
    // There is nowhere left to report a closed stderr.
    let _ = writeln!(io::stderr(), "error: {}", escape(&message));
    ExitCode::from(code)
}

/// Reads a file, or stdin for `-`. At most one byte more than `max` is read, so
/// a longer result means that the file is too large.
fn read(path: &Path, max: usize) -> Result<Vec<u8>, Failure> {
    let max = (max as u64).saturating_add(1);
    let mut content = Vec::new();
    let result = if is_stdin(path) {
        io::stdin().lock().take(max).read_to_end(&mut content)
    } else {
        File::open(path).and_then(|file| file.take(max).read_to_end(&mut content))
    };
    match result {
        Ok(_) => Ok(content),
        Err(error) => Err(Failure::Unreadable(format!(
            "cannot read '{}': {error}",
            name(path)
        ))),
    }
}

fn is_stdin(path: &Path) -> bool {
    path.as_os_str() == "-"
}

fn name(path: &Path) -> String {
    if is_stdin(path) {
        "<stdin>".to_owned()
    } else {
        path.display().to_string()
    }
}

/// One mistake or warning, in the form of the JSON output.
#[derive(Debug, Serialize)]
struct Problem {
    code: &'static str,
    severity: Severity,
    element: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
    message: String,
}

impl From<Diagnostic> for Problem {
    fn from(diagnostic: Diagnostic) -> Self {
        Self {
            code: diagnostic.code.as_str(),
            severity: diagnostic.severity,
            element: diagnostic.element_id,
            line: diagnostic.line,
            column: diagnostic.column,
            message: diagnostic.message,
        }
    }
}

impl Problem {
    /// One line of text, like the `Display` of [`Diagnostic`].
    fn to_line(&self) -> String {
        let mut line = format!("{}[{}]", self.severity, self.code);
        if let (Some(at), Some(column)) = (self.line, self.column) {
            line += &format!(" at {at}:{column}");
        }
        if let Some(element) = &self.element {
            line += &format!(" (element '{element}')");
        }
        line += &format!(": {}", self.message);
        escape(&line)
    }
}

fn is_valid(problems: &[Problem]) -> bool {
    problems.iter().all(|p| p.severity != Severity::Error)
}

/// `value` as one line of JSON.
fn to_json(value: &impl Serialize) -> Result<String, Failure> {
    // Only a failing `Serialize` ends here, and there is none.
    let json = serde_json::to_string(value).map_err(|e| Failure::Usage(e.to_string()))?;
    Ok(escape(&json) + "\n")
}

/// Writes the characters that could control a terminal or are invisible as
/// `\uXXXX`. This is valid in a string of JSON and of FEEL, and both have such
/// characters nowhere else.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_unsafe_char(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out += &format!("\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}
