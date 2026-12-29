//! Lists of instances, tasks and jobs (API-2, ADR-0068 point 3). For what each one reads, see
//! [`agata_store_pg::list`].

use std::collections::HashMap;
use std::time::Duration;

use agata_store_pg::list as rows;
use agata_store_pg::read::UserTask;
use sqlx::PgConnection;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use super::external_tasks::{End, cut};
use super::{Caller, DefinitionRef, JobState, READ_LIMIT, ServiceError, Services, Statement};
use super::{UserTaskView, job_state};

pub use agata_store_pg::list::{
    ExternalTask as ListedExternalTask, ExternalTaskFilter, Instance as ListedInstance,
    InstanceFilter, JobFilter, Order, Range, States, UserTaskFilter,
};

/// The most entries of a page.
pub const MAX_PAGE: usize = 100;

/// The most memory for the candidates of all tasks of a page, unless its first one needs
/// more alone. The other texts of a task, such as its IDs, its form and its assignee, have at
/// most 1 KiB each with the usual limits, and its name has [`MAX_LISTED_NAME`].
const MAX_CANDIDATES: i64 = 1024 * 1024;

/// The longest name of an element in a list, in bytes. A longer one is cut: a model can have
/// names of many kilobytes, and each task of a page would have its own copy.
pub(super) const MAX_LISTED_NAME: usize = 1024;

/// How long a page waits for the definitions of its tasks, for all of them together. Without
/// them, only the names are missing.
const NAMES_LIMIT: Duration = Duration::from_secs(2);

/// How many definitions a page loads at most. Those that this node has in memory do not
/// count, so the next page of the same tasks can have more names.
const MAX_LOADS: usize = 10;

/// A part of a list.
pub struct Page<T> {
    pub items: Vec<T>,
    /// The ID after which the next page begins, if there can be one.
    pub next: Option<Uuid>,
}

/// A job that waits, runs or has failed.
pub struct ListedJob {
    pub id: Uuid,
    /// Jobs of later versions can be without an instance, and so without the others.
    pub instance: Option<Uuid>,
    pub definition: Option<DefinitionRef>,
    pub element: Option<String>,
    pub state: JobState,
    pub created_at: jiff::Timestamp,
}

impl Services {
    /// Instances, running and ended. `guard` stands for [`READ_MEMORY`](super::READ_MEMORY),
    /// as for the other lists.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`], as for the other lists.
    pub async fn instances<G: Send + 'static>(
        &self,
        caller: Caller,
        filter: InstanceFilter,
        range: Range,
        guard: G,
    ) -> Result<(Page<ListedInstance>, G), ServiceError> {
        self.page(caller, guard, move |connection| {
            Box::pin(async move { rows::instances(connection, &filter, short(range)).await })
        })
        .await
    }

    /// User tasks that wait. A page can have fewer than wanted, although there are more. Long
    /// names are cut, and a name is missing if its definition was not there in time.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn user_tasks<G: Send + 'static>(
        &self,
        caller: Caller,
        filter: UserTaskFilter,
        range: Range,
        guard: G,
    ) -> Result<(Page<UserTaskView>, G), ServiceError> {
        let page = self.page(caller, guard, move |connection| {
            Box::pin(async move {
                rows::user_tasks(connection, &filter, short(range), MAX_CANDIDATES).await
            })
        });
        let (mut page, guard) = page.await?;
        let mut names = self.listed_names(&mut page.items).await;
        let items = page.items.into_iter().map(|(id, row)| UserTaskView {
            id,
            name: names.remove(&id),
            definition: DefinitionRef {
                id: row.definition,
                key: row.definition_key.clone(),
                version: row.definition_version,
            },
            row,
        });
        let page = Page {
            items: items.collect(),
            next: page.next,
        };
        Ok((page, guard))
    }

    /// The names of these tasks, by the ID of the task. The definitions of those without a name
    /// of their own are loaded one after another, so that others who need one get their turn.
    async fn listed_names(&self, tasks: &mut [(Uuid, UserTask)]) -> HashMap<Uuid, String> {
        let deadline = Instant::now() + NAMES_LIMIT;
        let mut of_definition: HashMap<_, Vec<_>> = HashMap::new();
        let mut definitions = Vec::new();
        let (mut names, mut loads) = (HashMap::new(), 0);
        for (id, task) in tasks {
            if let Some(mut name) = super::own_name(task) {
                cut(&mut name, MAX_LISTED_NAME);
                names.extend(name.map(|name| (*id, name)));
                continue;
            }
            let of_definition = of_definition.entry(task.definition).or_default();
            if of_definition.is_empty() {
                definitions.push(task.definition);
            }
            of_definition.push((*id, &task.element));
        }
        for id in definitions {
            let mut definition = self.definitions.cached(id);
            // A load goes on when nobody waits for it any more, so none begins too late.
            if definition.is_none() && loads < MAX_LOADS && Instant::now() < deadline {
                loads += 1;
                // An error is in the log. The page is there without these names.
                let loaded = timeout_at(deadline, self.usable_definition(id)).await;
                definition = loaded.ok().and_then(Result::ok).flatten();
            }
            let Some(definition) = definition else {
                continue;
            };
            for (task, element) in of_definition.remove(&id).unwrap_or_default() {
                let mut name = super::element_name(&definition, element).map(str::to_owned);
                cut(&mut name, MAX_LISTED_NAME);
                names.extend(name.map(|name| (task, name)));
            }
        }
        names
    }

    /// External tasks that wait, are locked or have failed.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn external_tasks<G: Send + 'static>(
        &self,
        caller: Caller,
        filter: ExternalTaskFilter,
        range: Range,
        guard: G,
    ) -> Result<(Page<ListedExternalTask>, G), ServiceError> {
        self.page(caller, guard, move |connection| {
            Box::pin(async move { rows::external_tasks(connection, &filter, short(range)).await })
        })
        .await
    }

    /// Jobs that wait, run or have failed.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`].
    pub async fn jobs<G: Send + 'static>(
        &self,
        caller: Caller,
        filter: JobFilter,
        range: Range,
        guard: G,
    ) -> Result<(Page<ListedJob>, G), ServiceError> {
        let page = self.page(caller, guard, move |connection| {
            Box::pin(rows::jobs(connection, filter, short(range)))
        });
        let (page, guard) = page.await?;
        let items = page.items.into_iter().map(|row| ListedJob {
            id: row.id,
            instance: row.instance,
            definition: row
                .definition
                .map(|(id, key, version)| DefinitionRef { id, key, version }),
            element: row.element,
            state: job_state(row.job),
            created_at: row.created_at,
        });
        let page = Page {
            items: items.collect(),
            next: page.next,
        };
        Ok((page, guard))
    }

    /// As [`page_if_any`](Self::page_if_any), for a list that can begin at every place.
    async fn page<T: Send + 'static, G: Send + 'static>(
        &self,
        caller: Caller,
        guard: G,
        statement: impl for<'c> FnOnce(&'c mut PgConnection) -> Statement<'c, rows::Page<T>>
        + Send
        + 'static,
    ) -> Result<(Page<T>, G), ServiceError> {
        let page = self.page_if_any(caller, guard, move |connection| {
            Box::pin(async move { statement(connection).await.map(Some) })
        });
        let (page, guard) = page.await?;
        Ok((page.ok_or(ServiceError::Lost)?, guard))
    }

    /// Reads a page of any list, with the time and the plans that such a read may have.
    /// Every list goes through here, so this is also the place for what a caller may not
    /// see (M7).
    pub(super) async fn page_if_any<T: Send + 'static, G: Send + 'static>(
        &self,
        _caller: Caller,
        guard: G,
        statement: impl for<'c> FnOnce(&'c mut PgConnection) -> Statement<'c, Option<rows::Page<T>>>
        + Send
        + 'static,
    ) -> Result<(Option<Page<T>>, G), ServiceError> {
        let read = self.transaction(
            &self.reads,
            guard,
            Instant::now() + READ_LIMIT,
            false,
            move |connection, _| {
                Box::pin(async move { Ok(End::Rollback(statement(connection).await?)) })
            },
            |_| {},
        );
        let (page, guard) = read.await?;
        let Some(page) = page else {
            return Ok((None, guard));
        };
        for id in page.damaged {
            if self.logged.is_new(format!("damaged {id}")) {
                tracing::warn!(%id, "a stored row cannot be read, so a list is without it");
            }
        }
        let page = Page {
            items: page.entries,
            next: page.next,
        };
        Ok((Some(page), guard))
    }
}

/// A page for which there is room.
pub(super) fn short(range: Range) -> Range {
    Range {
        limit: range.limit.clamp(1, MAX_PAGE),
        ..range
    }
}
