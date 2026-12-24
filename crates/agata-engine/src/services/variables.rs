//! Reading the variables of an instance in pages.
//!
//! How much memory a page needs is only known from the sizes of its variables. So they
//! are read first, then the caller makes room, and then the page is chosen again and
//! read, both in one snapshot: it never needs more than there is room for, and a value
//! that is missing is a damaged one.

use std::collections::HashMap;
use std::io::{self, Write};

use agata_model::diagnostics::quote;
use agata_store_pg::read::{self as rows, VariableInfo, VariableText};
use serde::Serialize;
use serde::ser::SerializeMap;
use sqlx::PgTransaction;
use tokio::task::spawn_blocking;
use uuid::Uuid;

use super::{Caller, ServiceError, Services};
use crate::variable::{Numbers, Variable};

/// How often there is another try with more room, if the variables have grown.
const TRIES_AGAIN: usize = 3;

/// The memory for a variable without its value, which its name decides.
pub(super) const fn entry_memory(name: usize) -> usize {
    4 * name + 512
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
    /// A page ends before it needs more memory than this, unless its only variable
    /// does.
    pub max_memory: usize,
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

/// The variables of a page.
struct Chosen {
    variables: Vec<VariableInfo>,
    /// Whether there are more.
    more: bool,
    memory: usize,
}

/// What a page has, before it is written.
struct Found {
    chosen: Chosen,
    values: Vec<VariableText>,
}

impl Services {
    /// The variables of an instance, those of the instance scope: running, as they
    /// are now, and after its end, the final ones.
    ///
    /// `room` makes room for so many bytes, or returns `None` if there is none in
    /// time. The result comes with it. If the variables grow meanwhile, it is called
    /// again, after what it has returned was dropped.
    ///
    /// A value that alone is too long for the answer, or that is damaged, is left out,
    /// and `omitted` says why.
    ///
    /// # Errors
    ///
    /// A [`ServiceError`]. [`ServiceError::Busy`] if there is no room, or if the
    /// variables grow all the time.
    pub async fn variables<G: Send + 'static, R: Future<Output = Option<G>>>(
        &self,
        _caller: Caller,
        instance: Uuid,
        query: VariableQuery,
        room: impl Fn(usize) -> R,
    ) -> Result<(VariablePage, G), ServiceError> {
        let mut memory = if query.with_values {
            let sizes = query.clone();
            let sizes = self.read((), move |connection| {
                Box::pin(async move {
                    let mut snapshot = rows::snapshot(connection).await?;
                    let found = choose(&mut snapshot, instance, &sizes, sizes.max_memory).await?;
                    snapshot.rollback().await?;
                    Ok(found.map(|(_, chosen)| chosen.memory))
                })
            });
            let (memory, ()) = sizes.await?;
            memory.ok_or(ServiceError::NoSuchInstance(instance))?
        } else {
            let name = self.deployment_options().expressions.max_identifier_len;
            entry_memory(name).saturating_mul(query.limit.saturating_add(1))
        };
        for _ in 0..=TRIES_AGAIN {
            let guard = room(memory).await.ok_or(ServiceError::Busy)?;
            let wanted = query.clone();
            let found = self.read(guard, move |connection| {
                Box::pin(async move {
                    let mut snapshot = rows::snapshot(connection).await?;
                    let found = find(&mut snapshot, instance, &wanted, memory).await?;
                    snapshot.rollback().await?;
                    Ok(found)
                })
            });
            let (found, guard) = found.await?;
            match found.ok_or(ServiceError::NoSuchInstance(instance))? {
                Ok(found) => return self.write(instance, &query, found, guard).await,
                Err(more) => memory = more,
            }
        }
        Err(ServiceError::Busy)
    }

    /// Writes the JSON on a thread of its own, because large values take a while.
    async fn write<G: Send + 'static>(
        &self,
        instance: Uuid,
        query: &VariableQuery,
        found: Found,
        guard: G,
    ) -> Result<(VariablePage, G), ServiceError> {
        let query = query.clone();
        let written = spawn_blocking(move || {
            let (page, damaged) = write(&query, found);
            (page, damaged, guard)
        });
        let Ok((page, damaged, guard)) = written.await else {
            return self.logged(Err(ServiceError::Lost));
        };
        for name in damaged {
            let name = quote(&name);
            if self.logged.is_new(format!("{instance} {name}")) {
                tracing::warn!(%instance, name, "a stored variable cannot be read");
            }
        }
        Ok((page, guard))
    }
}

/// Chooses the variables of a page that needs at most `room` bytes. The first one is
/// always there, so that the next page is another one. `None` without the instance.
async fn choose(
    snapshot: &mut PgTransaction<'_>,
    instance: Uuid,
    query: &VariableQuery,
    room: usize,
) -> Result<Option<(rows::Place, Chosen)>, sqlx::Error> {
    // One more tells whether there are more.
    let limit = i64::try_from(query.limit.saturating_add(1)).unwrap_or(i64::MAX);
    let after = query.after.as_deref();
    let found = rows::variables(snapshot, instance, after, limit).await?;
    Ok(found.map(|(place, variables)| (place, Chosen::new(variables, query, room))))
}

/// Chooses and reads a page. If it has no room, the error is how much it needs.
async fn find(
    snapshot: &mut PgTransaction<'_>,
    instance: Uuid,
    query: &VariableQuery,
    room: usize,
) -> Result<Option<Result<Found, usize>>, sqlx::Error> {
    let Some((place, chosen)) = choose(snapshot, instance, query, room).await? else {
        return Ok(None);
    };
    if chosen.memory > room {
        return Ok(Some(Err(chosen.memory)));
    }
    let values = if query.with_values {
        let wanted: Vec<_> = chosen
            .variables
            .iter()
            .filter(|variable| len(variable.json_size) <= query.max_len)
            .collect();
        rows::values(snapshot, instance, place, &wanted).await?
    } else {
        Vec::new()
    };
    Ok(Some(Ok(Found { chosen, values })))
}

impl Chosen {
    fn new(mut variables: Vec<VariableInfo>, query: &VariableQuery, room: usize) -> Self {
        let mut needs = Needs::default();
        let mut count = 0;
        for variable in variables.iter().take(query.limit) {
            let all = needs.with(variable, query);
            if count > 0 && (all.json > query.max_len || all.memory() > room) {
                break;
            }
            needs = all;
            count += 1;
        }
        let more = variables.len() > count;
        variables.truncate(count);
        Self {
            variables,
            more,
            memory: needs.memory(),
        }
    }
}

/// What reading and writing some variables needs.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Needs {
    /// The memory for everything but values.
    pub entries: usize,
    /// The JSON of all values.
    pub json: usize,
    /// The most for one value while it is received or read (`loading_memory` in
    /// `runtime/instance.rs`).
    pub one: usize,
}

impl Needs {
    fn with(self, variable: &VariableInfo, query: &VariableQuery) -> Self {
        let entries = self.entries + entry_memory(variable.name.len());
        let json = len(variable.json_size);
        if !query.with_values || json > query.max_len {
            return Self { entries, ..self };
        }
        let one = len(variable.size).saturating_mul(6);
        Self {
            entries,
            json: self.json.saturating_add(json),
            one: self.one.max(one.saturating_add(json.saturating_mul(4))),
        }
    }

    /// The text of all values, the page that grows from them, and one more value.
    pub fn memory(self) -> usize {
        let json = self.json.saturating_mul(3);
        json.saturating_add(self.one).saturating_add(self.entries)
    }
}

pub(super) fn len(size: i64) -> usize {
    usize::try_from(size).unwrap_or(usize::MAX)
}

/// A text that ends with an error before it is longer than `max`.
pub(super) struct Limited<'a> {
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

/// Appends a variable to an object that has begun, or returns `false` and leaves the text
/// as it was if it would become longer than `max`.
pub(super) fn append(
    json: &mut Vec<u8>,
    max: usize,
    name: &str,
    value: &dyn Fn(&mut Limited<'_>) -> serde_json::Result<()>,
) -> bool {
    let before = json.len();
    let mut text = Limited { text: json, max };
    let written = (|| {
        if before > 1 {
            text.write_all(b",").map_err(serde_json::Error::io)?;
        }
        serde_json::to_writer(&mut text, name)?;
        text.write_all(b":").map_err(serde_json::Error::io)?;
        value(&mut text)
    })();
    if written.is_err() {
        json.truncate(before);
    }
    written.is_ok()
}

/// A variable without its value.
pub(super) struct Bare<'a> {
    pub kind: &'a str,
    pub size: i64,
    pub omitted: Option<&'static str>,
}

impl Serialize for Bare<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", self.kind)?;
        map.serialize_entry("size", &self.size)?;
        if let Some(reason) = self.omitted {
            map.serialize_entry("omitted", reason)?;
        }
        map.end()
    }
}

/// The page, and the names of the variables that are damaged.
fn write(query: &VariableQuery, found: Found) -> (VariablePage, Vec<String>) {
    let Found { chosen, values } = found;
    let mut values: HashMap<_, _> = values.into_iter().map(|v| (v.name.clone(), v)).collect();
    let mut damaged = Vec::new();
    let max_len = query.max_len;
    let mut json = vec![b'{'];
    let mut last = None;
    let mut more = chosen.more;
    for info in &chosen.variables {
        let before = json.len();
        let is_too_large = len(info.json_size) > max_len;
        let variable = values
            .remove(&info.name)
            .and_then(|text| Variable::from_stored(&text.kind, text.value.as_deref()?).ok());
        // The end of the object needs a byte, too.
        let max = max_len.saturating_sub(1);
        let mut entry = |value: &dyn Fn(&mut Limited<'_>) -> serde_json::Result<()>| {
            append(&mut json, max, &info.name, value)
        };
        let bare = |omitted| {
            let bare = Bare {
                kind: &info.kind,
                size: info.size,
                omitted,
            };
            move |text: &mut Limited<'_>| serde_json::to_writer(text, &bare)
        };
        let fits = if !query.with_values {
            entry(&bare(None))
        } else if let Some(variable) = variable {
            let numbers = query.numbers;
            entry(&|text| serde_json::to_writer(text, &variable.to_client(numbers)))
                // Alone it is too long, so it never fits.
                || (before == 1 && entry(&bare(Some("too-large"))))
        } else if is_too_large {
            entry(&bare(Some("too-large")))
        } else {
            damaged.push(info.name.clone());
            entry(&bare(Some("unreadable")))
        };
        if !fits {
            more = true;
            break;
        }
        last = Some(info.name.clone());
    }
    json.push(b'}');
    let page = VariablePage {
        json,
        next: last.filter(|_| more),
    };
    (page, damaged)
}
