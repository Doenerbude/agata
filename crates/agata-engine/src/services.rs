//! What Agata offers to everybody outside: the REST API today, later also MCP
//! (ADR-0051) and `/engine-rest`. All of them have the same rules and errors.
//!
//! Every service gets the [`Caller`] from the start, although nobody can sign in
//! before M7.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write};
use std::time::Duration;

use agata_model::diagnostics::quote;
use agata_store_pg::definition as definition_rows;
use agata_store_pg::read as rows;
use agata_store_pg::{Pool, sqlstate, tested};
use jiff::Timestamp;
use serde::Serialize;
use serde::ser::SerializeMap;
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::error::Elapsed;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use crate::core::Start;
use crate::runtime::{
    CommandError, Commands, Completed, Definitions, DeployError, Deployed, DeploymentOptions,
    Deployments, LoadError, Logged, NewDeployment,
};
use crate::variable::{Numbers, Variable};

/// How long a read waits for a connection and the database together.
const READ_LIMIT: Duration = Duration::from_secs(10);

/// How many elements that wait an instance shows. It can have 10,000.
pub const MAX_WAITING_SHOWN: usize = 100;

/// How many missing flows a join shows.
pub const MAX_FLOWS_SHOWN: usize = 20;

/// The most text of flows that have arrived at joins that is read to find those
/// that are missing.
const MAX_ARRIVALS: i64 = 1024 * 1024;

/// How often the variables are read again, if they have changed meanwhile.
const READS_AGAIN: usize = 3;

/// How often the log repeats that the database has the same problem.
const LOG_AGAIN: Duration = Duration::from_secs(60);

/// Who uses a service. Before M7 that is always [`Caller::ANONYMOUS`], who may do
/// everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller(());

impl Caller {
    pub const ANONYMOUS: Self = Self(());
}

/// Why a service has not done what it should.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServiceError {
    #[error("there is no such process definition")]
    NoSuchDefinition,
    /// It never existed. One that has ended can be read, but not changed.
    #[error("there is no process instance {0}")]
    NoSuchInstance(Uuid),
    /// It never existed, or it is done.
    #[error("there is no task {0}")]
    NoSuchTask(Uuid),
    /// Trying again later can help. Nothing was changed.
    #[error("the engine is busy")]
    Busy,
    #[error(transparent)]
    Command(CommandError),
    #[error(transparent)]
    Deploy(#[from] DeployError),
    /// A read has failed.
    #[error("the database has reported an error: {0}")]
    Db(#[from] sqlx::Error),
    /// A mistake in Agata. Nothing was changed.
    #[error("reading has ended without a result")]
    Lost,
}

impl From<CommandError> for ServiceError {
    fn from(error: CommandError) -> Self {
        match error {
            CommandError::NoSuchInstance(id) => Self::NoSuchInstance(id),
            CommandError::NoSuchTask(id) => Self::NoSuchTask(id),
            CommandError::Definition(LoadError::NotFound(_)) => Self::NoSuchDefinition,
            CommandError::Busy | CommandError::Definition(LoadError::Busy | LoadError::Timeout) => {
                Self::Busy
            }
            error => Self::Command(error),
        }
    }
}

/// Which definition an instance is started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    Id(Uuid),
    Latest(String),
    Version(String, i32),
}

/// `Debug` shows neither the business key nor values.
#[derive(Debug, Clone)]
pub struct NewInstance {
    pub definition: Which,
    pub start: Start,
}

/// What a new instance has become.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    pub definition: Uuid,
    pub completed: Completed,
}

/// A version of a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionRef {
    pub id: Uuid,
    pub key: String,
    pub version: i32,
}

/// An instance, running or ended.
///
/// No `Debug`: the business key can be personal data.
pub struct InstanceView {
    pub id: Uuid,
    pub definition: DefinitionRef,
    pub business_key: Option<String>,
    /// `active`, `completed` or `terminated`; later versions have more.
    pub state: String,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    /// Only joins wait that nothing can reach (ADR-0057).
    pub stuck: bool,
    /// The oldest ones, at most [`MAX_WAITING_SHOWN`].
    pub waiting: Vec<WaitingElement>,
    /// Whether there are more.
    pub more_waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingElement {
    /// Of a task, this is also the ID of the task.
    pub id: Uuid,
    pub element: String,
    pub element_type: String,
    pub waits_for: WaitsFor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WaitsFor {
    /// An external task.
    Worker { topic: Option<String> },
    /// A user task.
    User,
    /// An async boundary.
    Job,
    /// Other paths. `None` if the missing ones are not known: the join has gone on
    /// meanwhile, too many have arrived, or this node cannot load the definition.
    Paths { missing: Option<MissingFlows> },
    /// Something that this version does not know.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingFlows {
    /// In document order, at most [`MAX_FLOWS_SHOWN`].
    pub flows: Vec<String>,
    /// Whether there are more.
    pub more: bool,
}

/// A user task that waits.
///
/// No `Debug`: users and groups can be personal data.
pub struct UserTaskView {
    pub id: Uuid,
    /// `None` also if this node cannot load the definition.
    pub name: Option<String>,
    pub definition: DefinitionRef,
    pub row: rows::UserTask,
}

/// Which variables somebody wants, and how.
#[derive(Debug, Clone)]
pub struct VariableQuery {
    pub with_values: bool,
    pub numbers: Numbers,
    /// Only those after this name.
    pub after: Option<String>,
    pub limit: usize,
    /// The most bytes of the JSON.
    pub max_len: usize,
}

/// Variables that are known, but not read yet.
#[derive(Debug)]
pub struct VariablePlan {
    instance: Uuid,
    query: VariableQuery,
    place: rows::Place,
    /// Those that come into the answer, unless their JSON is too long.
    wanted: Vec<rows::VariableInfo>,
    more: bool,
}

/// The variables of the instance scope as JSON.
///
/// No `Debug`: it can have values.
pub struct VariablePage {
    /// An object as in ADR-0065, sorted by name.
    pub json: Vec<u8>,
    /// The last name in it, if there are more.
    pub next: Option<String>,
}

/// The services of a node. Cheap to clone.
#[derive(Clone)]
pub struct Services {
    pool: Pool,
    deployments: Deployments,
    definitions: Definitions,
    commands: Commands,
    /// Of reads that use the database. They must leave connections for commands.
    reads: Arc<Semaphore>,
    logged: Arc<Logged<String>>,
}

/// A connection for one read.
struct Reading {
    connection: PoolConnection<Postgres>,
    deadline: Instant,
    _place: OwnedSemaphorePermit,
}

impl Reading {
    /// Gives the connection back, or closes it if nobody knows its state.
    fn end<T>(self, result: Result<Result<T, sqlx::Error>, Elapsed>) -> Result<T, ServiceError> {
        match result {
            Ok(result) => Ok(result?),
            Err(_) => {
                drop(self.connection.detach());
                Err(ServiceError::Busy)
            }
        }
    }
}

impl Services {
    pub(crate) fn new(
        pool: Pool,
        deployments: Deployments,
        definitions: Definitions,
        commands: Commands,
    ) -> Self {
        let connections = pool.options().get_max_connections();
        let free = connections.saturating_sub(commands.database_slots());
        Self {
            pool,
            deployments,
            definitions,
            commands,
            // The other half is for `Cancel`, deployments and definitions.
            reads: Arc::new(Semaphore::new((free / 2).max(1) as usize)),
            logged: Arc::new(Logged::again_after(LOG_AGAIN)),
        }
    }

    /// The limits for deployments on this node.
    pub fn deployment_options(&self) -> &DeploymentOptions {
        self.deployments.options()
    }

    /// Deploys all files or nothing.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Deploy`].
    pub async fn deploy(
        &self,
        _caller: Caller,
        deployment: NewDeployment,
    ) -> Result<Deployed, ServiceError> {
        self.logged(self.deployments.deploy(deployment).await)
    }

    /// Starts an instance. The caller counts the memory of the variables until this
    /// has ended.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn start(&self, _caller: Caller, new: NewInstance) -> Result<Started, ServiceError> {
        let definition = match new.definition {
            Which::Id(id) => id,
            Which::Latest(key) => {
                let mut read = self.read().await?;
                let latest = definition_rows::latest(&mut read.connection, &key);
                let result = timeout_at(read.deadline, latest).await;
                let latest = self.logged(read.end(result))?;
                latest.ok_or(ServiceError::NoSuchDefinition)?.0
            }
            Which::Version(key, version) => {
                let mut read = self.read().await?;
                let found = definition_rows::version(&mut read.connection, &key, version);
                let result = timeout_at(read.deadline, found).await;
                let found = self.logged(read.end(result))?;
                found.ok_or(ServiceError::NoSuchDefinition)?
            }
        };
        let completed = self.logged(self.commands.start(definition, new.start).await)?;
        Ok(Started {
            definition,
            completed,
        })
    }

    /// Ends an instance at once. This works with every damaged instance.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn cancel(&self, _caller: Caller, instance: Uuid) -> Result<Completed, ServiceError> {
        self.logged(self.commands.cancel(instance).await)
    }

    /// Completes a user task. The caller counts the memory of the variables until
    /// this has ended.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn complete_user_task(
        &self,
        _caller: Caller,
        task: Uuid,
        variables: BTreeMap<String, Variable>,
    ) -> Result<Completed, ServiceError> {
        self.logged(self.commands.complete_user_task(task, variables).await)
    }

    /// An instance with what it waits for. Damaged rows are no error: they are shown
    /// as they are.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn instance(&self, _caller: Caller, id: Uuid) -> Result<InstanceView, ServiceError> {
        // One more tells whether there are more.
        let limit = i64::try_from(MAX_WAITING_SHOWN + 1).unwrap_or(i64::MAX);
        let mut read = self.read().await?;
        let result = rows::instance(&mut read.connection, id, limit);
        let result = timeout_at(read.deadline, result).await;
        let row = self.logged(read.end(result))?;
        let mut row = row.ok_or(ServiceError::NoSuchInstance(id))?;
        let more_waiting = row.waiting.len() > MAX_WAITING_SHOWN;
        row.waiting.truncate(MAX_WAITING_SHOWN);
        let mut missing = self.missing(&row).await?;
        let waiting = row
            .waiting
            .into_iter()
            .map(|waiting| WaitingElement {
                id: waiting.id,
                waits_for: match waiting.kind.as_str() {
                    "external_task" => WaitsFor::Worker {
                        topic: waiting.topic,
                    },
                    "user_task" => WaitsFor::User,
                    "async_before" | "async_after" => WaitsFor::Job,
                    "join" => WaitsFor::Paths {
                        missing: missing.remove(&waiting.id),
                    },
                    _ => WaitsFor::Unknown,
                },
                element: waiting.element_id,
                element_type: waiting.element_type,
            })
            .collect();
        Ok(InstanceView {
            id,
            definition: DefinitionRef {
                id: row.definition,
                key: row.definition_key,
                version: row.definition_version,
            },
            business_key: row.business_key,
            state: row.state,
            started_at: row.started_at,
            ended_at: row.ended_at,
            stuck: row.stuck,
            waiting,
            more_waiting,
        })
    }

    /// The flows that the joins still need. A join that is not in it is one where
    /// they are not known.
    async fn missing(
        &self,
        row: &rows::Instance,
    ) -> Result<HashMap<Uuid, MissingFlows>, ServiceError> {
        let mut left = MAX_ARRIVALS;
        let joins: HashMap<Uuid, &str> = row
            .waiting
            .iter()
            .filter(|waiting| waiting.kind == "join")
            .filter(|join| {
                left = left.saturating_sub(join.arrivals_size);
                left >= 0
            })
            .map(|join| (join.id, join.element_id.as_str()))
            .collect();
        if joins.is_empty() {
            return Ok(HashMap::new());
        }
        // No connection is held here: loading takes one of its own.
        let Ok(definition) = self.definitions.get(row.definition).await else {
            return Ok(HashMap::new());
        };
        let ids: Vec<_> = joins.keys().copied().collect();
        let mut read = self.read().await?;
        let result = timeout_at(read.deadline, rows::arrivals(&mut read.connection, &ids)).await;
        let arrivals = self.logged(read.end(result))?;
        let process = definition.process();
        let missing_at = |id: Uuid, arrived: &[String]| {
            let element = *process.by_id.get(*joins.get(&id)?)?;
            let arrived: HashSet<&str> = arrived.iter().map(String::as_str).collect();
            let incoming = process.get_element(element)?.incoming.iter();
            let mut missing = incoming
                .filter_map(|flow| Some(process.get_flow(*flow)?.id.as_str()))
                .filter(|flow| !arrived.contains(flow));
            let flows = missing.by_ref().take(MAX_FLOWS_SHOWN);
            Some(MissingFlows {
                flows: flows.map(str::to_owned).collect(),
                more: missing.next().is_some(),
            })
        };
        Ok(arrivals
            .into_iter()
            .filter_map(|(id, arrived)| Some((id, missing_at(id, &arrived)?)))
            .collect())
    }

    /// A user task that waits.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn user_task(&self, _caller: Caller, id: Uuid) -> Result<UserTaskView, ServiceError> {
        let mut read = self.read().await?;
        let result = timeout_at(read.deadline, rows::user_task(&mut read.connection, id)).await;
        let row = self.logged(read.end(result))?;
        let row = row.ok_or(ServiceError::NoSuchTask(id))?;
        let name = match self.definitions.get(row.definition).await {
            Ok(definition) => {
                let process = definition.process();
                let element = process.by_id.get(&row.element);
                let element = element.and_then(|idx| process.get_element(*idx));
                element.and_then(|element| element.name.clone())
            }
            Err(_) => None,
        };
        Ok(UserTaskView {
            id,
            name,
            definition: DefinitionRef {
                id: row.definition,
                key: row.definition_key.clone(),
                version: row.definition_version,
            },
            row,
        })
    }

    /// Finds the variables of an instance, those of the instance scope: running, as
    /// they are now, and after its end, the final ones. Then
    /// [`variable_page`](Self::variable_page) reads them, after the caller has made
    /// room for [`VariablePlan::memory`].
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn variables(
        &self,
        _caller: Caller,
        instance: Uuid,
        query: VariableQuery,
    ) -> Result<VariablePlan, ServiceError> {
        self.plan(instance, query).await
    }

    async fn plan(
        &self,
        instance: Uuid,
        query: VariableQuery,
    ) -> Result<VariablePlan, ServiceError> {
        let limit = i64::try_from(query.limit.saturating_add(1)).unwrap_or(i64::MAX);
        let mut read = self.read().await?;
        let after = query.after.as_deref();
        let result = rows::variables(&mut read.connection, instance, after, limit);
        let result = timeout_at(read.deadline, result).await;
        let found = self.logged(read.end(result))?;
        let (place, mut wanted) = found.ok_or(ServiceError::NoSuchInstance(instance))?;
        let all = wanted.len();
        wanted.truncate(query.limit);
        if query.with_values {
            // The first one always comes, so that the next page is another one.
            let mut left = query.max_len;
            let fits = wanted.iter().take_while(|variable| {
                let len = len(variable.json_size);
                let fits = len > query.max_len || len <= left;
                left = left.saturating_sub(if len > query.max_len { 0 } else { len });
                fits
            });
            let count = fits.count();
            wanted.truncate(count);
        }
        let more = all > wanted.len();
        Ok(VariablePlan {
            instance,
            query,
            place,
            wanted,
            more,
        })
    }

    /// Reads the values and writes the JSON. A value that alone is too long for the
    /// answer, or that cannot be read, is left out, and `omitted` says why.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`]. [`ServiceError::Busy`] if the variables change all the
    /// time.
    pub async fn variable_page(
        &self,
        caller: Caller,
        mut plan: VariablePlan,
    ) -> Result<VariablePage, ServiceError> {
        if !plan.query.with_values {
            return write(plan, HashMap::new()).await;
        }
        let memory = plan.memory();
        for again in 0..=READS_AGAIN {
            if again > 0 {
                plan = self
                    .variables(caller, plan.instance, plan.query.clone())
                    .await?;
                if plan.memory() > memory {
                    break;
                }
            }
            let wanted: Vec<_> = plan
                .wanted
                .iter()
                .filter(|variable| len(variable.json_size) <= plan.query.max_len)
                .cloned()
                .collect();
            let mut read = self.read().await?;
            let result = rows::values(&mut read.connection, plan.instance, plan.place, &wanted);
            let result = timeout_at(read.deadline, result).await;
            let values = self.logged(read.end(result))?;
            // In the history, nothing changes: a value that is not there is damaged.
            let is_old = values.len() < wanted.len() || values.iter().any(|v| v.value.is_none());
            if is_old && plan.place == rows::Place::Running && again < READS_AGAIN {
                continue;
            }
            let values = values.into_iter().map(|v| (v.name.clone(), v)).collect();
            return write(plan, values).await;
        }
        Err(ServiceError::Busy)
    }

    /// Waits for a connection that is meant for reads.
    async fn read(&self) -> Result<Reading, ServiceError> {
        let deadline = Instant::now() + READ_LIMIT;
        let place = timeout_at(deadline, self.reads.clone().acquire_owned()).await;
        let Ok(Ok(place)) = place else {
            return Err(ServiceError::Busy);
        };
        let connection = match timeout_at(deadline, tested(&self.pool)).await {
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => return Err(ServiceError::Busy),
            Ok(connection) => self.logged(connection)?,
        };
        Ok(Reading {
            connection,
            deadline,
            _place: place,
        })
    }

    /// Logs what a caller must not see, but not for every request. The shell of the
    /// commands logs its own errors.
    fn logged<T, E: Into<ServiceError>>(&self, result: Result<T, E>) -> Result<T, ServiceError> {
        result.map_err(|error| {
            let error = error.into();
            let database = match &error {
                ServiceError::Db(error) | ServiceError::Deploy(DeployError::Db(error)) => {
                    Some(error)
                }
                ServiceError::Command(CommandError::Definition(LoadError::Db(error))) => {
                    Some(&**error)
                }
                ServiceError::Deploy(
                    DeployError::Settings(_)
                    | DeployError::NotStorable { .. }
                    | DeployError::Timeout
                    | DeployError::UnknownResult
                    | DeployError::Lost,
                )
                | ServiceError::Lost => None,
                _ => return error,
            };
            let problem = match database {
                Some(error) => sqlstate(error).unwrap_or_else(|| "database".into()),
                None => error.to_string(),
            };
            if self.logged.is_new(problem) {
                let sqlstate = database.and_then(sqlstate);
                tracing::error!(sqlstate, %error, "a request has failed");
            }
            error
        })
    }
}

fn len(size: i64) -> usize {
    usize::try_from(size).unwrap_or(usize::MAX)
}

impl VariablePlan {
    /// About the most memory that [`Services::variable_page`] takes, the page
    /// included: the text of all values, the page, and one variable while it is
    /// read or received (`loading_memory` in `runtime/instance.rs`).
    pub fn memory(&self) -> usize {
        /// For the fields of a variable without its value, with its name twice.
        const ENTRY: usize = 512;

        let names = self.wanted.iter().map(|v| 2 * v.name.len() + ENTRY).sum();
        if !self.query.with_values {
            return names;
        }
        let fits = |v: &&rows::VariableInfo| len(v.json_size) <= self.query.max_len;
        let all = self.wanted.iter().filter(fits);
        let all = all.fold(0, |sum: usize, v| sum.saturating_add(len(v.json_size)));
        let one = self.wanted.iter().filter(fits).map(|v| {
            let json = len(v.json_size).saturating_mul(4);
            len(v.size).saturating_mul(6).saturating_add(json)
        });
        all.saturating_mul(3)
            .saturating_add(one.max().unwrap_or(0))
            .saturating_add(names)
    }
}

/// A text that ends with an error before it is longer than `left`.
struct Limited<'a> {
    text: &'a mut Vec<u8>,
    max: usize,
}

impl Write for Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.text.len() + bytes.len() > self.max {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.text.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A variable without its value.
struct Bare<'a> {
    info: &'a rows::VariableInfo,
    omitted: Option<&'static str>,
}

impl Serialize for Bare<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", &self.info.kind)?;
        map.serialize_entry("size", &self.info.size)?;
        if let Some(reason) = self.omitted {
            map.serialize_entry("omitted", reason)?;
        }
        map.end()
    }
}

/// Reads the values and writes the JSON on a thread of its own, because large ones
/// take a while.
async fn write(
    plan: VariablePlan,
    values: HashMap<String, rows::VariableText>,
) -> Result<VariablePage, ServiceError> {
    let written = tokio::task::spawn_blocking(move || write_now(&plan, values)).await;
    written.map_err(|_| ServiceError::Lost)
}

fn write_now(plan: &VariablePlan, mut values: HashMap<String, rows::VariableText>) -> VariablePage {
    let max_len = plan.query.max_len;
    let mut json = vec![b'{'];
    let mut last = None;
    let mut more = plan.more;
    for info in &plan.wanted {
        let before = json.len();
        let value = values.remove(&info.name);
        let variable = value.and_then(|text| {
            let read = Variable::from_stored(&text.kind, text.value.as_deref()?);
            if read.is_err() {
                let (instance, name) = (plan.instance, quote(&info.name));
                tracing::warn!(%instance, name, "a stored variable cannot be read");
            }
            read.ok()
        });
        let mut entry = |value: &dyn Fn(&mut Limited<'_>) -> serde_json::Result<()>| {
            json.truncate(before);
            // The end of the object needs a byte, too.
            let mut text = Limited {
                text: &mut json,
                max: max_len.saturating_sub(1),
            };
            let written = (|| {
                if before > 1 {
                    text.write_all(b",").map_err(serde_json::Error::io)?;
                }
                serde_json::to_writer(&mut text, &info.name)?;
                text.write_all(b":").map_err(serde_json::Error::io)?;
                value(&mut text)
            })();
            written.is_ok()
        };
        let bare = |omitted| {
            move |text: &mut Limited<'_>| serde_json::to_writer(text, &Bare { info, omitted })
        };
        let fits = if !plan.query.with_values {
            entry(&bare(None))
        } else if let Some(variable) = variable {
            let numbers = plan.query.numbers;
            entry(&|text| serde_json::to_writer(text, &variable.to_client(numbers)))
                // Alone it is too long, so it never fits.
                || (before == 1 && entry(&bare(Some("too-large"))))
        } else if len(info.json_size) > max_len {
            entry(&bare(Some("too-large")))
        } else {
            entry(&bare(Some("unreadable")))
        };
        if !fits {
            json.truncate(before);
            more = true;
            break;
        }
        last = Some(info.name.clone());
    }
    json.push(b'}');
    VariablePage {
        json,
        next: last.filter(|_| more),
    }
}
