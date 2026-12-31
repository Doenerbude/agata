//! Process definitions and their files (API-2, DEP-2). They never change, so a file has
//! the size that it had a moment ago.

use std::collections::BTreeSet;

use agata_store_pg::begin_read;
use agata_store_pg::definition as files;
use agata_store_pg::list as rows;
use agata_store_pg::message as messages;
use agata_store_pg::schedule as schedules;
use uuid::Uuid;

use super::external_tasks::cut;
use super::lists::{MAX_LISTED_NAME, short};
use super::{Caller, Page, Range, ServiceError, Services};
use crate::core::is_readable;
use crate::expr::CompiledExpression;
use crate::runtime::{CommandError, LoadError};

pub use agata_store_pg::list::DefinitionFilter;
pub use agata_store_pg::schedule::Starts;

/// One more character than a name can have tells that it is cut.
const NAME_CHARS: i32 = MAX_LISTED_NAME as i32 + 1;

/// The memory for reading a file besides its content.
const FILE_OVERHEAD: usize = 64 * 1024;

/// The most memory for reading a file of so many bytes: the message of the database, whose
/// buffer grows, and the content.
fn file_memory(len: usize) -> usize {
    len.saturating_mul(4).saturating_add(FILE_OVERHEAD)
}

/// A version of a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionView {
    pub id: Uuid,
    pub key: String,
    pub version: i32,
    /// At most 1 KiB, as the version tag: a longer one is cut.
    pub name: Option<String>,
    pub version_tag: Option<String>,
    pub deployment: Uuid,
    pub created_at: jiff::Timestamp,
    /// Whether this node knows its format and may use it. Only loading it tells whether it is
    /// damaged.
    pub startable: bool,
}

impl From<rows::Definition> for DefinitionView {
    fn from(mut row: rows::Definition) -> Self {
        cut(&mut row.name, MAX_LISTED_NAME);
        cut(&mut row.version_tag, MAX_LISTED_NAME);
        Self {
            id: row.id,
            key: row.key,
            version: row.version,
            name: row.name,
            version_tag: row.version_tag,
            deployment: row.deployment,
            created_at: row.created_at,
            startable: !row.has_tenant && is_readable(row.format),
        }
    }
}

/// The most names of messages of one definition that are shown. Each of them is counted.
pub const MAX_MESSAGES_SHOWN: usize = 20;

/// Up to how many that wait for a name are counted for a definition.
const MAX_WAITING_SHOWN: u32 = 1_000;

/// The messages that the elements of a definition wait for. A name that is computed is not
/// among them, because it is only known in an instance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Messages {
    /// By name, at most [`MAX_MESSAGES_SHOWN`].
    pub messages: Vec<WaitingMessage>,
    /// Whether there are more names.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingMessage {
    pub name: String,
    /// How many wait for a message with this name now, in all processes, counted up to 1,000
    /// or the smaller
    /// [`CommandOptions::max_message_candidates`](crate::runtime::CommandOptions).
    pub waiting: u32,
    pub more_waiting: bool,
}

/// The file from which a definition was deployed, without its content.
pub struct DefinitionFile {
    definition: Uuid,
    /// As it was deployed: not safe as the name of a file on a disk.
    pub name: String,
    len: i32,
}

impl DefinitionFile {
    /// The most memory that [`Services::definition_content`] takes.
    pub fn memory(&self) -> usize {
        file_memory(usize::try_from(self.len).unwrap_or_default())
    }
}

impl Services {
    /// Process definitions, also those that this node cannot start. `guard` stands for
    /// [`READ_MEMORY`](super::READ_MEMORY).
    ///
    /// # Errors
    ///
    /// A [`ServiceError`]. [`ServiceError::NoSuchPlace`] if the page has to begin after a
    /// definition that is not there.
    pub async fn definitions<G: Send + 'static>(
        &self,
        caller: Caller,
        filter: DefinitionFilter,
        range: Range,
        guard: G,
    ) -> Result<(Page<DefinitionView>, G), ServiceError> {
        let page = self.page_if_any(caller, guard, move |connection| {
            Box::pin(async move {
                rows::definitions(connection, &filter, short(range), NAME_CHARS).await
            })
        });
        let (page, guard) = page.await?;
        let page = page.ok_or(ServiceError::NoSuchPlace)?;
        let page = Page {
            items: page.items.into_iter().map(DefinitionView::from).collect(),
            next: page.next,
        };
        Ok((page, guard))
    }

    /// One process definition with its starts by a timer. `guard` stands for [`READ_MEMORY`](super::READ_MEMORY).
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn definition<G: Send + 'static>(
        &self,
        _caller: Caller,
        id: Uuid,
        guard: G,
    ) -> Result<(DefinitionView, Starts, G), ServiceError> {
        let found = self.read(guard, move |connection| {
            Box::pin(async move {
                let row = rows::definition(connection, id, NAME_CHARS).await?;
                let starts = schedules::starts(connection, id).await?;
                Ok(row.zip(starts))
            })
        });
        let (found, guard) = found.await?;
        let (row, starts) = found.ok_or(ServiceError::NoSuchDefinition)?;
        Ok((row.into(), starts, guard))
    }

    /// The messages of a definition. `None` if this node cannot use it. `guard` stands for
    /// [`READ_MEMORY`](super::READ_MEMORY).
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn definition_messages<G: Send + 'static>(
        &self,
        _caller: Caller,
        id: Uuid,
        guard: G,
    ) -> Result<(Option<Messages>, G), ServiceError> {
        let Some(definition) = self.usable_definition(id).await? else {
            return Ok((None, guard));
        };
        let elements = definition.process().elements.iter();
        let names = elements.filter_map(|element| {
            let name = element.behavior.message()?.name;
            match definition.expressions().get(name) {
                Some(CompiledExpression::Literal(name)) => Some(name.trim().to_owned()),
                _ => None,
            }
        });
        let names: BTreeSet<String> = names.collect();
        let more = names.len() > MAX_MESSAGES_SHOWN;
        let names: Vec<_> = names.into_iter().take(MAX_MESSAGES_SHOWN).collect();
        if names.is_empty() {
            return Ok((Some(Messages::default()), guard));
        }
        let max = self.commands.max_message_candidates();
        let max = max.min(MAX_WAITING_SHOWN);
        let counted = self.read(guard, move |connection| {
            Box::pin(async move {
                let limit = i64::from(max).saturating_add(1);
                let mut transaction = begin_read(connection).await?;
                let counts = messages::waiting(&mut transaction, &names, limit).await?;
                transaction.rollback().await?;
                Ok((names, counts))
            })
        });
        let ((names, counts), guard) = counted.await?;
        let messages = names.into_iter().zip(counts);
        let messages = messages.map(|(name, waiting)| WaitingMessage {
            name,
            waiting: u32::try_from(waiting).unwrap_or(max).min(max),
            more_waiting: waiting > i64::from(max),
        });
        let messages = messages.collect();
        Ok((Some(Messages { messages, more }), guard))
    }

    /// The file of a definition, whose content is not read yet.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn definition_file<G: Send + 'static>(
        &self,
        _caller: Caller,
        id: Uuid,
        guard: G,
    ) -> Result<(DefinitionFile, G), ServiceError> {
        let info = self.read(guard, move |connection| {
            Box::pin(files::file(connection, id))
        });
        let (info, guard) = info.await?;
        let info = info.ok_or(ServiceError::NoSuchDefinition)?;
        if info.has_tenant {
            return Err(CommandError::Definition(LoadError::Tenant(id)).into());
        }
        let file = DefinitionFile {
            definition: id,
            name: info.name,
            len: info.len,
        };
        Ok((file, guard))
    }

    /// The content of a file, byte for byte. `guard` stands for [`DefinitionFile::memory`].
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn definition_content<G: Send + 'static>(
        &self,
        file: &DefinitionFile,
        guard: G,
    ) -> Result<(Vec<u8>, G), ServiceError> {
        let (id, len) = (file.definition, file.len);
        let content = self.read(guard, move |connection| {
            Box::pin(files::content(connection, id, len))
        });
        let (content, guard) = content.await?;
        Ok((content.ok_or(ServiceError::NoSuchDefinition)?, guard))
    }
}
