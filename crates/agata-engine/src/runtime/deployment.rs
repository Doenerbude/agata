//! Deploying process models: all files or none (DEP-1 to DEP-3, ADR-0063).
//!
//! Files are untrusted. They are checked and compiled before a connection is
//! used. Then a lock of the database lets one deployment after another give out
//! versions, also among several nodes.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_model::identifier::{self, IdentifierError};
use agata_model::model::{Behavior, BusinessRule, GatewayKind};
use agata_model::{Code, CompiledProcess, Diagnostic, ParseOptions, Severity, parse_bpmn};
use agata_store_pg::Pool;
use agata_store_pg::definition as rows;
use sqlx::{Connection, PgConnection, PgTransaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout, timeout_at};
use uuid::Uuid;

use crate::Clock;
use crate::core::{DecodeError, Definition, DefinitionError, EncodeError, MAX_STORED_LEN};
use crate::expr::{ExprOptions, compile_processes};
use crate::id::new_id;

/// How long the database may take to store a deployment once it has the lock, and
/// again to commit it. Afterwards the connection is closed, which frees the lock.
const STORE_LIMIT: Duration = Duration::from_secs(40);

/// How a node checks and stores deployments.
#[derive(Debug, Clone)]
pub struct DeploymentOptions {
    /// The limits for one file, and how to treat Java delegates.
    pub parse: ParseOptions,
    /// The limits for the expressions of one file (ADR-0046), the default time
    /// zone, and `strict_expressions`.
    pub expressions: ExprOptions,
    /// Files in one deployment; 100 by default.
    pub max_files: usize,
    /// Size of all files together in bytes; 16 MiB by default.
    pub max_total_size: usize,
    /// Length of the names of the deployment and its files in bytes; 255 by
    /// default.
    pub max_name_len: usize,
    /// How long a deployment waits for others before it is [`DeployError::Busy`];
    /// 10 s by default.
    pub max_wait: Duration,
}

impl Default for DeploymentOptions {
    fn default() -> Self {
        Self {
            parse: ParseOptions::default(),
            expressions: ExprOptions::default(),
            max_files: 100,
            max_total_size: 16 * 1024 * 1024,
            max_name_len: 255,
            max_wait: Duration::from_secs(10),
        }
    }
}

/// Models that are deployed together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDeployment {
    pub name: String,
    pub files: Vec<ModelFile>,
}

/// A BPMN file. It is stored byte for byte.
#[derive(Clone, PartialEq, Eq)]
pub struct ModelFile {
    pub name: String,
    pub content: Vec<u8>,
}

/// Shows only the size of the content.
impl fmt::Debug for ModelFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelFile")
            .field("name", &self.name)
            .field("bytes", &self.content.len())
            .finish_non_exhaustive()
    }
}

/// A deployment that is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    pub id: Uuid,
    /// In the order of the files, and of the processes in them.
    pub definitions: Vec<DeployedDefinition>,
    /// The files that have warnings.
    pub warnings: Vec<FileDiagnostics>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployedDefinition {
    pub id: Uuid,
    pub key: String,
    /// Counts up from 1 for each key, also if the file is the same as before.
    pub version: i32,
    pub file: String,
}

/// The problems of one file, in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiagnostics {
    pub file: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Why nothing was deployed.
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum DeployError {
    #[error("the name of the deployment cannot be used: {0}")]
    Name(#[source] IdentifierError),
    #[error("a deployment needs at least one file")]
    NoFiles,
    #[error("the deployment has more than {max} files")]
    TooManyFiles { max: usize },
    #[error("the files of the deployment have more than {max} bytes together")]
    TooLarge { max: usize },
    /// Counted from 1.
    #[error("the name of file {number} cannot be used: {error}")]
    FileName {
        number: usize,
        error: IdentifierError,
    },
    #[error("the deployment has more than one file with the name '{}'", quote(.0))]
    SameFileName(String),
    /// At least one file has an error. These are the errors and warnings of all
    /// files that have any.
    #[error("the deployment has files with errors")]
    Rejected(Vec<FileDiagnostics>),
    /// The settings of this node do not allow any deployment.
    #[error("this node cannot deploy: {0}")]
    Settings(#[source] DefinitionError),
    /// A mistake in Agata, not in the file.
    #[error("the file '{}' cannot be stored: {error}", quote(.file))]
    NotStorable { file: String, error: EncodeError },
    /// Other deployments took too long. Trying again later can help.
    #[error("other deployments are running")]
    Busy,
    /// The database took too long. Nothing was stored.
    #[error("the database did not store the deployment in time")]
    Timeout,
    /// The connection was lost during the commit, so the deployment may be stored.
    #[error("it is not known whether the deployment was stored")]
    UnknownResult,
    /// A mistake in Agata. If it was in the last step, the deployment may be
    /// stored.
    #[error("the deployment has ended without a result")]
    Lost,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Only the message, as for [`StoreError`](agata_store_pg::StoreError), and the
/// diagnostics.
impl fmt::Debug for DeployError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeployError({self}")?;
        if let Self::Rejected(files) = self {
            write!(f, ": {files:?}")?;
        }
        f.write_str(")")
    }
}

/// Stores deployments, one after another. A node needs only one of these; clones
/// share the queue.
#[derive(Clone)]
pub struct Deployments {
    pool: Pool,
    clock: Arc<dyn Clock>,
    options: Arc<DeploymentOptions>,
    turn: Arc<Semaphore>,
}

impl Deployments {
    pub fn new(pool: Pool, clock: Arc<dyn Clock>, options: DeploymentOptions) -> Self {
        Self {
            pool,
            clock,
            options: Arc::new(options),
            turn: Arc::new(Semaphore::new(1)),
        }
    }

    /// Checks and stores all files, or nothing. Every process that is executable
    /// gets the next version of its key.
    ///
    /// Only one deployment of this node at a time is compiled or stored, in the
    /// order in which they came. The others wait without a connection. One that
    /// has its turn is finished, also if the caller gives up.
    ///
    /// # Errors
    ///
    /// A [`DeployError`]. Except for `UnknownResult` and `Lost`, nothing was
    /// stored.
    pub async fn deploy(&self, deployment: NewDeployment) -> Result<Deployed, DeployError> {
        self.options.check(&deployment)?;
        let deadline = Instant::now() + self.options.max_wait;
        let turn = match timeout_at(deadline, self.turn.clone().acquire_owned()).await {
            Ok(Ok(turn)) => turn,
            Ok(Err(_)) => return Err(DeployError::Lost),
            Err(_) => return Err(DeployError::Busy),
        };
        // Compiling does not count as waiting.
        let left = deadline.saturating_duration_since(Instant::now());
        let run = self.clone().run(deployment, left, turn);
        tokio::spawn(run).await.unwrap_or(Err(DeployError::Lost))
    }

    async fn run(
        self,
        deployment: NewDeployment,
        max_wait: Duration,
        _turn: OwnedSemaphorePermit,
    ) -> Result<Deployed, DeployError> {
        let options = self.options.clone();
        let prepare = move || prepare(deployment, &options);
        let prepared = tokio::task::spawn_blocking(prepare)
            .await
            .map_err(|_| DeployError::Lost)??;
        let deployed = self.store(&prepared, max_wait).await?;
        tracing::info!(
            deployment = %deployed.id,
            definitions = deployed.definitions.len(),
            "models deployed"
        );
        Ok(deployed)
    }

    async fn store(&self, new: &Prepared, max_wait: Duration) -> Result<Deployed, DeployError> {
        let deadline = Instant::now() + max_wait;
        let mut connection = match timeout_at(deadline, self.pool.acquire()).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(DeployError::Busy),
            Ok(connection) => connection?,
        };
        let (reusable, result) = self
            .store_on(&mut connection, new, deadline, max_wait)
            .await;
        if !reusable {
            // Closing it frees the lock.
            drop(connection.detach());
        }
        result
    }

    /// Also says whether the state of the connection is known.
    async fn store_on(
        &self,
        connection: &mut PgConnection,
        new: &Prepared,
        deadline: Instant,
        max_wait: Duration,
    ) -> (bool, Result<Deployed, DeployError>) {
        let inserted = async {
            let mut transaction = connection.begin().await?;
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.insert(&mut transaction, new, wait).await {
                Ok(deployed) => Ok((transaction, deployed)),
                Err(error) => {
                    // Frees the lock now, and not when the connection is used again.
                    let _ = transaction.rollback().await;
                    Err(error)
                }
            }
        };
        // The server itself ends the waiting. This is for one that is gone.
        match timeout(max_wait + STORE_LIMIT, inserted).await {
            Ok(Ok((transaction, deployed))) => {
                match timeout(STORE_LIMIT, transaction.commit()).await {
                    Ok(Ok(())) => (true, Ok(deployed)),
                    _ => (false, Err(DeployError::UnknownResult)),
                }
            }
            Ok(Err(error)) => (true, Err(error)),
            Err(_) => (false, Err(DeployError::Timeout)),
        }
    }

    /// Waits for the lock, and only then takes the time and the IDs, so they have
    /// the order of the versions.
    async fn insert(
        &self,
        transaction: &mut PgTransaction<'_>,
        new: &Prepared,
        max_wait: Duration,
    ) -> Result<Deployed, DeployError> {
        if !rows::lock_deployments(transaction, max_wait).await? {
            return Err(DeployError::Busy);
        }
        let id = new_id();
        let files: Vec<_> = new
            .files
            .iter()
            .map(|file| rows::File {
                id: new_id(),
                name: &file.name,
                content: &file.content,
            })
            .collect();
        let definitions = new
            .definitions
            .iter()
            .filter_map(|definition| {
                Some(rows::Definition {
                    id: new_id(),
                    file: files.get(definition.file)?.id,
                    key: &definition.key,
                    name: definition.name.as_deref(),
                    version_tag: definition.version_tag.as_deref(),
                    history_ttl_days: definition.history_ttl_days,
                    compiled: &definition.json,
                    format: definition.format,
                })
            })
            .collect();
        let row = rows::Deployment {
            id,
            name: &new.name,
            at: self.clock.now(),
            files,
            definitions,
        };
        let versions: HashMap<Uuid, i32> =
            rows::insert(transaction, &row).await?.into_iter().collect();
        let definitions = row
            .definitions
            .iter()
            .zip(&new.definitions)
            .filter_map(|(row, definition)| {
                Some(DeployedDefinition {
                    id: row.id,
                    key: definition.key.clone(),
                    version: *versions.get(&row.id)?,
                    file: new.files.get(definition.file)?.name.clone(),
                })
            })
            .collect::<Vec<_>>();
        if definitions.len() != new.definitions.len() {
            return Err(DeployError::Lost);
        }
        Ok(Deployed {
            id,
            definitions,
            warnings: new.warnings.clone(),
        })
    }
}

impl DeploymentOptions {
    /// What is cheap to check, before anything waits.
    fn check(&self, deployment: &NewDeployment) -> Result<(), DeployError> {
        let NewDeployment { name, files } = deployment;
        identifier::check_exact(name, self.max_name_len).map_err(DeployError::Name)?;
        if files.is_empty() {
            return Err(DeployError::NoFiles);
        }
        if files.len() > self.max_files {
            let max = self.max_files;
            return Err(DeployError::TooManyFiles { max });
        }
        // Lengths of texts in memory cannot overflow.
        if files.iter().map(|f| f.content.len()).sum::<usize>() > self.max_total_size {
            let max = self.max_total_size;
            return Err(DeployError::TooLarge { max });
        }
        let mut names = HashSet::new();
        for (file, number) in files.iter().zip(1..) {
            identifier::check_exact(&file.name, self.max_name_len)
                .map_err(|error| DeployError::FileName { number, error })?;
            if !names.insert(&file.name) {
                return Err(DeployError::SameFileName(file.name.clone()));
            }
        }
        Ok(())
    }
}

/// A deployment that is checked and can be stored.
struct Prepared {
    name: String,
    files: Vec<ModelFile>,
    definitions: Vec<PreparedDefinition>,
    warnings: Vec<FileDiagnostics>,
}

struct PreparedDefinition {
    /// The position of its file.
    file: usize,
    key: String,
    name: Option<String>,
    version_tag: Option<String>,
    history_ttl_days: Option<i32>,
    format: i16,
    json: Vec<u8>,
}

fn prepare(
    deployment: NewDeployment,
    options: &DeploymentOptions,
) -> Result<Prepared, DeployError> {
    let NewDeployment { name, files } = deployment;
    let mut batch = Batch {
        options,
        keys: HashMap::new(),
        definitions: Vec::new(),
        json_left: MAX_STORED_LEN,
        failed: false,
    };
    let mut reports = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let diagnostics = batch.add(index, file, &files)?;
        if !diagnostics.is_empty() {
            reports.push(FileDiagnostics {
                file: file.name.clone(),
                diagnostics,
            });
        }
    }
    if batch.failed {
        return Err(DeployError::Rejected(reports));
    }
    Ok(Prepared {
        name,
        definitions: batch.definitions,
        files,
        warnings: reports,
    })
}

/// The files of one deployment while they are compiled. Only one file at a time
/// is in memory in its compiled form.
struct Batch<'o> {
    options: &'o DeploymentOptions,
    /// The file and line of each process.
    keys: HashMap<String, (usize, u32)>,
    definitions: Vec<PreparedDefinition>,
    /// How many bytes the stored forms may still have together.
    json_left: usize,
    failed: bool,
}

impl Batch<'_> {
    /// The diagnostics of a file. After an error, the other files are only checked.
    fn add(
        &mut self,
        index: usize,
        file: &ModelFile,
        files: &[ModelFile],
    ) -> Result<Vec<Diagnostic>, DeployError> {
        let parsed = match parse_bpmn(&file.content, &self.options.parse) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.failed = true;
                return Ok(error.diagnostics);
            }
        };
        let options = &self.options.expressions;
        let (tables, found) = compile_processes(&parsed.processes, options);
        let mut diagnostics = parsed.warnings;
        diagnostics.extend(found);
        for diagnostic in &mut diagnostics {
            // Such a file would be stored without any effect.
            if diagnostic.code == Code::NoExecutableProcess {
                diagnostic.severity = Severity::Error;
            }
        }
        for process in &parsed.processes {
            diagnostics.extend(unsupported(process));
            if let Some(&(file, line)) = self.keys.get(&process.key) {
                let file = files.get(file).map_or("", |f| f.name.as_str());
                let message = format!(
                    "the process '{}' is also in the file '{}' at line {line}",
                    quote(&process.key),
                    quote(file)
                );
                diagnostics.push(error(
                    Code::DuplicateId,
                    message,
                    &process.key,
                    process.line,
                ));
            } else {
                let place = (index, process.line);
                self.keys.insert(process.key.clone(), place);
            }
        }
        // Those without a position, such as `too-many-diagnostics`, come last.
        diagnostics.sort_by_key(|d| (d.line.is_none(), d.line, d.column));
        self.failed |= diagnostics.iter().any(|d| d.severity == Severity::Error);
        if self.failed {
            return Ok(diagnostics);
        }

        for (process, table) in parsed.processes.into_iter().zip(tables) {
            let definition =
                Definition::compiled(process, table, options).map_err(DeployError::Settings)?;
            let stored = match definition.encode() {
                Ok(stored) if stored.json.len() <= self.json_left => stored,
                Ok(_) | Err(EncodeError::Unreadable(DecodeError::TooLarge { .. })) => {
                    self.failed = true;
                    let process = definition.process();
                    let message = format!(
                        "the compiled processes of the deployment have more than {MAX_STORED_LEN} bytes"
                    );
                    diagnostics.push(error(Code::LimitSize, message, &process.key, process.line));
                    return Ok(diagnostics);
                }
                Err(error) => {
                    let file = file.name.clone();
                    return Err(DeployError::NotStorable { file, error });
                }
            };
            self.json_left -= stored.json.len();
            let process = definition.process();
            self.definitions.push(PreparedDefinition {
                file: index,
                key: process.key.clone(),
                name: process.name.clone(),
                version_tag: process.version_tag.clone(),
                // `unsupported` has refused larger ones.
                history_ttl_days: process
                    .history_ttl_days
                    .and_then(|days| i32::try_from(days).ok()),
                format: stored.format,
                json: stored.json,
            });
        }
        Ok(diagnostics)
    }
}

fn error(code: Code, message: String, element: &str, line: u32) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        code,
        message,
        element_id: Some(element.to_owned()),
        line: Some(line),
        column: None,
    }
}

/// What the parser accepts, or a later one may accept, but this version cannot
/// run. Without an error here, a process would stop there for ever.
fn unsupported(process: &CompiledProcess) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    if process
        .history_ttl_days
        .is_some_and(|days| i32::try_from(days).is_err())
    {
        found.push(error(
            Code::InvalidAttribute,
            format!("historyTimeToLive must be at most {} days", i32::MAX),
            &process.key,
            process.line,
        ));
    }
    for element in &process.elements {
        let mut refuse = |what: &str| {
            let message = format!("{what} is not supported yet");
            found.push(error(
                Code::UnsupportedElement,
                message,
                &element.id,
                element.line,
            ));
        };
        match &element.behavior {
            Behavior::Gateway(GatewayKind::Inclusive) => refuse("an inclusive gateway"),
            Behavior::Gateway(GatewayKind::EventBased) => refuse("an event-based gateway"),
            Behavior::BusinessRuleTask(BusinessRule::Decision(_)) => refuse("a DMN decision"),
            _ => {}
        }
        // Until something runs the jobs behind them (M4, feature 10).
        if element.asynchrony.before {
            refuse("an async boundary (asyncBefore)");
        }
        if element.asynchrony.after {
            refuse("an async boundary (asyncAfter)");
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use agata_model::model::{Behavior, GatewayKind};
    use agata_model::{Code, ParseOptions, parse_bpmn};

    use super::unsupported;

    /// Also from a later parser that would accept them.
    #[test]
    fn gateways_that_the_core_cannot_run_are_refused() {
        let xml = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
<bpmn:task id="T"/></bpmn:process></bpmn:definitions>"#;
        let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid");
        let mut process = parsed.processes.into_iter().next().expect("a process");
        assert_eq!(unsupported(&process), []);
        for (kind, refused) in [
            (GatewayKind::Inclusive, true),
            (GatewayKind::EventBased, true),
            (GatewayKind::Exclusive, false),
            (GatewayKind::Parallel, false),
        ] {
            process.elements[1].behavior = Behavior::Gateway(kind);
            let found = unsupported(&process);
            assert_eq!(!found.is_empty(), refused, "{kind:?}");
            for diagnostic in found {
                assert_eq!(diagnostic.code, Code::UnsupportedElement);
                assert_eq!(diagnostic.element_id.as_deref(), Some("T"));
                assert_eq!(diagnostic.line, Some(3));
            }
        }
    }
}
