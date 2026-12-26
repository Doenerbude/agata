//! Process definitions and their files (API-2, DEP-2). They never change, so a file has
//! the size that it had a moment ago.

use agata_store_pg::definition as files;
use agata_store_pg::list as rows;
use uuid::Uuid;

use super::external_tasks::cut;
use super::lists::{MAX_LISTED_NAME, short};
use super::{Caller, Page, Range, ServiceError, Services};
use crate::core::is_readable;
use crate::runtime::{CommandError, LoadError};

pub use agata_store_pg::list::DefinitionFilter;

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

/// The file from which a definition was deployed.
pub struct DefinitionFile {
    /// As it was deployed: not safe as the name of a file on a disk.
    pub name: String,
    pub content: Vec<u8>,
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

    /// One process definition. `guard` stands for [`READ_MEMORY`](super::READ_MEMORY).
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn definition<G: Send + 'static>(
        &self,
        _caller: Caller,
        id: Uuid,
        guard: G,
    ) -> Result<(DefinitionView, G), ServiceError> {
        let row = self.read(guard, move |connection| {
            Box::pin(rows::definition(connection, id, NAME_CHARS))
        });
        let (row, guard) = row.await?;
        Ok((row.ok_or(ServiceError::NoSuchDefinition)?.into(), guard))
    }

    /// The file of a definition. `room` makes room for so many bytes, or returns `None` if
    /// there is none in time; it comes with the result. `turn` is for reading, and is free
    /// again when the file is read.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`]. [`ServiceError::Busy`] if there is no room.
    pub async fn definition_file<T, G, R>(
        &self,
        _caller: Caller,
        id: Uuid,
        turn: T,
        room: impl FnOnce(usize) -> R,
    ) -> Result<(DefinitionFile, G), ServiceError>
    where
        T: Send + 'static,
        G: Send + 'static,
        R: Future<Output = Option<G>>,
    {
        let info = self.read(turn, move |connection| {
            Box::pin(files::file(connection, id))
        });
        let (info, turn) = info.await?;
        let info = info.ok_or(ServiceError::NoSuchDefinition)?;
        if info.has_tenant {
            return Err(CommandError::Definition(LoadError::Tenant(id)).into());
        }
        let len = info.len;
        let guard = room(file_memory(usize::try_from(len).unwrap_or_default())).await;
        let guard = (turn, guard.ok_or(ServiceError::Busy)?);
        let content = self.read(guard, move |connection| {
            Box::pin(files::content(connection, id, len))
        });
        let (content, (_, guard)) = content.await?;
        let file = DefinitionFile {
            name: info.name,
            content: content.ok_or(ServiceError::NoSuchDefinition)?,
        };
        Ok((file, guard))
    }
}
