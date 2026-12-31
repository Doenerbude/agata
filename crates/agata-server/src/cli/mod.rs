//! Commands without a configuration and a database (API-9, ADR-0051): `check` and
//! `feel` work alone, the others ask a server through the public REST API (ADR-0076).
//! `docs/cli.md` describes their output and exit codes, which are public interfaces.

mod address;
mod answer;
mod check;
mod deploy;
mod exchange;
mod feel;
mod message;
mod query;
mod server;
mod start;
mod variables;

use std::borrow::Cow;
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
pub use deploy::DeployArgs;
pub use feel::FeelArgs;
pub use message::MessageArgs;
pub use query::{InstanceArgs, InstancesArgs, TasksArgs};
pub use start::StartArgs;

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
    exit: u8,
    /// What stderr says if the text cannot be written: a server has done something, or
    /// nobody knows. Each line begins with fixed text.
    unwritten: Vec<String>,
}

impl Report {
    /// What was checked has errors if it is not `valid`.
    fn new(text: String, valid: bool) -> Self {
        let exit = u8::from(!valid);
        Self {
            text,
            exit,
            unwritten: Vec::new(),
        }
    }
}

/// Why a command has no result.
enum Failure {
    /// An argument has an unusable value; [`usage_error`] reports the others.
    Usage(String),
    /// A file cannot be read, or the output cannot be written.
    Io(String),
    /// A mistake in Agata, not in the input.
    Internal(String),
    /// The server has not done it, or nobody knows. Each line begins with fixed text.
    Server { exit: u8, lines: Vec<String> },
}

pub fn check(args: &CheckArgs) -> ExitCode {
    finish(check::run(args))
}

pub fn feel(args: &FeelArgs) -> ExitCode {
    finish(feel::run(args))
}

pub fn deploy(args: &DeployArgs) -> ExitCode {
    finish(deploy::run(args))
}

pub fn start(args: &StartArgs) -> ExitCode {
    finish(start::run(args))
}

pub fn message(args: &MessageArgs) -> ExitCode {
    finish(message::run(args))
}

pub fn instances(args: &InstancesArgs) -> ExitCode {
    finish(query::instances(args))
}

pub fn instance(args: &InstanceArgs) -> ExitCode {
    finish(query::instance(args))
}

pub fn tasks(args: &TasksArgs) -> ExitCode {
    finish(query::tasks(args))
}

fn finish(result: Result<Report, Failure>) -> ExitCode {
    let (code, message, more) = match result {
        Ok(report) => match io::stdout().lock().write_all(report.text.as_bytes()) {
            Ok(()) => return ExitCode::from(report.exit),
            // The reader has seen enough, as in `agata check … | head -1`.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                return ExitCode::from(report.exit);
            }
            Err(error) => {
                let message = format!("cannot write the result: {error}");
                (IO, message, report.unwritten)
            }
        },
        Err(Failure::Usage(message)) => (USAGE, message, Vec::new()),
        Err(Failure::Io(message)) => (IO, message, Vec::new()),
        Err(Failure::Internal(message)) => (IO, format!("internal error: {message}"), Vec::new()),
        Err(Failure::Server { exit, lines }) => {
            lines.iter().for_each(|line| complain(line));
            return ExitCode::from(exit);
        }
    };
    complain(&format!("error: {message}"));
    more.iter().for_each(|line| complain(line));
    ExitCode::from(code)
}

/// Writes one line to stderr.
fn complain(line: &str) {
    // There is nowhere left to report a closed stderr.
    let _ = writeln!(io::stderr(), "{}", escape(&words_without_credentials(line)));
}

/// Reports arguments that clap rejects. Its message repeats them, and only its
/// own line breaks may reach the output, so it is built again from escaped
/// arguments.
pub fn usage_error<C: clap::Parser>(args: &[OsString]) -> ExitCode {
    let args = args
        .iter()
        .map(|arg| escape(&without_credentials(&arg.to_string_lossy())));
    let message = match C::try_parse_from(args) {
        Err(error) if error.use_stderr() => error.to_string(),
        // Escaping has made them valid, for example if they were not UTF-8.
        _ => "error: an argument contains characters that are not allowed".to_owned(),
    };
    message.lines().for_each(complain);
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
            without_credentials(&name(path))
        ))),
    }
}

/// An argument without the user and the password of an address, which may be in the
/// wrong place. Messages repeat arguments, and they can end in a log.
///
/// Without a scheme, only a colon tells `user:password@host` from an e-mail address,
/// which stays as it is.
fn without_credentials(argument: &str) -> Cow<'_, str> {
    let Some((before, host)) = argument.rsplit_once('@') else {
        return argument.into();
    };
    // Behind quotes and the name of an option.
    let mut start = before.len() - before.trim_start_matches(['\'', '"', '`', '(']).len();
    if before[start..].starts_with('-') {
        start += before[start..].find('=').map_or(0, |at| at + 1);
    }
    let is_scheme = |text: &str| {
        let is_part = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
        !text.is_empty() && text.chars().all(is_part)
    };
    let is_drive = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_alphabetic()) && text[1..].starts_with(":\\")
    };
    match before[start..].split_once("://") {
        Some((scheme, _)) if is_scheme(scheme) => start += scheme.len() + 3,
        // The path of a file on Windows.
        _ if is_drive(&before[start..]) => return argument.into(),
        _ if before[start..].contains(':') => {}
        _ => return argument.into(),
    }
    format!("{}…@{host}", &argument[..start]).into()
}

/// [`without_credentials`] for each word of a text that is more than one argument.
fn words_without_credentials(text: &str) -> String {
    let words = text.split_inclusive(char::is_whitespace);
    words.map(without_credentials).collect()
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

#[cfg(test)]
mod tests {
    use super::{without_credentials, words_without_credentials};

    #[test]
    fn only_credentials_are_hidden() {
        for (argument, shown) in [
            ("http://ada:pw@h:1/x", "http://…@h:1/x"),
            ("http://pw@h", "http://…@h"),
            ("ada:pw@h", "…@h"),
            ("ada:p@w:/ x@h", "…@h"),
            ("ada:p://w@h", "…@h"),
            ("http:ada:pw@h", "…@h"),
            ("--serve=ada:pw@h", "--serve=…@h"),
            ("--serve=http://ada:p=w@h", "--serve=http://…@h"),
            ("'http://ada:p'w@h'", "'http://…@h'"),
            ("ada@example.com", "ada@example.com"),
            ("http://h:1/x", "http://h:1/x"),
            ("C:\\p\\@scope\\a.bpmn", "C:\\p\\@scope\\a.bpmn"),
            ("@\"2026-01-02T03:04:05\"", "@\"2026-01-02T03:04:05\""),
            ("", ""),
        ] {
            assert_eq!(without_credentials(argument), shown);
            // Messages are cleaned more than once.
            assert_eq!(without_credentials(shown), shown);
        }
        assert_eq!(
            words_without_credentials("at 10:30 a@b said 'ada:pw@h'  to http://x/a:b"),
            "at 10:30 a@b said '…@h'  to http://x/a:b"
        );
    }
}
