//! Lists of instances, tasks and jobs (API-2, ADR-0068 point 3). What each one reads is
//! bounded, see [`agata_store_pg::list`].

use std::collections::HashMap;

use agata_store_pg::list as rows;
use sqlx::PgConnection;
use tokio::time::Instant;
use uuid::Uuid;

use super::external_tasks::End;
use super::{Caller, DefinitionRef, JobState, READ_LIMIT, ServiceError, Services, Statement};
use super::{UserTaskView, job_state};

pub use agata_store_pg::list::{
    ExternalTask as ListedExternalTask, ExternalTaskFilter, Instance as ListedInstance,
    InstanceFilter, JobFilter, Order, Range, States, UserTaskFilter,
};

/// The most entries of a page.
pub const MAX_PAGE: usize = 100;

/// The most memory for the candidates of all tasks of a page, unless its first one needs
/// more alone. The other texts of a page have less than that together.
const MAX_CANDIDATES: i64 = 1024 * 1024;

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

    /// User tasks that wait. A page can have fewer than wanted, although there are more.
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
        let (page, guard) = page.await?;
        // One after another, so that a page with many definitions leaves room for others
        // that need one.
        let mut names = HashMap::new();
        for (_, row) in &page.items {
            let elements: &mut HashMap<_, _> = names.entry(row.definition).or_default();
            elements.insert(row.element.clone(), None);
        }
        for (definition, elements) in &mut names {
            let Some(definition) = self.usable_definition(*definition).await? else {
                continue;
            };
            for (element, name) in elements {
                *name = super::element_name(&definition, element);
            }
        }
        let items = page.items.into_iter().map(|(id, row)| UserTaskView {
            id,
            name: names
                .get(&row.definition)
                .and_then(|elements| elements.get(&row.element)?.clone()),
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

    /// Reads a page of any list, with the time and the plans that such a read may have.
    /// Every list goes through here, so this is also the place for what a caller may not
    /// see (M7).
    async fn page<T: Send + 'static, G: Send + 'static>(
        &self,
        _caller: Caller,
        guard: G,
        statement: impl for<'c> FnOnce(&'c mut PgConnection) -> Statement<'c, rows::Page<T>>
        + Send
        + 'static,
    ) -> Result<(Page<T>, G), ServiceError> {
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
        for id in page.damaged {
            if self.logged.is_new(format!("damaged {id}")) {
                tracing::warn!(%id, "a stored row cannot be read, so a list is without it");
            }
        }
        let page = Page {
            items: page.entries,
            next: page.next,
        };
        Ok((page, guard))
    }
}

/// A page for which there is room.
fn short(range: Range) -> Range {
    Range {
        limit: range.limit.clamp(1, MAX_PAGE),
        ..range
    }
}
