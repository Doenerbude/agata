//! What the commands for a server have in common: its address, when a request is sent
//! again, and errors (ADR-0076).

use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::http::Method;
use rustls::ClientConfig;
use serde::de::DeserializeOwned;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;
use tokio::runtime::{Builder, Runtime};
use tokio::time::Instant;

use super::address::Address;
use super::answer::{Diagnostic, Object};
use super::exchange::{Failed, MAX_ANSWER, Message, Reply, exchange, tls};
use super::{Failure, JSON_VERSION, MAX_OUTPUT, Report, TooLong, escape, to_json};

const DEFAULT_ADDRESS: &str = "http://127.0.0.1:8080";

/// The server has refused the request, or a file cannot be sent: nothing has changed.
const REFUSED: u8 = 1;
const NOT_REACHABLE: u8 = 4;
/// The server cannot do it, or it is no Agata.
const FAILED: u8 = 5;
/// The change may have happened.
const UNKNOWN: u8 = 6;

/// How often a request is sent at most, and the first pause. Each pause is twice as
/// long as the one before.
const ATTEMPTS: u32 = 5;
const PAUSE: Duration = Duration::from_millis(250);

/// The longest pause that a server can ask for.
const MAX_PAUSE: Duration = Duration::from_secs(5);

/// The longest text of an error in bytes, and the longest name in it.
const MAX_MESSAGE: usize = 4096;
const MAX_NAME: usize = 256;

/// The longest request that a server accepts, in bytes. A server that refuses a longer
/// one closes the connection, and its answer can get lost with it.
const MAX_REQUEST: usize = 16 * 1024 * 1024;

/// The most problems of models that are written as text.
const MAX_PROBLEMS: usize = 1000;

const NOT_REACHABLE_CODE: &str = "server-not-reachable";
const UNUSABLE_CODE: &str = "unusable-answer";
const UNKNOWN_CODE: &str = "unknown-result";

/// The environment variables are not read by clap, which would show their values in the
/// help.
#[derive(clap::Args)]
pub(super) struct ServerArgs {
    /// Address of the server, without a user or a password
    /// [env: AGATA_SERVER] [default: http://127.0.0.1:8080]
    #[arg(long, value_name = "URL")]
    server: Option<String>,
    /// File with certificates in PEM form that https trusts, too
    /// [env: AGATA_CA_FILE]
    #[arg(long, value_name = "FILE")]
    ca_file: Option<PathBuf>,
    /// How long the command may take, with all repeated requests
    #[arg(long, value_name = "SECONDS", default_value_t = 60, value_parser = clap::value_parser!(u16).range(1..=3600))]
    timeout: u16,
    /// Print JSON for programs
    #[arg(long)]
    pub json: bool,
}

/// For requests that change something.
#[derive(clap::Args)]
pub(super) struct KeyArgs {
    /// Key that makes it safe to run the same command again within 24 hours: nothing
    /// happens twice. By default, each run has a new one
    #[arg(long, value_name = "KEY")]
    idempotency_key: Option<String>,
}

impl KeyArgs {
    pub fn get(&self) -> Result<String, Failure> {
        let Some(key) = &self.idempotency_key else {
            return Ok(agata_engine::id::new_id().to_string());
        };
        if (1..=255).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Ok(key.clone());
        }
        Err(Failure::Usage(
            "--idempotency-key needs 1 to 255 visible ASCII characters".into(),
        ))
    }
}

/// Why a command for a server has no result.
pub(super) enum Stop {
    /// Before anything was sent.
    Local(Failure),
    Server(Box<ServerError>),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Local(failure)
    }
}

impl From<TooLong> for Stop {
    fn from(error: TooLong) -> Self {
        Self::Local(error.into())
    }
}

/// An error in the form of the JSON output. New fields can come.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ServerError {
    #[serde(skip)]
    exit: u8,
    code: String,
    message: String,
    status: Option<u16>,
    element_id: Option<String>,
    cause: Option<String>,
    diagnostics: Vec<Object<Diagnostic>>,
    /// To run the same command again.
    idempotency_key: Option<String>,
}

impl Serialize for Object<Diagnostic> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(serializer)
    }
}

impl ServerError {
    fn new(exit: u8, code: &str, message: impl Into<String>) -> Self {
        Self {
            exit,
            code: cut(code.to_owned(), MAX_NAME),
            message: cut(message.into(), MAX_MESSAGE),
            status: None,
            element_id: None,
            cause: None,
            diagnostics: Vec::new(),
            idempotency_key: None,
        }
    }

    /// Something that is not sent.
    pub fn of_input(code: &str, message: String) -> Stop {
        Stop::Server(Box::new(Self::new(REFUSED, code, message)))
    }

    fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    fn lines(&self) -> Vec<String> {
        let mut line = format!("error[{}]", self.code);
        match (&self.element_id, &self.cause) {
            (Some(element), Some(cause)) => line += &format!(" (element '{element}', {cause})"),
            (Some(element), None) => line += &format!(" (element '{element}')"),
            (None, Some(cause)) => line += &format!(" ({cause})"),
            (None, None) => {}
        }
        let mut lines = vec![line + ": " + &self.message];
        let shown = self.diagnostics.iter().take(MAX_PROBLEMS);
        lines.extend(shown.map(|diagnostic| cut(diagnostic.value.to_text(), MAX_MESSAGE)));
        if self.diagnostics.len() > MAX_PROBLEMS {
            lines.push("note: there are more problems, which --json shows".into());
        }
        if let (UNKNOWN, Some(key)) = (self.exit, &self.idempotency_key) {
            lines.push(format!(
                "note: run the same command again within 24 hours with --idempotency-key {key}: nothing happens twice"
            ));
        }
        lines
    }
}

fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max));
        text.push('…');
    }
    text
}

/// The errors of the API. Only the code is needed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Problem {
    code: String,
    #[serde(default)]
    detail: String,
    element_id: Option<String>,
    cause: Option<String>,
    #[serde(default)]
    diagnostics: Vec<Object<Diagnostic>>,
}

pub(super) struct Server {
    address: Address,
    tls: Option<Arc<ClientConfig>>,
    timeout: u16,
    deadline: Instant,
    /// Never dropped: that would wait for the search for the address of a host, which has
    /// no timeout. The process ends after the command.
    runtime: ManuallyDrop<Runtime>,
}

/// What one attempt says about the next one and about the change.
struct Attempt {
    error: Box<ServerError>,
    /// The server may have carried it out.
    maybe_done: bool,
    /// Another attempt can help, after this pause if the server has named one.
    again: Option<Option<Duration>>,
}

impl Server {
    pub fn new(args: &ServerArgs) -> Result<Self, Failure> {
        let address = match &args.server {
            Some(address) => address.clone(),
            None => match variable("AGATA_SERVER") {
                // Not UTF-8 is no address, either.
                Some(address) => address.into_string().unwrap_or_default(),
                None => DEFAULT_ADDRESS.to_owned(),
            },
        };
        let address = Address::parse(&address)?;
        let ca_file = args
            .ca_file
            .clone()
            .or_else(|| variable("AGATA_CA_FILE").map(PathBuf::from));
        let tls = match address.is_tls {
            true => Some(tls(ca_file.as_deref())?),
            false => None,
        };
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| Failure::Io(format!("cannot open connections: {error}")))?;
        Ok(Self {
            address,
            tls,
            timeout: args.timeout,
            deadline: Instant::now() + Duration::from_secs(args.timeout.into()),
            runtime: ManuallyDrop::new(runtime),
        })
    }

    /// Reads something, and says how many bytes it had.
    pub fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<(T, usize), Stop> {
        let message = Message {
            method: Method::GET,
            target: self.address.target(path, query),
            key: None,
            body: String::new(),
        };
        self.send(&message, 200, "")
    }

    /// Creates something. `what` completes "it is unknown whether the server has …".
    pub fn create<T: DeserializeOwned>(
        &self,
        path: &str,
        key: String,
        body: String,
        what: &str,
    ) -> Result<T, Stop> {
        if body.len() > MAX_REQUEST {
            let message = format!("the request is longer than {MAX_REQUEST} bytes");
            return Err(ServerError::of_input("request-too-large", message));
        }
        let message = Message {
            method: Method::POST,
            target: self.address.target(path, &[]),
            key: Some(key),
            body,
        };
        Ok(self.send(&message, 201, what)?.0)
    }

    /// Sends a message until there is an answer that the next attempt would not change.
    ///
    /// Repeating is always safe, because every change has a key. But once an attempt may
    /// have worked, only a success says what has happened: the first request can still be
    /// running while the second one fails.
    fn send<T: DeserializeOwned>(
        &self,
        message: &Message,
        success: u16,
        what: &str,
    ) -> Result<(T, usize), Stop> {
        let mut maybe_done = false;
        let mut pause = PAUSE;
        let mut left = ATTEMPTS;
        let mut error = loop {
            let sent = exchange(&self.address, self.tls.as_ref(), message, self.deadline);
            let attempt = match self.runtime.block_on(sent) {
                Ok(reply) => match self.judge(reply, success) {
                    Ok(value) => return Ok(value),
                    Err(attempt) => attempt,
                },
                // Nobody waits for a server that was never there.
                Err(Failed::NotSent(why)) => Attempt {
                    error: self.not_reachable(&why),
                    maybe_done: false,
                    again: (left < ATTEMPTS).then_some(None),
                },
                Err(Failed::Lost(why)) => Attempt {
                    error: self.not_reachable(&why),
                    maybe_done: true,
                    again: Some(None),
                },
                Err(Failed::Unusable(why)) => Attempt {
                    error: Box::new(ServerError::new(FAILED, UNUSABLE_CODE, why)),
                    maybe_done: true,
                    again: None,
                },
            };
            maybe_done |= attempt.maybe_done && message.key.is_some();
            left -= 1;
            let Some(wanted) = attempt.again.filter(|_| left > 0) else {
                break attempt.error;
            };
            let end =
                Instant::now() + wanted.map_or(pause, |wanted| wanted.clamp(pause, MAX_PAUSE));
            if end >= self.deadline {
                break attempt.error;
            }
            let pausing = async { tokio::time::sleep_until(end).await };
            self.runtime.block_on(pausing);
            pause *= 2;
        };
        if maybe_done {
            let last = format!("{}: {}", error.code, error.message);
            let status = error.status;
            let message = format!("it is unknown whether the server has {what}. {last}");
            *error = ServerError::new(UNKNOWN, UNKNOWN_CODE, message);
            error.status = status;
        }
        error.idempotency_key = message.key.clone();
        Err(Stop::Server(error))
    }

    fn not_reachable(&self, why: &str) -> Box<ServerError> {
        let mut message = format!("the server at {} cannot be reached: {why}", self.address);
        if Instant::now() >= self.deadline {
            let s = if self.timeout == 1 { "" } else { "s" };
            message += &format!(" (--timeout is {} second{s})", self.timeout);
        }
        Box::new(ServerError::new(NOT_REACHABLE, NOT_REACHABLE_CODE, message))
    }

    fn judge<T: DeserializeOwned>(
        &self,
        reply: Reply,
        success: u16,
    ) -> Result<(T, usize), Attempt> {
        let status = reply.status;
        let unusable = |why: String, maybe_done, again: bool| Attempt {
            error: Box::new(ServerError::new(FAILED, UNUSABLE_CODE, why).with_status(status)),
            maybe_done,
            again: again.then_some(reply.retry_after),
        };
        if status == success {
            return match serde_json::from_slice(&reply.body) {
                Ok(value) => Ok((value, reply.body.len())),
                Err(_) => Err(unusable(
                    "the answer is not one of Agata".into(),
                    true,
                    false,
                )),
            };
        }
        let problem = match reply.is_problem && status >= 400 {
            true => serde_json::from_slice::<Problem>(&reply.body).ok(),
            false => None,
        };
        let Some(problem) = problem else {
            let mut why = format!("the answer with the status {status} is not one of Agata");
            if (300..400).contains(&status) {
                why += ", and redirects are not followed: use the address that it leads to";
            }
            // A proxy may have passed the request on.
            let is_from_proxy = matches!(status, 502..=504);
            return Err(unusable(why, !(300..500).contains(&status), is_from_proxy));
        };
        let is_unknown = problem.code == UNKNOWN_CODE;
        let exit = if status < 500 { REFUSED } else { FAILED };
        let mut error = ServerError::new(exit, &problem.code, problem.detail).with_status(status);
        error.element_id = problem.element_id.map(|name| cut(name, MAX_NAME));
        error.cause = problem.cause.map(|name| cut(name, MAX_NAME));
        error.diagnostics = problem.diagnostics;
        Err(Attempt {
            error: Box::new(error),
            // Every other 503 says that nothing has changed (ADR-0068).
            maybe_done: status >= 500 && (status != 503 || is_unknown),
            again: (status == 503).then_some(reply.retry_after),
        })
    }
}

/// An environment variable that is not empty.
fn variable(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// The result of a command in the JSON output.
pub(super) struct Printed<'a> {
    /// The name of the field.
    pub name: &'static str,
    pub value: Option<&'a RawValue>,
    /// Only lists have a next page.
    pub next: Option<Option<&'a str>>,
    pub error: Option<&'a ServerError>,
}

impl Serialize for Printed<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &JSON_VERSION)?;
        map.serialize_entry("error", &self.error)?;
        map.serialize_entry(self.name, &self.value)?;
        if let Some(next) = self.next {
            map.serialize_entry("next", &next)?;
        }
        map.end()
    }
}

/// An error as JSON on stdout, or as text on stderr.
pub(super) fn report(
    result: Result<Report, Stop>,
    name: &'static str,
    is_list: bool,
    json: bool,
) -> Result<Report, Failure> {
    let error = match result {
        Ok(report) => return Ok(report),
        Err(Stop::Local(failure)) => return Err(failure),
        Err(Stop::Server(error)) => error,
    };
    let exit = error.exit;
    if !json {
        let lines = error.lines();
        return Err(Failure::Server { exit, lines });
    }
    let text = to_json(&Printed {
        name,
        value: None,
        next: is_list.then_some(None),
        error: Some(&error),
    })?;
    Ok(Report { text, exit })
}

/// The text output of a command. Every line begins with fixed text, see [`escape`].
#[derive(Default)]
pub(super) struct Lines {
    text: String,
    /// Before escapes.
    length: usize,
}

impl Lines {
    pub fn push(&mut self, line: &str) -> Result<(), TooLong> {
        self.length += line.len() + 1;
        if self.length > MAX_OUTPUT {
            return Err(TooLong);
        }
        self.text += &escape(line);
        self.text += "\n";
        Ok(())
    }

    pub fn done(self) -> Report {
        Report::new(self.text, true)
    }
}

/// Whether more bytes of answers can be kept.
pub(super) fn add_up(total: &mut usize, bytes: usize) -> Result<(), TooLong> {
    *total += bytes;
    if *total > MAX_ANSWER {
        return Err(TooLong);
    }
    Ok(())
}
