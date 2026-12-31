//! Process definitions and their files (DEP-2, API-2).

use agata_engine::model::diagnostics::is_unsafe_char;
use agata_engine::services::{self, DefinitionFilter, DefinitionView, READ_MEMORY};
use axum::Extension;
use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::lists::{Direction, Paging, Yes, check_filters, check_text, yes};
use super::{Answer, Api, Id, Parameters};
use crate::http::held_answer;
use crate::http::limits::Client;
use crate::http::problem::Details;

/// The most characters of the name of a download, without its ending.
const MAX_FILE_NAME: usize = 100;

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct WantedDefinitions {
    /// All versions of the process with this key.
    key: Option<String>,
    /// Only `true`: the latest version of each process, sorted by key. Not with `key`.
    #[param(value_type = Option<bool>)]
    latest: Option<Yes>,
    /// From 1 to 100; 50 by default. A page can have fewer entries, although there are more:
    /// `next` tells.
    limit: Option<usize>,
    /// The `next` of the page before, with the same filters and `order`.
    after: Option<String>,
    /// `desc` for the newest first, or `asc`. With `latest`, `asc` begins with the first key.
    /// The default is `desc`, and `asc` with `latest`.
    #[param(inline)]
    order: Option<Direction>,
}

/// A version of a process.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ProcessDefinition {
    id: Uuid,
    /// The ID of the process in the model.
    key: String,
    /// Counts from 1 for each key.
    version: i32,
    /// Cut after 1 KiB, and then with `…` at the end. The XML has all of it.
    name: Option<String>,
    /// Cut as the name.
    version_tag: Option<String>,
    deployment_id: Uuid,
    #[schema(value_type = String, format = DateTime)]
    created_at: Timestamp,
    /// Whether the server that answers can start it: it is not if a newer version of Agata has
    /// stored it in a form that this one does not know, or if it belongs to a tenant. Then its
    /// name and version tag are `null`, too, and its XML is `node-cannot-run`. Damage is only
    /// found at the start.
    startable: bool,
}

impl From<DefinitionView> for ProcessDefinition {
    fn from(definition: DefinitionView) -> Self {
        Self {
            id: definition.id,
            key: definition.key,
            version: definition.version,
            name: definition.name,
            version_tag: definition.version_tag,
            deployment_id: definition.deployment,
            created_at: definition.created_at,
            startable: definition.startable,
        }
    }
}

/// A version of a process, with its starts by a timer.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ProcessDefinitionDetails {
    #[serde(flatten)]
    definition: ProcessDefinition,
    /// When the timer of the start event fires next. Of a cycle, it is in the past if no server
    /// has got to it yet. `null` if there is no such time: also when the time of a date, a
    /// duration or the last repetition has come, while the schedule has no attempts left, and
    /// once a later version has replaced the schedule.
    #[schema(value_type = Option<String>, format = DateTime)]
    next_start_at: Option<Timestamp>,
    /// How many starts by the timer have failed or waited in vain, and were removed because
    /// there were too many. The latest ones are in the list of jobs until a later version
    /// is deployed.
    removed_starts: i32,
    /// The messages that its elements wait for, by name, at most 20. `null` if this server
    /// cannot use the definition. A name that is computed is not among them.
    messages: Option<Vec<WaitingMessage>>,
    /// Whether there are more names than those in `messages`.
    more_messages: bool,
}

/// The name of a message.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct WaitingMessage {
    name: String,
    /// How many wait for a message with this name now, in all processes, but at most as many
    /// as a search can begin with.
    waiting: u32,
    /// Whether more wait. Then a message that has only the name is `too-many-candidates`.
    more_waiting: bool,
}

impl From<services::WaitingMessage> for WaitingMessage {
    fn from(message: services::WaitingMessage) -> Self {
        Self {
            name: message.name,
            waiting: message.waiting,
            more_waiting: message.more_waiting,
        }
    }
}

/// A part of the list of process definitions.
#[derive(Serialize, ToSchema)]
struct DefinitionPage {
    items: Vec<ProcessDefinition>,
    /// If there can be more: the value for `after`. The last page has none.
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// Lists process definitions: all versions in the order in which they were deployed, those of
/// one process by version, or the latest version of each process by key.
#[utoipa::path(
    get, path = "/api/v1/process-definitions", operation_id = "listProcessDefinitions", tag = "process definitions",
    params(WantedDefinitions),
    responses(
        (status = 200, description = "A page", body = DefinitionPage),
        (status = 400, description = "`malformed-request`, `invalid-cursor`: `after` belongs to other filters, another order or another version, or its definition is gone (with `key` or `latest`), so begin again. `filters-not-supported`: these filters do not go together", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Parameters(wanted): Parameters<WantedDefinitions>,
) -> Answer {
    let filters = [
        ("key", wanted.key.as_deref()),
        ("latest", yes(wanted.latest)),
    ];
    check_filters(&filters, &[&["key"], &["latest"]])?;
    let max_key = api.services().deployment_options().parse.limits.max_id_len;
    check_text("key", wanted.key.as_deref(), max_key)?;
    let order = wanted.order.unwrap_or(match wanted.latest {
        Some(_) => Direction::Asc,
        None => Direction::Desc,
    });
    let after = wanted.after.as_deref();
    let paging = Paging::new("process-definitions", &filters, order, wanted.limit, after)?;
    let filter = match (wanted.key, wanted.latest) {
        (Some(key), _) => DefinitionFilter::Key(key),
        (None, Some(_)) => DefinitionFilter::Latest,
        (None, None) => DefinitionFilter::All,
    };
    let guard = api.turn_for_list(client).await?;
    let page = api
        .services()
        .definitions(api.caller(), filter, paging.range, guard);
    let (page, (turn, room)) = page.await?;
    drop(turn);
    let (items, next) = paging.answer(page);
    api.answer(StatusCode::OK, &DefinitionPage { items, next }, room)
}

/// Reads one process definition.
#[utoipa::path(
    get, path = "/api/v1/process-definitions/{id}", operation_id = "getProcessDefinition", tag = "process definitions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The definition", body = ProcessDefinitionDetails),
        (status = 404, description = "`no-such-definition`", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn read(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
) -> Answer {
    let room = api.room(client, READ_MEMORY).await?;
    let definition = api.services().definition(api.caller(), id, room);
    let (definition, starts, room) = definition.await?;
    let messages = api.services().definition_messages(api.caller(), id, room);
    let (messages, room) = messages.await?;
    let more_messages = messages.as_ref().is_some_and(|messages| messages.more);
    let messages = messages.map(|all| all.messages.into_iter().map(Into::into).collect());
    let details = ProcessDefinitionDetails {
        definition: definition.into(),
        next_start_at: starts.next,
        removed_starts: starts.removed,
        messages,
        more_messages,
    };
    api.answer(StatusCode::OK, &details, room)
}

/// The bytes of a file.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)] // Only for the description.
struct ModelFile(Vec<u8>);

/// Downloads the file from which a process definition was deployed, byte for byte. It has all
/// processes that were in it.
#[utoipa::path(
    get, path = "/api/v1/process-definitions/{id}/xml", operation_id = "getProcessDefinitionXml", tag = "process definitions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The file, as a download with its name", body = inline(ModelFile), content_type = "application/octet-stream"),
        (status = 404, description = "`no-such-definition`", body = Details, content_type = "application/problem+json"),
        (status = 503, description = "`busy`, or `node-cannot-run`: this version cannot use the definition", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn xml(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    Id(id): Id,
) -> Answer {
    let turn = api.turn(client).await?;
    let file = api.services().definition_file(api.caller(), id, turn);
    let (file, turn) = file.await?;
    let places = api.turn_with_room(client, turn, file.memory()).await?;
    let content = api.services().definition_content(&file, places);
    let (content, (_, mut room)) = content.await?;
    room.set(content.capacity());
    let mut answer = held_answer(StatusCode::OK, content, room);
    // The file is from somebody else, and XML can be a page with scripts. So no browser gets
    // it as something that it shows.
    let headers = answer.headers_mut();
    let kind = HeaderValue::from_static("application/octet-stream");
    headers.insert(CONTENT_TYPE, kind);
    let disposition = HeaderValue::try_from(disposition(&file.name))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    headers.insert(CONTENT_DISPOSITION, disposition);
    Ok(answer)
}

/// `attachment` with a safe name (RFC 6266): the last part of the path, without characters
/// that a file system, a terminal or the header understands in another way. It always ends
/// with `.bpmn`, so no computer opens the download in a browser or runs it.
fn disposition(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = name
        .chars()
        .filter(|c| !is_unsafe_char(*c))
        .map(|c| match c {
            '"' | '*' | ':' | '<' | '>' | '?' | '|' | '%' | ';' => '_',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    let is_edge = |c: char| c == '.' || c == ' ';
    let mut name = cleaned.trim_matches(is_edge);
    for ending in [".xml", ".bpmn20", ".bpmn"] {
        let start = name.len().saturating_sub(ending.len());
        let end = name.get(start..);
        if end.is_some_and(|end| end.eq_ignore_ascii_case(ending)) {
            name = &name[..start];
        }
    }
    let name: String = name.chars().take(MAX_FILE_NAME).collect();
    let name = match name.trim_matches(is_edge) {
        "" => "process",
        name => name,
    };
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();
    let mut header = format!("attachment; filename=\"{ascii}.bpmn\"");
    if ascii != name {
        header.push_str("; filename*=UTF-8''");
        for byte in name.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._".contains(&byte) {
                header.push(char::from(byte));
            } else {
                header.push_str(&format!("%{byte:02X}"));
            }
        }
        header.push_str(".bpmn");
    }
    header
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::disposition;

    #[test]
    fn a_file_name_is_safe_in_the_header_and_on_a_disk() {
        for (name, expected) in [
            ("order.bpmn", "order.bpmn"),
            ("ORDER.BPMN20.XML", "ORDER.bpmn"),
            ("order.xml", "order.bpmn"),
            ("order", "order.bpmn"),
            ("run.exe", "run.exe.bpmn"),
            ("page.html", "page.html.bpmn"),
            ("../../etc/passwd", "passwd.bpmn"),
            (r"C:\temp\a.bpmn", "a.bpmn"),
            (".profile", "profile.bpmn"),
            ("a\r\nSet-Cookie: b=c", "aSet-Cookie_ b=c.bpmn"),
            ("a\"; filename=\"b.html", "a__ filename=_b.html.bpmn"),
            ("%2e%2e", "_2e_2e.bpmn"),
            ("", "process.bpmn"),
            ("...", "process.bpmn"),
            (".bpmn", "bpmn.bpmn"),
            ("a/", "process.bpmn"),
        ] {
            let header = disposition(name);
            assert_eq!(header, format!("attachment; filename=\"{expected}\""));
        }
        // Text that would be shown backwards, and other scripts.
        assert_eq!(
            disposition("a\u{202e}lmth.é"),
            "attachment; filename=\"almth._.bpmn\"; filename*=UTF-8''almth.%C3%A9.bpmn"
        );
    }

    #[test]
    fn every_name_gives_a_short_header() {
        let long = "🗺".repeat(1_000);
        let all: String = (0..0x3000).filter_map(char::from_u32).collect();
        let mut names = vec![long, all.clone()];
        names.extend(all.chars().map(|c| format!("a{c}b")));
        for name in names {
            let header = disposition(&name);
            assert!(header.len() < 1_500, "{}", header.len());
            assert!(
                header.bytes().all(|b| (0x20..0x7f).contains(&b)),
                "{header}"
            );
            assert!(HeaderValue::try_from(&header).is_ok());
            let (_, quoted) = header.split_once('"').expect("a name");
            let (quoted, rest) = quoted.split_once('"').expect("its end");
            assert!(
                !quoted.contains(['/', '\\']) && !rest.contains('"'),
                "{header}"
            );
        }
    }
}
