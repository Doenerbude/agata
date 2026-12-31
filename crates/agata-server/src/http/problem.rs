//! Errors as problem details (RFC 9457, ADR-0068 point 2).
//!
//! No text here comes from an error of the database or of the runtime: these are
//! only in the log, which the services and the shell of the commands write. The codes
//! and causes are public API and never renamed.

use agata_engine::core::{Cause, ExecutionError};
use agata_engine::model::diagnostics::quote;
use agata_engine::model::identifier::IdentifierError;
use agata_engine::runtime::{CommandError, DeployError, FileDiagnostics, LoadError};
use agata_engine::services::ServiceError;
use agata_engine::variable::ClientError;
use agata_store_pg::is_away;
use axum::http::header::{CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

/// The longest `detail` in bytes.
const MAX_DETAIL: usize = 1024;

const UNKNOWN_RESULT: &str = "unknown-result";
const TOO_MANY_LONG_POLLS: &str = "too-many-long-polls";

/// An error as `application/problem+json` (RFC 9457).
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = Problem)]
pub struct Details {
    /// The HTTP status.
    status: u16,
    /// A stable name for programs. New ones can come at any time.
    #[schema(value_type = String, example = "no-such-instance")]
    code: &'static str,
    /// The meaning of the status.
    #[schema(value_type = String)]
    title: &'static str,
    /// An explanation for people. It can change, and never has values of variables.
    detail: String,
    /// The element of the model with the error.
    #[serde(skip_serializing_if = "Option::is_none")]
    element_id: Option<String>,
    /// With the code `execution-failed`: what went wrong, as a stable name.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    cause: Option<&'static str>,
    /// With the code `invalid-model`: the problems of all files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<ModelDiagnostic>,
}

/// Why a request has failed.
#[derive(Debug)]
pub struct Problem(Box<Details>);

/// A problem of a model.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelDiagnostic {
    file: String,
    /// `error` or `warning`.
    #[schema(value_type = String)]
    severity: agata_engine::model::Severity,
    /// A stable name, as in `agata check`.
    #[schema(value_type = String)]
    code: agata_engine::model::Code,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    element_id: Option<String>,
    /// Counted from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<u32>,
}

pub fn diagnostics(files: Vec<FileDiagnostics>) -> Vec<ModelDiagnostic> {
    let of_file = |file: FileDiagnostics| {
        let name = file.file;
        file.diagnostics.into_iter().map(move |d| ModelDiagnostic {
            file: name.clone(),
            severity: d.severity,
            code: d.code,
            message: d.message,
            element_id: d.element_id,
            line: d.line,
            column: d.column,
        })
    };
    files.into_iter().flat_map(of_file).collect()
}

impl Problem {
    pub fn new(status: StatusCode, code: &'static str, detail: impl Into<String>) -> Self {
        let mut detail = detail.into();
        if detail.len() > MAX_DETAIL {
            detail.truncate(detail.floor_char_boundary(MAX_DETAIL));
            detail.push('…');
        }
        Self(Box::new(Details {
            status: status.as_u16(),
            code,
            title: status.canonical_reason().unwrap_or("Error"),
            detail,
            element_id: None,
            cause: None,
            diagnostics: Vec::new(),
        }))
    }

    #[cfg(test)]
    pub fn code(&self) -> &'static str {
        self.0.code
    }

    #[cfg(test)]
    pub fn detail(&self) -> &str {
        &self.0.detail
    }

    pub fn malformed(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "malformed-request", detail)
    }

    pub fn business_key(error: &IdentifierError) -> Self {
        let detail = format!("The business key cannot be used: {error}.");
        Self::new(StatusCode::BAD_REQUEST, "invalid-business-key", detail)
    }

    pub fn message_name(error: &IdentifierError) -> Self {
        let detail = format!("The name of the message cannot be used: {error}.");
        Self::new(StatusCode::BAD_REQUEST, "invalid-message-name", detail)
    }

    pub fn busy() -> Self {
        let detail = "The server is busy. This request has changed nothing; try again later, with the same Idempotency-Key if it has one.";
        Self::unavailable("busy", detail)
    }

    fn unavailable(code: &'static str, detail: &str) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, code, detail)
    }

    /// The details are in the log.
    pub fn internal() -> Self {
        let detail = "A mistake in Agata. The log of the server has the details.";
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal-error", detail)
    }

    fn unknown_result() -> Self {
        let detail = "The connection to the database was lost. The change may have happened: repeat the request with the same Idempotency-Key, or look before you repeat it without one.";
        Self::unavailable(UNKNOWN_RESULT, detail)
    }

    fn no_database() -> Self {
        let detail = "The database cannot be reached or does not answer. This request has changed nothing; try again later, with the same Idempotency-Key if it has one.";
        Self::unavailable("database-unavailable", detail)
    }

    fn of_database(is_away: bool) -> Self {
        if is_away {
            Self::no_database()
        } else {
            Self::internal()
        }
    }

    pub fn invalid_cursor() -> Self {
        let detail = "'after' is not a 'next' of this list with the same filters and order. Begin again with the first page.";
        Self::new(StatusCode::BAD_REQUEST, "invalid-cursor", detail)
    }

    fn not_on_this_node() -> Self {
        let detail = "This node cannot run the process, because of its version or its limits. This request has changed nothing; another node may be able to, with the same Idempotency-Key if it has one.";
        Self::unavailable("node-cannot-run", detail)
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        // Never fails: nothing in it is a map or can refuse.
        let body = serde_json::to_vec(&self.0).unwrap_or_default();
        let mut response = (status, body).into_response();
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        // Whoever repeats a change without looking could do it twice.
        if status == StatusCode::SERVICE_UNAVAILABLE && self.0.code != UNKNOWN_RESULT {
            // The places of long polls are not free again soon.
            let seconds = match self.0.code {
                TOO_MANY_LONG_POLLS => "5",
                _ => "1",
            };
            headers.insert(RETRY_AFTER, HeaderValue::from_static(seconds));
        }
        response
    }
}

/// The messages have no values.
impl From<ClientError> for Problem {
    fn from(error: ClientError) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid-variable",
            error.to_string(),
        )
    }
}

impl From<ServiceError> for Problem {
    fn from(error: ServiceError) -> Self {
        let not_found = |code, detail: String| Self::new(StatusCode::NOT_FOUND, code, detail);
        match error {
            ServiceError::NoSuchDefinition => not_found(
                "no-such-definition",
                "There is no such process definition.".into(),
            ),
            ServiceError::NoSuchPlace => Self::invalid_cursor(),
            ServiceError::NoSuchInstance(id) => not_found(
                "no-such-instance",
                format!("There is no process instance {id}, or it has ended."),
            ),
            ServiceError::NoSuchTask(id) => not_found(
                "no-such-task",
                format!("There is no task {id}, or it is done."),
            ),
            ServiceError::NoSuchJob(id) => not_found(
                "no-such-job",
                format!("There is no job {id}, or it is done."),
            ),
            ServiceError::NotLocked(id) => Self::new(
                StatusCode::CONFLICT,
                "task-not-locked",
                format!(
                    "This worker does not hold the lock of the task {id}: another worker has it, or nobody. Nothing has changed."
                ),
            ),
            ServiceError::LockExpired(id) => Self::new(
                StatusCode::CONFLICT,
                "lock-expired",
                format!(
                    "The lock of the task {id} has expired, so it cannot be extended. The task can still be completed until another worker gets it."
                ),
            ),
            ServiceError::NoReceiver => not_found(
                "no-receiver",
                "Nothing that fits waits for this message. Nothing has changed; if its receiver comes later, send the message again.".into(),
            ),
            ServiceError::SeveralReceivers => Self::new(
                StatusCode::CONFLICT,
                "several-receivers",
                "More than one that fits waits for this message. Nothing has changed; give more, such as the business key or the ID of the process instance.",
            ),
            ServiceError::TooManyCandidates { max } => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "too-many-candidates",
                format!(
                    "More than {max} have the name of this message, and as many each value that it gives. Nothing has changed; give a value that fewer share, or the ID of the process instance."
                ),
            ),
            ServiceError::MessageName(error) => Self::message_name(&error),
            ServiceError::BusinessKey(error) => Self::business_key(&error),
            ServiceError::VariableName(error) => Cause::VariableName(error).into(),
            ServiceError::TooManyCorrelationVariables { max } => Self::malformed(format!(
                "'correlationVariables' and 'localCorrelationVariables' have more than {max} variables together."
            )),
            ServiceError::TooManyWaiting => Self::unavailable(
                TOO_MANY_LONG_POLLS,
                "Too many requests wait for tasks. There is no task now; try again later, or without waiting.",
            ),
            ServiceError::KeyReused => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "idempotency-key-reused",
                "The Idempotency-Key was used for a request with another method, address or body. This request has changed nothing.",
            ),
            // The answer of the faster request has expired since then.
            ServiceError::Busy | ServiceError::KeyUsed => Self::busy(),
            ServiceError::NotOnThisNode => Self::not_on_this_node(),
            ServiceError::Command(error) => error.into(),
            ServiceError::Deploy(error) => error.into(),
            ServiceError::Db(error) => Self::of_database(is_away(&error)),
            _ => Self::internal(),
        }
    }
}

impl From<CommandError> for Problem {
    fn from(error: CommandError) -> Self {
        use agata_engine::runtime::RuntimeError;
        use agata_store_pg::StoreError;

        match error {
            CommandError::NoSuchInstance(id) => ServiceError::NoSuchInstance(id).into(),
            CommandError::NoSuchTask(id) => ServiceError::NoSuchTask(id).into(),
            CommandError::NotLocked(id) => ServiceError::NotLocked(id).into(),
            CommandError::Busy | CommandError::SlowInstance { .. } => Self::busy(),
            CommandError::ShuttingDown => Self::unavailable(
                "shutting-down",
                "The server is shutting down. This request has changed nothing; try again later, with the same Idempotency-Key if it has one.",
            ),
            CommandError::Definition(error) => error.into(),
            CommandError::Execution(error) => (*error).into(),
            CommandError::NotCompiled(_) | CommandError::TooLargeForNode { .. } => {
                Self::not_on_this_node()
            }
            CommandError::TooLarge { .. } => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "instance-too-large",
                "The process instance would need more memory than the server allows. This request has changed nothing.",
            ),
            CommandError::Runtime(
                RuntimeError::Db(error)
                | RuntimeError::Store(StoreError::Db(error) | StoreError::Begin(error)),
            ) => Self::of_database(is_away(&error)),
            CommandError::Timeout => Self::no_database(),
            CommandError::UnknownResult => Self::unknown_result(),
            _ => Self::internal(),
        }
    }
}

impl From<LoadError> for Problem {
    fn from(error: LoadError) -> Self {
        use agata_engine::core::DecodeError;

        match error {
            LoadError::NotFound(_) => ServiceError::NoSuchDefinition.into(),
            LoadError::Busy | LoadError::Timeout => Self::busy(),
            LoadError::Tenant(_) => Self::not_on_this_node(),
            LoadError::Unusable { cause, .. }
                if matches!(
                    *cause,
                    DecodeError::Format { .. } | DecodeError::TimeZone { .. }
                ) =>
            {
                Self::not_on_this_node()
            }
            LoadError::Db(error) => Self::of_database(is_away(&error)),
            _ => Self::internal(),
        }
    }
}

/// The error is about a text of the request.
impl From<Cause> for Problem {
    fn from(cause: Cause) -> Self {
        ExecutionError {
            element: None,
            cause,
        }
        .into()
    }
}

/// The messages have no values of variables.
impl From<ExecutionError> for Problem {
    fn from(error: ExecutionError) -> Self {
        let cause = match &error.cause {
            Cause::BusinessKey(error) => return Self::business_key(error),
            Cause::VariableName(_) => {
                let detail = error.cause.to_string();
                return Self::new(StatusCode::BAD_REQUEST, "invalid-variable", detail);
            }
            Cause::NotSupported(_) => "not-supported",
            Cause::TooManyElements { .. } => "too-many-elements",
            Cause::TooMuchWritten { .. } => "too-much-written",
            Cause::TooManyWaiting { .. } => "too-many-waiting",
            Cause::TooManyVariables { .. } => "too-many-variables",
            Cause::Condition { .. } => "condition",
            Cause::Mapping { .. } => "mapping",
            Cause::Field { .. } => "task-field",
            Cause::NoMatchingFlow => "no-matching-flow",
            Cause::Variable { .. } => "variable",
            // The command does not fit the state, which no request can cause.
            _ => {
                let element = error.element.as_deref().map(quote);
                tracing::error!(element, cause = %error.cause, "a command does not fit its process instance");
                return Self::internal();
            }
        };
        let detail = format!("{}. This request has changed nothing.", error.cause);
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        let mut problem = Self::new(status, "execution-failed", detail);
        problem.0.element_id = error.element;
        problem.0.cause = Some(cause);
        problem
    }
}

impl From<DeployError> for Problem {
    fn from(error: DeployError) -> Self {
        match error {
            DeployError::Name(_)
            | DeployError::NoFiles
            | DeployError::TooManyFiles { .. }
            | DeployError::TooManyProcesses { .. }
            | DeployError::FileName { .. }
            | DeployError::SameFileName(_) => Self::new(
                StatusCode::BAD_REQUEST,
                "invalid-deployment",
                error.to_string(),
            ),
            DeployError::TooLarge { .. } => Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request-too-large",
                error.to_string(),
            ),
            DeployError::Rejected(files) => {
                let mut problem = Self::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid-model",
                    "The deployment has files with errors. Nothing was deployed.",
                );
                problem.0.diagnostics = diagnostics(files);
                problem
            }
            DeployError::Busy => Self::busy(),
            DeployError::Timeout => Self::no_database(),
            DeployError::UnknownResult => Self::unknown_result(),
            DeployError::Db(error) => Self::of_database(is_away(&error)),
            _ => Self::internal(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use agata_engine::core::{Cause, Direction, ExecutionError, Field, MappingError};
    use agata_engine::expr::ExprError;
    use agata_engine::model::identifier::IdentifierError;
    use agata_engine::variable::VariableError;
    use uuid::Uuid;

    use super::Problem;

    /// The names are public and never change. Clients find them in `docs/api.md`.
    #[test]
    fn every_cause_has_its_name() {
        let max = 5;
        let name = || "a".to_owned();
        let error = || ExprError::NotCompiled;
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api.md");
        let docs = std::fs::read_to_string(docs).expect("docs/api.md");
        for (cause, code, expected) in [
            (
                Cause::NotSupported("a"),
                "execution-failed",
                Some("not-supported"),
            ),
            (
                Cause::TooManyElements { max },
                "execution-failed",
                Some("too-many-elements"),
            ),
            (
                Cause::TooMuchWritten { max },
                "execution-failed",
                Some("too-much-written"),
            ),
            (
                Cause::TooManyWaiting { max },
                "execution-failed",
                Some("too-many-waiting"),
            ),
            (
                Cause::TooManyVariables {
                    variable: name(),
                    max,
                },
                "execution-failed",
                Some("too-many-variables"),
            ),
            (
                Cause::Condition {
                    flow: name(),
                    error: error(),
                },
                "execution-failed",
                Some("condition"),
            ),
            (
                Cause::Mapping {
                    direction: Direction::Input,
                    parameter: name(),
                    error: MappingError::Expression(error()),
                },
                "execution-failed",
                Some("mapping"),
            ),
            (
                Cause::Field {
                    field: Field::Assignee,
                    error: error(),
                },
                "execution-failed",
                Some("task-field"),
            ),
            (
                Cause::NoMatchingFlow,
                "execution-failed",
                Some("no-matching-flow"),
            ),
            (
                Cause::Variable {
                    name: name(),
                    error: VariableError::DuplicateKey,
                },
                "execution-failed",
                Some("variable"),
            ),
            (
                Cause::BusinessKey(IdentifierError::Empty),
                "invalid-business-key",
                None,
            ),
            (
                Cause::VariableName(IdentifierError::Empty),
                "invalid-variable",
                None,
            ),
            // No request can cause these.
            (
                Cause::StartUser(IdentifierError::Empty),
                "internal-error",
                None,
            ),
            (Cause::AlreadyStarted, "internal-error", None),
            (Cause::NotRunning, "internal-error", None),
            (
                Cause::NoSuchElementInstance(Uuid::nil()),
                "internal-error",
                None,
            ),
            (Cause::WrongKind { expected: "a" }, "internal-error", None),
            (Cause::DamagedJoin, "internal-error", None),
            (Cause::LeftBehind(Uuid::nil()), "internal-error", None),
        ] {
            let text = cause.to_string();
            let problem = Problem::from(ExecutionError {
                element: None,
                cause,
            });
            assert_eq!(
                (problem.code(), problem.0.cause),
                (code, expected),
                "{text}"
            );
            for documented in [Some(code), expected].into_iter().flatten() {
                assert!(docs.contains(&format!("`{documented}`")), "{documented}");
            }
        }
    }
}
