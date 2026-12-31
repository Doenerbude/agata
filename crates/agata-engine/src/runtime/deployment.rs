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
use agata_model::expr::Dialect;
use agata_model::identifier::{self, IdentifierError};
use agata_model::model::{Behavior, BusinessRule, GatewayKind};
use agata_model::{
    Code, CompiledProcess, Diagnostic, ParseOptions, ParsedBpmn, Severity, parse_bpmn,
};
use agata_store_pg::Pool;
use agata_store_pg::definition as rows;
use agata_store_pg::schedule as schedules;
use sqlx::{Connection, PgConnection, PgTransaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::time::{Instant, timeout, timeout_at};
use uuid::Uuid;

use super::definitions::MAX_DEFINITION_MEMORY;
use super::guard::Guard;
use super::once::{NotKept, Record};
use super::schedule::{Moment, Schedule, schedule};
use super::slots::ComputingSlots;
use super::wakes::Wakes;
use crate::core::{DecodeError, Definition, DefinitionError, EncodeError, MAX_STORED_LEN};
use crate::expr::{
    CompileBudget, CompiledExpression, CompiledExpressions, Evaluation, ExprOptions, compile_within,
};
use crate::id::new_id;
use crate::retry::RetryCycle;
use crate::{Clock, SystemClock};

/// The most days that the history of a process can be kept, more than 2,700 years.
/// Later dates would get out of range.
const MAX_HISTORY_DAYS: u32 = 1_000_000;

/// How a node checks and stores deployments.
#[derive(Debug, Clone)]
pub struct DeploymentOptions {
    /// The limits for one file, and how to treat Java delegates.
    pub parse: ParseOptions,
    /// The limits for expressions, the default time zone, and
    /// `strict_expressions`. All files share the limits for the total length and
    /// the total work (ADR-0046).
    pub expressions: ExprOptions,
    /// Files in one deployment; 100 by default.
    pub max_files: usize,
    /// Size of all files together in bytes; 16 MiB by default.
    pub max_total_size: usize,
    /// Length of the names of the deployment and its files in bytes; 255 by
    /// default.
    pub max_name_len: usize,
    /// Executable processes of all files together; 1,000 by default. The result names
    /// each of them.
    pub max_processes: usize,
    /// Errors and warnings of all files together; 200 by default. Errors are kept
    /// before warnings, and `too-many-diagnostics` says that some are missing. The
    /// limit of the parser for one file, in `parse`, keeps the first ones instead.
    pub max_diagnostics: usize,
    /// Size of all compiled processes together as they are stored, in bytes;
    /// 64 MiB by default.
    pub max_stored_size: usize,
    /// How many deployments wait on this node with their files in memory; 4 by
    /// default. One more is [`DeployError::Busy`] at once.
    pub max_waiting: usize,
    /// How long the database may take to store a deployment once it has the lock,
    /// and again to commit it; 40 s by default. Afterwards the connection is
    /// closed. The time limits of the server are shorter, so this is for one that
    /// does not answer.
    pub max_store: Duration,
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
            max_processes: 1_000,
            max_diagnostics: 200,
            max_stored_size: MAX_STORED_LEN,
            max_waiting: 4,
            max_store: Duration::from_secs(40),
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
    #[error("the deployment has more than {max} executable processes")]
    TooManyProcesses { max: usize },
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
    /// Another request with the same idempotency key was faster, so its answer is stored.
    #[error("the idempotency key was used by another request")]
    KeyUsed,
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
/// number of diagnostics.
impl fmt::Debug for DeployError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeployError({self}")?;
        if let Self::Rejected(files) = self {
            let diagnostics: usize = files.iter().map(|f| f.diagnostics.len()).sum();
            write!(f, ": {diagnostics} diagnostics of {} files", files.len())?;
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
    /// One place for each deployment that waits or has its turn.
    places: Arc<Semaphore>,
    turn: Arc<Semaphore>,
    /// Places for a connection, which others use, too. `None` if nobody limits them.
    connections: Option<Arc<Semaphore>>,
    slots: ComputingSlots,
    /// Whom to tell of the first jobs of timers. `None`: nodes find them on their own.
    wakes: Option<Wakes>,
    /// Of the starts by timers whose models have none.
    retry_cycle: RetryCycle,
    /// Stored with the deployment.
    record: Option<Arc<Record<Deployed>>>,
    /// Only held: [`run`](Self::run) owns a clone of all this.
    _guard: Option<Guard>,
}

impl Deployments {
    pub fn new(pool: Pool, clock: Arc<dyn Clock>, options: DeploymentOptions) -> Self {
        let places = options.max_waiting.saturating_add(1);
        Self {
            pool,
            clock,
            places: Arc::new(Semaphore::new(places.min(Semaphore::MAX_PERMITS))),
            options: Arc::new(options),
            turn: Arc::new(Semaphore::new(1)),
            connections: None,
            slots: ComputingSlots::default(),
            wakes: None,
            retry_cycle: RetryCycle::default(),
            record: None,
            _guard: None,
        }
    }

    /// The same queue. What is deployed through the result keeps `guard` until its
    /// files are not needed any more, also if the caller has given up.
    #[must_use]
    pub fn with_guard(&self, guard: Guard) -> Self {
        Self {
            _guard: Some(guard),
            ..self.clone()
        }
    }

    /// The same queue. The one deployment through the result stores this, too, or is
    /// [`DeployError::KeyUsed`].
    #[must_use]
    pub(crate) fn with_record(self, record: Option<Record<Deployed>>) -> Self {
        Self {
            record: record.map(Arc::new),
            ..self
        }
    }

    /// Compiles in these computing slots, which the node shares.
    #[must_use]
    pub fn with_slots(mut self, slots: ComputingSlots) -> Self {
        self.slots = slots;
        self
    }

    /// Tells these of the first jobs of timers. `retry_cycle` is for jobs whose models have
    /// none, as [`CommandLimits::default_retry_cycle`](crate::core::CommandLimits).
    #[must_use]
    pub(crate) fn with_jobs(mut self, wakes: Wakes, retry_cycle: RetryCycle) -> Self {
        self.wakes = Some(wakes);
        self.retry_cycle = retry_cycle;
        self
    }

    /// Takes its connection from these places, which others use, too.
    #[must_use]
    pub(crate) fn with_connections(mut self, connections: Arc<Semaphore>) -> Self {
        self.connections = Some(connections);
        self
    }

    pub fn options(&self) -> &DeploymentOptions {
        &self.options
    }

    /// Checks and stores all files, or nothing. Every process that is executable
    /// gets the next version of its key.
    ///
    /// Only one deployment of this node at a time is compiled or stored, in the
    /// order in which they came. A few others wait without a connection. One that
    /// has its turn is finished, also if the caller gives up.
    ///
    /// # Errors
    ///
    /// A [`DeployError`]. Except for `UnknownResult` and `Lost`, nothing was
    /// stored.
    pub async fn deploy(&self, deployment: NewDeployment) -> Result<Deployed, DeployError> {
        self.options.check(&deployment)?;
        let (options, clock) = (self.options.clone(), self.clock.clone());
        let retry_cycle = self.retry_cycle.clone();
        self.enqueue(move || prepare(deployment, &options, &*clock, &retry_cycle))
            .await
    }

    /// Runs `prepare` when it has its turn, and stores the result.
    async fn enqueue(
        &self,
        prepare: impl FnOnce() -> Result<Prepared, DeployError> + Send + 'static,
    ) -> Result<Deployed, DeployError> {
        let deadline = Instant::now() + self.options.max_wait;
        let place = match self.places.clone().try_acquire_owned() {
            Ok(place) => place,
            Err(TryAcquireError::NoPermits) => return Err(DeployError::Busy),
            Err(TryAcquireError::Closed) => return Err(DeployError::Lost),
        };
        let turn = match timeout_at(deadline, self.turn.clone().acquire_owned()).await {
            Ok(Ok(turn)) => turn,
            Ok(Err(_)) => return Err(DeployError::Lost),
            Err(_) => return Err(DeployError::Busy),
        };
        let Ok(slot) = timeout_at(deadline, self.slots.acquire()).await else {
            return Err(DeployError::Busy);
        };
        let prepare = move || {
            let _slot = slot;
            prepare()
        };
        // Compiling does not count as waiting.
        let left = deadline.saturating_duration_since(Instant::now());
        let run = self.clone().run(prepare, left, (turn, place));
        tokio::spawn(run).await.unwrap_or(Err(DeployError::Lost))
    }

    async fn run(
        self,
        prepare: impl FnOnce() -> Result<Prepared, DeployError> + Send + 'static,
        max_wait: Duration,
        _turn: (OwnedSemaphorePermit, OwnedSemaphorePermit),
    ) -> Result<Deployed, DeployError> {
        let prepared = tokio::task::spawn_blocking(prepare)
            .await
            .map_err(|_| DeployError::Lost)??;
        let stored = self.store(&prepared, max_wait).await;
        if matches!(stored, Ok(_) | Err(DeployError::UnknownResult)) {
            self.announce(&prepared);
        }
        let (deployed, removed) = stored?;
        tracing::info!(
            deployment = %deployed.id,
            definitions = deployed.definitions.len(),
            "models deployed"
        );
        if removed.failed > 0 || removed.waiting > 0 {
            tracing::warn!(
                deployment = %deployed.id,
                schedules = removed.schedules,
                failed_starts = removed.failed,
                waiting_starts = removed.waiting,
                "the deployment has removed starts of timers of earlier versions, which had failed or whose time had come"
            );
        }
        Ok(deployed)
    }

    /// Wakes who runs the first jobs of timers.
    fn announce(&self, new: &Prepared) {
        let starts = new.definitions.iter().filter_map(|d| d.schedule.as_ref());
        if let (Some(wakes), Some(first)) = (&self.wakes, starts.map(|start| start.first).min()) {
            let after = Duration::try_from(first.duration_since(self.clock.now()));
            wakes.jobs_created(after.unwrap_or_default());
        }
    }

    async fn store(&self, new: &Prepared, max_wait: Duration) -> Result<Stored, DeployError> {
        let deadline = Instant::now() + max_wait;
        let _place = match &self.connections {
            Some(places) => match timeout_at(deadline, places.acquire()).await {
                Ok(place) => place.ok(),
                Err(_) => return Err(DeployError::Busy),
            },
            None => None,
        };
        let mut connection = match timeout_at(deadline, agata_store_pg::tested(&self.pool)).await {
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
    ) -> (bool, Result<Stored, DeployError>) {
        let inserted = async {
            // As in `agata_store_pg::begin`: a plan from when a table was small must not
            // read all of it later, while the locks of a deployment are held.
            let begin = "BEGIN; SET LOCAL enable_seqscan = off";
            let mut transaction = connection.begin_with(begin).await?;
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
        match timeout(max_wait.saturating_add(self.options.max_store), inserted).await {
            Ok(Ok((transaction, deployed))) => {
                match timeout(self.options.max_store, transaction.commit()).await {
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
    ) -> Result<Stored, DeployError> {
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
        // A schedule that goes on right now ends first, and then finds the new version.
        let keys: Vec<&str> = row.definitions.iter().map(|d| d.key).collect();
        let old = schedules::lock_old(transaction, &keys).await;
        let old = old.map_err(of_statement)?;
        let versions = rows::insert(transaction, &row).await;
        let versions = versions.map_err(of_statement)?;
        let removed = schedules::remove(transaction, &old).await;
        let removed = removed.map_err(of_statement)?;
        let starts = row.definitions.iter().zip(&new.definitions);
        let starts: Vec<_> = starts
            .filter_map(|(row, definition)| Some(first_job(row, definition.schedule.as_ref()?)))
            .collect();
        let inserted = schedules::insert(transaction, &starts).await;
        inserted.map_err(of_statement)?;
        let versions: HashMap<Uuid, i32> = versions.into_iter().collect();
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
        let deployed = Deployed {
            id,
            definitions,
            warnings: new.warnings.clone(),
        };
        if let Some(record) = &self.record {
            // Nothing comes after it, see `Record::keep`.
            let kept = record.keep(transaction, &deployed).await;
            kept.map_err(|error| match error {
                NotKept::Used => DeployError::KeyUsed,
                NotKept::NoAnswer => DeployError::Lost,
                NotKept::Busy => DeployError::Busy,
                NotKept::Db(error) => of_statement(error),
            })?;
        }
        Ok((deployed, removed))
    }
}

/// A deployment, and what it has removed of earlier versions.
type Stored = (Deployed, schedules::Removed);

/// The job of the first start.
fn first_job<'a>(row: &rows::Definition<'_>, schedule: &'a Schedule) -> schedules::NewStart<'a> {
    let cycle = schedule.cycle.as_ref();
    schedules::NewStart {
        id: new_id(),
        definition: row.id,
        format: row.format,
        planned_at: schedule.first,
        cycle: cycle.map(|(text, from)| (text.as_str(), *from)),
        zone: &schedule.zone,
        element: &schedule.element,
        retries: i32::try_from(schedule.retry_cycle.attempts()).unwrap_or(i32::MAX),
        retry_policy: schedule.retry_cycle.as_str(),
        priority: schedule.priority,
    }
}

/// The error of a statement that stores something.
fn of_statement(error: sqlx::Error) -> DeployError {
    if rows::is_timeout(&error) {
        DeployError::Timeout
    } else {
        error.into()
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
    /// When its timer starts it.
    schedule: Option<Schedule>,
}

/// What [`check_model`] finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCheck {
    /// In document order, those without a position last.
    pub diagnostics: Vec<Diagnostic>,
    /// `None` if no expression was checked: the structure has errors, or there are
    /// too many processes.
    pub unchecked: Option<UncheckedExpressions>,
}

/// The expressions of a model that could not be checked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UncheckedExpressions {
    /// JUEL without a translation to FEEL (ADR-0039).
    pub untranslated: usize,
    /// FEEL and JUEL behind the limit for all expressions together.
    pub skipped: usize,
    /// How many of `skipped` are JUEL.
    pub skipped_juel: usize,
}

/// What a deployment of this one file alone finds in it, without a database
/// (DEP-3). A file with an error here is refused by [`Deployments::deploy`].
///
/// This compiles the file and can take a while. A timer that starts a process is evaluated
/// at the current time.
///
/// # Errors
///
/// A [`DeployError`] that is not about the model: the settings in `options` do
/// not allow any deployment, or Agata has a mistake.
pub fn check_model(
    file: &ModelFile,
    options: &DeploymentOptions,
) -> Result<ModelCheck, DeployError> {
    let (moment, retry_cycle) = (Moment(SystemClock.now()), RetryCycle::default());
    let mut batch = Batch::new(options, &moment, &retry_cycle);
    let unchecked = match batch.add(0, file, &[]) {
        Ok(unchecked) => unchecked,
        // A deployment refuses this as a whole, not as a problem of a file.
        Err(error @ DeployError::TooManyProcesses { .. }) => {
            batch.report(
                file,
                vec![Diagnostic {
                    severity: Severity::Error,
                    code: Code::LimitSize,
                    message: error.to_string(),
                    element_id: None,
                    line: None,
                    column: None,
                }],
            );
            None
        }
        Err(error) => return Err(error),
    };
    let diagnostics = batch.reports.finish().into_iter();
    Ok(ModelCheck {
        diagnostics: diagnostics.flat_map(|f| f.diagnostics).collect(),
        unchecked,
    })
}

fn prepare(
    deployment: NewDeployment,
    options: &DeploymentOptions,
    clock: &dyn Clock,
    retry_cycle: &RetryCycle,
) -> Result<Prepared, DeployError> {
    let NewDeployment { name, files } = deployment;
    let moment = Moment(clock.now());
    let mut batch = Batch::new(options, &moment, retry_cycle);
    for (index, file) in files.iter().enumerate() {
        batch.add(index, file, &files)?;
    }
    let reports = batch.reports.finish();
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

/// The diagnostics of all files, at most `max`. If there are more, the last
/// warnings go first, and then the last errors.
struct Reports {
    max: usize,
    count: usize,
    files: Vec<FileDiagnostics>,
    /// The worst diagnostic that is missing, and the last file with one.
    dropped: Option<(Severity, String)>,
}

impl Reports {
    fn new(max: usize) -> Self {
        Self {
            max,
            count: 0,
            files: Vec::new(),
            dropped: None,
        }
    }

    fn add(&mut self, file: &str, mut diagnostics: Vec<Diagnostic>) {
        // One marker at the end is for all files.
        diagnostics.retain(|d| {
            let keep = d.code != Code::TooManyDiagnostics;
            if !keep {
                self.drop(d.severity, file);
            }
            keep
        });
        self.count += diagnostics.len();
        match self.files.last_mut() {
            Some(last) if last.file == file => last.diagnostics.append(&mut diagnostics),
            _ => self.files.push(FileDiagnostics {
                file: file.to_owned(),
                diagnostics,
            }),
        }
        // Those without a position come last.
        if let Some(last) = self.files.last_mut() {
            last.diagnostics
                .sort_by_key(|d| (d.line.is_none(), d.line, d.column));
        }
        for severity in [Severity::Warning, Severity::Error] {
            for at in (0..self.files.len()).rev() {
                let mut excess = self.count.saturating_sub(self.max);
                if excess == 0 {
                    break;
                }
                let FileDiagnostics { file, diagnostics } = &mut self.files[at];
                let before = diagnostics.len();
                diagnostics.reverse();
                diagnostics.retain(|d| {
                    let drop = excess > 0 && d.severity == severity;
                    excess -= usize::from(drop);
                    !drop
                });
                diagnostics.reverse();
                let gone = before - diagnostics.len();
                if gone > 0 {
                    self.count -= gone;
                    let file = file.clone();
                    self.drop(severity, &file);
                }
            }
        }
        self.files.retain(|f| !f.diagnostics.is_empty());
    }

    fn drop(&mut self, severity: Severity, file: &str) {
        let worst = match &self.dropped {
            Some((Severity::Error, _)) => Severity::Error,
            _ => severity,
        };
        self.dropped = Some((worst, file.to_owned()));
    }

    fn finish(mut self) -> Vec<FileDiagnostics> {
        if let Some((severity, file)) = self.dropped {
            let marker = Diagnostic {
                severity,
                code: Code::TooManyDiagnostics,
                message: "the files have more problems, and only some are listed".into(),
                element_id: None,
                line: None,
                column: None,
            };
            if let Some(last) = self.files.last_mut() {
                last.diagnostics.push(marker);
            } else {
                let diagnostics = vec![marker];
                self.files.push(FileDiagnostics { file, diagnostics });
            }
        }
        self.files
    }
}

/// The files of one deployment while they are compiled. Only one file at a time
/// is in memory in its compiled form.
struct Batch<'o> {
    options: &'o DeploymentOptions,
    /// What all expressions may still need.
    budget: CompileBudget,
    /// What all timers that start a process may still need together.
    evaluation: Evaluation<'o>,
    /// Of their jobs, if the model has none.
    retry_cycle: &'o RetryCycle,
    /// The file and line of each process.
    keys: HashMap<String, (usize, u32)>,
    /// How many there may still be.
    processes_left: usize,
    definitions: Vec<PreparedDefinition>,
    /// How many bytes the stored forms may still have together.
    stored_left: usize,
    reports: Reports,
    failed: bool,
}

impl<'o> Batch<'o> {
    fn new(
        options: &'o DeploymentOptions,
        moment: &'o Moment,
        retry_cycle: &'o RetryCycle,
    ) -> Self {
        Self {
            options,
            budget: CompileBudget::new(&options.expressions),
            evaluation: Evaluation::new(moment, &options.expressions),
            retry_cycle,
            keys: HashMap::new(),
            processes_left: options.max_processes,
            definitions: Vec::new(),
            stored_left: options.max_stored_size,
            reports: Reports::new(options.max_diagnostics),
            failed: false,
        }
    }

    /// Checks a file and compiles its processes. After an error, the other files
    /// are only checked. Says which expressions were not checked, as
    /// [`ModelCheck::unchecked`].
    fn add(
        &mut self,
        index: usize,
        file: &ModelFile,
        files: &[ModelFile],
    ) -> Result<Option<UncheckedExpressions>, DeployError> {
        let (processes, tables, unchecked) = match parse_bpmn(&file.content, &self.options.parse) {
            Ok(parsed) => {
                let ParsedBpmn {
                    processes,
                    warnings: mut diagnostics,
                } = parsed;
                let left = self.processes_left.checked_sub(processes.len());
                let Some(left) = left else {
                    // Only for `check_model`: a deployment ends here.
                    self.report(file, diagnostics);
                    let max = self.options.max_processes;
                    return Err(DeployError::TooManyProcesses { max });
                };
                self.processes_left = left;
                let options = &self.options.expressions;
                let (tables, found) = compile_within(&processes, options, &mut self.budget);
                diagnostics.extend(found);
                if processes.is_empty() {
                    no_process(&mut diagnostics);
                }
                self.check(index, &processes, files, &mut diagnostics);
                self.report(file, diagnostics);
                let unchecked = count_unchecked(&processes, &tables);
                (processes, tables, unchecked)
            }
            Err(error) => {
                self.report(file, error.diagnostics);
                return Ok(None);
            }
        };
        for (process, table) in processes.into_iter().zip(tables) {
            if self.failed {
                break;
            }
            self.compile(index, file, process, table)?;
        }
        Ok(Some(unchecked))
    }

    fn report(&mut self, file: &ModelFile, diagnostics: Vec<Diagnostic>) {
        self.failed |= diagnostics.iter().any(|d| d.severity == Severity::Error);
        self.reports.add(&file.name, diagnostics);
    }

    /// Finds what this version cannot run, and keys that are there already. Ends
    /// when there are more errors than anybody gets to see.
    fn check(
        &mut self,
        index: usize,
        processes: &[CompiledProcess],
        files: &[ModelFile],
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut found = Vec::new();
        for process in processes {
            let place = (index, process.line);
            if let Some(&(file, line)) = self.keys.get(&process.key) {
                let file = files.get(file).map_or("", |f| f.name.as_str());
                let message = format!(
                    "the process '{}' is also in the file '{}' at line {line}",
                    quote(&process.key),
                    quote(file)
                );
                let code = Code::DuplicateId;
                found.push(error(code, message, &process.key, process.line));
            } else {
                self.keys.insert(process.key.clone(), place);
            }
            unsupported(process, self.options.max_diagnostics, &mut found);
            if found.len() > self.options.max_diagnostics {
                break;
            }
        }
        diagnostics.append(&mut found);
    }

    fn compile(
        &mut self,
        index: usize,
        file: &ModelFile,
        process: CompiledProcess,
        table: CompiledExpressions,
    ) -> Result<(), DeployError> {
        let definition = Definition::compiled(process, table, &self.options.expressions)
            .map_err(DeployError::Settings)?;
        let process = definition.process();
        let too_large = |message| {
            let code = Code::LimitSize;
            vec![error(code, message, &process.key, process.line)]
        };
        if definition.memory() > MAX_DEFINITION_MEMORY {
            let message = format!(
                "the compiled process needs more than {MAX_DEFINITION_MEMORY} bytes of memory"
            );
            self.report(file, too_large(message));
            return Ok(());
        }
        let stored = match definition.encode() {
            Ok(stored) if stored.json.len() <= self.stored_left => stored,
            Ok(_) | Err(EncodeError::Unreadable(DecodeError::TooLarge { .. })) => {
                let message = format!(
                    "the compiled processes of the deployment have more than {} bytes",
                    self.options.max_stored_size
                );
                self.report(file, too_large(message));
                return Ok(());
            }
            Err(error) => {
                let file = file.name.clone();
                return Err(DeployError::NotStorable { file, error });
            }
        };
        let mut found = Vec::new();
        let schedule = schedule(
            &definition,
            self.retry_cycle,
            &mut self.evaluation,
            &mut found,
        );
        if !found.is_empty() {
            self.report(file, found);
        }
        self.stored_left -= stored.json.len();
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
            schedule,
        });
        Ok(())
    }
}

fn count_unchecked(
    processes: &[CompiledProcess],
    tables: &[CompiledExpressions],
) -> UncheckedExpressions {
    let mut unchecked = UncheckedExpressions::default();
    for (process, table) in processes.iter().zip(tables) {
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
    unchecked
}

/// Such a file would be stored without any effect. The parser only warns, and
/// its warning can be missing behind many others.
fn no_process(diagnostics: &mut Vec<Diagnostic>) {
    let code = Code::NoExecutableProcess;
    if let Some(warning) = diagnostics.iter_mut().find(|d| d.code == code) {
        warning.severity = Severity::Error;
    } else {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code,
            message: "the document has no executable process".into(),
            element_id: None,
            line: None,
            column: None,
        });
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
/// Adds an error for each to `found`, and ends soon after there are `max`.
fn unsupported(process: &CompiledProcess, max: usize, found: &mut Vec<Diagnostic>) {
    if process
        .history_ttl_days
        .is_some_and(|days| days > MAX_HISTORY_DAYS)
    {
        found.push(error(
            Code::InvalidAttribute,
            format!("historyTimeToLive must be at most {MAX_HISTORY_DAYS} days"),
            &process.key,
            process.line,
        ));
    }
    for element in &process.elements {
        if found.len() > max {
            return;
        }
        let mut refuse = |message: &str| {
            let code = Code::UnsupportedElement;
            found.push(error(code, message.into(), &element.id, element.line));
        };
        match &element.behavior {
            Behavior::Gateway(GatewayKind::Inclusive) => {
                refuse("an inclusive gateway is not supported yet");
            }
            Behavior::Gateway(GatewayKind::EventBased) => {
                refuse("an event-based gateway is not supported yet");
            }
            Behavior::BusinessRuleTask(BusinessRule::Decision(_)) => {
                refuse("a DMN decision is not supported yet");
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use agata_model::model::{Behavior, GatewayKind};
    use agata_model::{Code, CompiledProcess, ParseOptions, Severity, parse_bpmn};

    use super::{
        DeployError, DeploymentOptions, Deployments, ModelFile, NewDeployment, Prepared,
        check_model, prepare, unsupported,
    };
    use crate::SystemClock;
    use crate::cycle::SEARCHES;
    use crate::retry::RetryCycle;

    /// Also from a later parser that would accept them.
    #[test]
    fn gateways_that_the_core_cannot_run_are_refused() {
        let xml = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
<bpmn:task id="T"/></bpmn:process></bpmn:definitions>"#;
        let parsed = parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("valid");
        let mut process = parsed.processes.into_iter().next().expect("a process");
        let refused_in = |process: &CompiledProcess| {
            let mut found = Vec::new();
            unsupported(process, 200, &mut found);
            found
        };
        assert_eq!(refused_in(&process), []);
        for (kind, refused) in [
            (GatewayKind::Inclusive, true),
            (GatewayKind::EventBased, true),
            (GatewayKind::Exclusive, false),
            (GatewayKind::Parallel, false),
        ] {
            process.elements[1].behavior = Behavior::Gateway(kind);
            let found = refused_in(&process);
            assert_eq!(!found.is_empty(), refused, "{kind:?}");
            for diagnostic in found {
                assert_eq!(diagnostic.code, Code::UnsupportedElement);
                assert_eq!(diagnostic.element_id.as_deref(), Some("T"));
                assert_eq!(diagnostic.line, Some(3));
            }
        }
    }

    /// [`check_model`] shows the warnings that come with a deployment.
    #[test]
    fn checking_an_accepted_model_finds_the_warnings_of_its_deployment() {
        let xml = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn">
<bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
<bpmn:userTask id="T" camunda:assignee="${a.b()}"/></bpmn:process></bpmn:definitions>"#;
        let file = ModelFile {
            name: "f".into(),
            content: xml.into(),
        };
        let options = DeploymentOptions::default();
        let checked = check_model(&file, &options).expect("checked");
        let codes: Vec<_> = checked.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, [Code::Unreachable, Code::JuelUntranslatable]);
        let deployment = NewDeployment {
            name: "d".into(),
            files: vec![file],
        };
        let cycle = RetryCycle::default();
        let prepared = prepare(deployment, &options, &SystemClock, &cycle).expect("accepted");
        assert_eq!(prepared.warnings[0].diagnostics, checked.diagnostics);
    }

    /// A file with a process that has `count` boundary events with a cycle.
    /// Each has a warning.
    fn cycles(key: &str, count: usize) -> ModelFile {
        let events: String = (0..count)
            .map(|n| {
                format!(
                    r#"
<bpmn:boundaryEvent id="B{n}" attachedToRef="T"><bpmn:timerEventDefinition><bpmn:timeCycle>0 0 9 * * 2</bpmn:timeCycle></bpmn:timerEventDefinition></bpmn:boundaryEvent>"#
                )
            })
            .collect();
        let xml = format!(
            r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
<bpmn:process id="{key}" isExecutable="true"><bpmn:startEvent id="S"/><bpmn:userTask id="T"/>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>{events}</bpmn:process></bpmn:definitions>"#
        );
        ModelFile {
            name: key.into(),
            content: xml.into(),
        }
    }

    /// The files share the steps for the first times of all cycles, and one error says so.
    #[test]
    fn the_boundary_events_of_a_deployment_share_their_steps() {
        let mut options = DeploymentOptions::default();
        options.expressions.max_command_steps = 10_000;
        let searches = |work: &dyn Fn()| {
            SEARCHES.set(0);
            work();
            SEARCHES.get()
        };
        let deploy = |options: &DeploymentOptions| {
            let deployment = NewDeployment {
                name: "d".into(),
                files: vec![cycles("P", 4), cycles("Q", 4), cycles("R", 4)],
            };
            let cycle = RetryCycle::default();
            match prepare(deployment, options, &SystemClock, &cycle) {
                Err(DeployError::Rejected(files)) => files,
                other => panic!("not rejected: {:?}", other.err()),
            }
        };
        let is_limit = |d: &agata_model::Diagnostic| d.code == Code::FeelLimit;
        let count = searches(&|| {
            let files = deploy(&options);
            let found: Vec<_> = files
                .iter()
                .flat_map(|f| f.diagnostics.iter().map(|d| (f.file.as_str(), d)))
                .filter(|(_, d)| d.severity == Severity::Error)
                .collect();
            let [(file, limit)] = found[..] else {
                panic!("{found:?}");
            };
            assert!(is_limit(limit), "{limit:?}");
            assert_eq!((file, limit.element_id.as_deref()), ("Q", Some("B1")));
        });
        assert_eq!(count, 5);
        // `agata check` has the same limit.
        let count = searches(&|| {
            let checked = check_model(&cycles("P", 12), &options).expect("checked");
            let limits = checked.diagnostics.iter().filter(|d| is_limit(d));
            assert_eq!(limits.count(), 1, "{:?}", checked.diagnostics);
        });
        assert_eq!(count, 5);
        // It does not depend on how many problems are listed.
        options.max_diagnostics = 1;
        options.expressions.max_diagnostics = 1;
        assert_eq!(searches(&|| drop(deploy(&options))), 5);
    }

    /// There is no database here, so the next one ends there.
    #[tokio::test]
    async fn a_panic_while_compiling_gives_the_turn_to_the_next_one() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
            .expect("an address");
        let options = DeploymentOptions {
            max_waiting: 0,
            ..DeploymentOptions::default()
        };
        let node = Deployments::new(pool, Arc::new(SystemClock), options);
        for _ in 0..2 {
            let result = node.enqueue(|| panic!("on purpose")).await;
            assert!(matches!(result, Err(DeployError::Lost)), "{result:?}");
        }
        let empty = Prepared {
            name: "d".into(),
            files: Vec::new(),
            definitions: Vec::new(),
            warnings: Vec::new(),
        };
        let result = node.enqueue(|| Ok(empty)).await;
        assert!(
            matches!(result, Err(DeployError::Busy | DeployError::Db(_))),
            "{result:?}"
        );
    }
}
