//! Commands that work without a configuration, a database and a running engine
//! (API-9, ADR-0051). `docs/cli.md` describes their output and exit codes,
//! which are public interfaces.

mod check;
mod feel;
mod variables;

use std::ffi::OsString;
use std::fmt::Display;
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

/// Longest output in bytes, before [`escape`]. The weight of a value does not
/// limit its text: a number weighs 16 bytes and can have thousands of digits.
const MAX_OUTPUT: usize = 16 * 1024 * 1024;

const USAGE: u8 = 2;
/// Also for a mistake in Agata: the input was not judged (ADR-0050).
const IO: u8 = 3;

/// What a command prints to stdout.
struct Report {
    text: String,
    /// Whether there are no errors.
    valid: bool,
}

/// Why a command has no result.
enum Failure {
    /// An argument has an unusable value; [`usage_error`] reports the others.
    Usage(String),
    /// A file cannot be read, or the output cannot be written.
    Io(String),
    /// A mistake in Agata, not in the input.
    Internal(String),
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
            Err(error) => (IO, format!("cannot write the result: {error}")),
        },
        Err(Failure::Usage(message)) => (USAGE, message),
        Err(Failure::Io(message)) => (IO, message),
        Err(Failure::Internal(message)) => (IO, format!("internal error: {message}")),
    };
    // There is nowhere left to report a closed stderr.
    let _ = writeln!(io::stderr(), "error: {}", escape(&message));
    ExitCode::from(code)
}

/// Reports arguments that clap rejects. Its message repeats them, and only its
/// own line breaks may reach the output, so it is built again from escaped
/// arguments.
pub fn usage_error<C: clap::Parser>(args: &[OsString]) -> ExitCode {
    let args = args.iter().map(|arg| escape(&arg.to_string_lossy()));
    let message = match C::try_parse_from(args) {
        Err(error) if error.use_stderr() => error.to_string(),
        // Escaping has made them valid, for example if they were not UTF-8.
        _ => "error: an argument contains characters that are not allowed".to_owned(),
    };
    for line in message.lines() {
        // There is nowhere left to report a closed stderr.
        let _ = writeln!(io::stderr(), "{}", escape(line));
    }
    ExitCode::from(USAGE)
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
        Err(error) => Err(Failure::Io(format!(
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
    /// One escaped line, like the `Display` of [`Diagnostic`].
    fn to_text(&self) -> String {
        let mut line = format!("{}[{}]", self.severity, self.code);
        match (self.line, self.column) {
            (Some(at), Some(column)) => line += &format!(" at {at}:{column}"),
            (Some(at), None) => line += &format!(" at {at}"),
            _ => {}
        }
        if let Some(element) = &self.element {
            line += &format!(" (element '{element}')");
        }
        line += &format!(": {}", self.message);
        escape(&line) + "\n"
    }
}

fn is_valid(problems: &[Problem]) -> bool {
    problems.iter().all(|p| p.severity != Severity::Error)
}

/// The output does not fit into [`MAX_OUTPUT`].
struct TooLong;

impl From<TooLong> for Failure {
    fn from(_: TooLong) -> Self {
        Self::Io(format!("the output is longer than {MAX_OUTPUT} bytes"))
    }
}

/// Collects output and fails before it gets longer than [`MAX_OUTPUT`].
#[derive(Default)]
struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_OUTPUT - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `value` as one escaped line. Only the limit makes this fail.
fn to_line(value: &impl Display) -> Result<String, TooLong> {
    let mut output = Output::default();
    write!(output, "{value}").map_err(|_| TooLong)?;
    line(output)
}

/// `value` as one escaped line of JSON. Only the limit makes this fail.
fn to_json(value: &impl Serialize) -> Result<String, TooLong> {
    let mut output = Output::default();
    serde_json::to_writer(&mut output, value).map_err(|_| TooLong)?;
    line(output)
}

fn line(output: Output) -> Result<String, TooLong> {
    let text = String::from_utf8(output.0).map_err(|_| TooLong)?;
    Ok(escape(&text) + "\n")
}

/// Writes characters that could control a terminal or are invisible as
/// `\uXXXX`, and a `#` before another `#` too, because CI systems look for
/// commands such as `##[…]` anywhere in a line. This is valid in a string of
/// JSON and of FEEL, and both have such characters nowhere else.
///
/// The other form of a command, `::…`, counts only at the start of a line. No
/// line of the output starts with text from outside.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_unsafe_char(c) || (c == '#' && chars.peek() == Some(&'#')) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out += &format!("\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}
