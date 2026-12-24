//! The definitions that this node uses, loaded from the database (DEP-6,
//! ADR-0063).

use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::time::Duration;

use agata_model::Diagnostic;
use agata_model::diagnostics::quote;
use agata_store_pg::definition as rows;
use agata_store_pg::{Pool, tested};
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

use super::cache::{Cache, Failure};
use super::logged::Logged;
use super::slots::ComputingSlots;
use crate::core::{DecodeError, Definition, MAX_STORED_LEN};
use crate::expr::ExprOptions;

/// The default limit of the cache, as [`Definition::memory`] estimates it.
pub const MAX_CACHED_MEMORY: usize = 64 * 1024 * 1024;

/// The most memory of a definition that can be deployed, as
/// [`Definition::memory`] estimates it. Every cache has room for one, so none is
/// loaded again for each use.
pub const MAX_DEFINITION_MEMORY: usize = 16 * 1024 * 1024;

/// How many definitions are read at once: a large one needs a lot of memory.
const LOADS: usize = 2;

/// How long a definition may wait for others, then for the database, and then
/// for a computing slot.
const LOAD_LIMIT: Duration = Duration::from_secs(30);

/// How many definitions can be loaded or wait for it. A load goes on when its
/// caller has given up, so many unknown IDs could pile up otherwise.
const MAX_LOADING: usize = 32;

/// The definitions of this node. Cheap to clone; all clones share one cache.
///
/// Definitions never change, so nothing in the cache gets old. Which version is
/// the latest one is asked of the database every time.
#[derive(Clone)]
pub struct Definitions {
    cache: Arc<Cache<Definition, LoadError>>,
    source: Source,
    /// With a turn and a computing slot of its own, only for a `Cancel`.
    to_cancel: Source,
}

/// Why a definition cannot be used. Nothing of this is kept: the next call tries
/// again. Other definitions are not affected.
///
/// The messages have no text of the stored definition.
#[derive(Clone, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    #[error("there is no process definition {0}")]
    NotFound(Uuid),
    /// Nothing in this version writes one, and it could not protect it.
    #[error("the process definition {0} belongs to a tenant, which this version does not support")]
    Tenant(Uuid),
    /// It is damaged, or this node cannot read it: [`DecodeError::Format`] and
    /// [`DecodeError::TimeZone`] can be different on another node.
    #[error("the process definition {id} cannot be loaded: {}", without_values(.cause))]
    Unusable { id: Uuid, cause: Arc<DecodeError> },
    /// Too many other definitions are being loaded. Trying again later can help.
    #[error("too many process definitions are being loaded")]
    Busy,
    /// The database was too slow, or other definitions that are being loaded.
    #[error("the process definition was not loaded in time")]
    Timeout,
    #[error("loading the process definition has ended without a result")]
    Lost,
    #[error("the process definition could not be read: {0}")]
    Db(Arc<sqlx::Error>),
}

/// Only the message: the details can have text of the document or values of a
/// row.
impl fmt::Debug for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LoadError({self})")
    }
}

/// One version of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefinitionVersion {
    pub id: Uuid,
    pub version: i32,
}

impl Definitions {
    /// `options` are those of this node, see [`Definition::decode`]. `max_memory`
    /// limits what is kept, not the definitions that are in use. The usual value
    /// is [`MAX_CACHED_MEMORY`], and the smallest one [`MAX_DEFINITION_MEMORY`].
    pub fn new(pool: Pool, options: ExprOptions, max_memory: usize) -> Self {
        let source = Source {
            pool,
            options: Arc::new(options),
            loads: Arc::new(Semaphore::new(LOADS)),
            connections: None,
            slots: ComputingSlots::default(),
            logged: Arc::default(),
        };
        let to_cancel = Source {
            loads: Arc::new(Semaphore::new(1)),
            slots: ComputingSlots::new(1),
            ..source.clone()
        };
        let max_memory = max_memory.max(MAX_DEFINITION_MEMORY);
        Self {
            cache: Arc::new(Cache::new(max_memory, MAX_LOADING)),
            source,
            to_cancel,
        }
    }

    /// Reads definitions in these computing slots, which the node shares.
    #[must_use]
    pub fn with_slots(mut self, slots: ComputingSlots) -> Self {
        self.source.slots = slots;
        self
    }

    /// Uses only so many connections, which it shares with others. Those that a `Cancel`
    /// needs do not count: it has its own.
    #[must_use]
    pub(crate) fn with_connections(mut self, connections: Arc<Semaphore>) -> Self {
        self.source.connections = Some(connections);
        self
    }

    /// The definition, if it is in the cache.
    pub(super) fn cached(&self, id: Uuid) -> Option<Arc<Definition>> {
        self.cache.peek(id)
    }

    /// The definition, from the cache or the database. Many callers at once load
    /// it only once, and one that gives up does not stop it.
    ///
    /// It needs a connection of its own if the definition is not in the cache, so
    /// call it before you hold one.
    ///
    /// # Errors
    ///
    /// A [`LoadError`]. An expression that this node cannot compile is none: the
    /// log names its element, and only evaluating it is an error.
    pub async fn get(&self, id: Uuid) -> Result<Arc<Definition>, LoadError> {
        let load = self.source.clone().load(id);
        self.cache
            .get(id, load)
            .await
            .map_err(|failure| match failure {
                Failure::Load(error) => error,
                Failure::Full => LoadError::Busy,
                Failure::Lost => LoadError::Lost,
            })
    }

    /// As [`get`](Self::get), but it waits neither for the definitions of others nor
    /// for their computing slots. Whoever gives up also stops the loading.
    pub(super) async fn get_to_cancel(&self, id: Uuid) -> Result<Arc<Definition>, LoadError> {
        if let Some(definition) = self.cached(id) {
            return Ok(definition);
        }
        let (definition, memory) = self.to_cancel.clone().load(id).await?;
        Ok(self.cache.put(id, definition, memory))
    }

    /// The latest version of the process `key`, as the database has it now.
    ///
    /// # Errors
    ///
    /// Only those of the database.
    pub async fn latest(&self, key: &str) -> Result<Option<DefinitionVersion>, sqlx::Error> {
        let _place = self.source.place().await;
        let mut connection = tested(&self.source.pool).await?;
        let latest = rows::latest(&mut connection, key).await?;
        Ok(latest.map(|(id, version)| DefinitionVersion { id, version }))
    }
}

/// Where definitions come from.
#[derive(Clone)]
struct Source {
    pool: Pool,
    options: Arc<ExprOptions>,
    loads: Arc<Semaphore>,
    /// `None` if nobody limits them.
    connections: Option<Arc<Semaphore>>,
    slots: ComputingSlots,
    logged: Arc<Logged<Uuid>>,
}

impl Source {
    async fn load(self, id: Uuid) -> Result<(Definition, usize), LoadError> {
        let _turn = match tokio::time::timeout(LOAD_LIMIT, self.loads.acquire()).await {
            Ok(Ok(turn)) => turn,
            Ok(Err(_)) => return Err(LoadError::Lost),
            Err(_) => return Err(LoadError::Timeout),
        };
        let row = match tokio::time::timeout(LOAD_LIMIT, self.row(id)).await {
            Ok(Ok(Some(row))) => row,
            Ok(Ok(None)) => return Err(LoadError::NotFound(id)),
            Ok(Err(error)) => return Err(LoadError::Db(Arc::new(error))),
            Err(_) => return Err(LoadError::Timeout),
        };
        if row.has_tenant {
            if self.logged.is_new(id) {
                let (key, version) = (quote(&row.key), row.version);
                tracing::error!(definition = %id, key, version, "a process definition belongs to a tenant and is not loaded");
            }
            return Err(LoadError::Tenant(id));
        }
        let rows::Stored {
            key,
            version,
            format,
            len,
            compiled,
            has_tenant: _,
        } = row;
        let options = self.options.clone();
        let name = key.clone();
        // No connection is held here, and whoever has a slot never waits for a
        // definition.
        let slot = match tokio::time::timeout(LOAD_LIMIT, self.slots.acquire()).await {
            Ok(slot) => slot,
            Err(_) => return Err(LoadError::Timeout),
        };
        let decoded = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let Some(compiled) = compiled else {
                let len = usize::try_from(len).unwrap_or_default();
                return Err(DecodeError::TooLarge { len });
            };
            let (definition, diagnostics) = Definition::decode(format, &compiled, &options)?;
            if definition.process().key != name {
                return Err(DecodeError::Damaged("it is another process".into()));
            }
            Ok((definition, diagnostics))
        })
        .await
        .map_err(|_| LoadError::Lost)?;
        match decoded {
            Ok((definition, diagnostics)) => {
                if !diagnostics.is_empty() && self.logged.is_new(id) {
                    let (key, elements) = (quote(&key), elements(&diagnostics));
                    tracing::warn!(definition = %id, key, version, elements, "this node cannot evaluate some expressions of a process definition");
                }
                let memory = definition.memory();
                Ok((definition, memory))
            }
            Err(cause) => {
                if self.logged.is_new(id) {
                    let (key, cause) = (quote(&key), without_values(&cause));
                    tracing::error!(definition = %id, key, version, cause, "a process definition cannot be loaded");
                }
                let cause = Arc::new(cause);
                Err(LoadError::Unusable { id, cause })
            }
        }
    }

    /// A place for a connection. Nobody closes them.
    async fn place(&self) -> Option<SemaphorePermit<'_>> {
        self.connections.as_ref()?.acquire().await.ok()
    }

    async fn row(&self, id: Uuid) -> Result<Option<rows::Stored>, sqlx::Error> {
        let _place = self.place().await;
        let mut connection = tested(&self.pool).await?;
        let max_len = i32::try_from(MAX_STORED_LEN).unwrap_or(i32::MAX);
        rows::load(&mut connection, id, max_len).await
    }
}

/// The elements of the diagnostics with their codes. The messages are left out,
/// because they can have parts of an expression.
fn elements(diagnostics: &[Diagnostic]) -> String {
    const NAMED: usize = 10;

    let mut text = String::new();
    for diagnostic in diagnostics.iter().take(NAMED) {
        let element = diagnostic.element_id.as_deref().unwrap_or("-");
        let separator = if text.is_empty() { "" } else { ", " };
        // Writing to a string never fails.
        let _ = write!(text, "{separator}{} ({}", quote(element), diagnostic.code);
        if let Some(line) = diagnostic.line {
            let _ = write!(text, ", line {line}");
        }
        text.push(')');
    }
    if diagnostics.len() > NAMED {
        let _ = write!(text, " and {} more", diagnostics.len() - NAMED);
    }
    text
}

/// The message of an error without text of the document, which can be part of an
/// expression.
fn without_values(cause: &DecodeError) -> String {
    match cause {
        DecodeError::Json { line, column, .. } => {
            format!("the stored definition is damaged at line {line} column {column}")
        }
        other => other.to_string(),
    }
}
