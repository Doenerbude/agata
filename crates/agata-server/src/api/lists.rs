//! What all lists have in common: pages, their order, and which filters go together
//! (ADR-0068 point 3).

use std::time::Duration;

use agata_engine::services::{MAX_PAGE, Order, Page, Range};
use axum::http::StatusCode;
use serde::Deserialize;
use tokio::time::Instant;
use utoipa::ToSchema;
use uuid::Uuid;

use super::Api;
use crate::http::limits::{Client, Share};
use crate::http::problem::Problem;

/// How many entries a page has if nobody says something else.
const PAGE: usize = 50;

/// The form of a cursor. It has to change whenever an older cursor would mean another
/// place in a list.
const VERSION: u8 = 1;

/// The bytes of a cursor: its version, what it belongs to, and the last ID.
const CURSOR: usize = 1 + 8 + 16;

/// `asc` has the oldest entries first.
#[derive(Clone, Copy, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Asc,
    #[default]
    Desc,
}

/// `true`. There is no list of what is *not* so, and nobody should expect one.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Yes {
    True,
}

/// The filters of a request: the name of each parameter, and its value if it is there.
pub type Filters<'a> = [(&'static str, Option<&'a str>)];

/// The value of a filter that can only be `true`.
pub fn yes(value: Option<Yes>) -> Option<&'static str> {
    value.map(|Yes::True| "true")
}

/// The part of a list that a request wants, and what its cursors belong to.
pub struct Paging {
    pub range: Range,
    belongs_to: u64,
}

impl Paging {
    pub fn new(
        list: &str,
        filters: &Filters<'_>,
        order: Direction,
        limit: Option<usize>,
        after: Option<&str>,
    ) -> Result<Self, Problem> {
        let limit = limit.unwrap_or(PAGE);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(Problem::malformed(format!(
                "'limit' must be from 1 to {MAX_PAGE}."
            )));
        }
        let (name, order) = match order {
            Direction::Asc => ("asc", Order::OldestFirst),
            Direction::Desc => ("desc", Order::NewestFirst),
        };
        let used = filters
            .iter()
            .filter_map(|(name, value)| Some([*name, (*value)?]));
        let belongs_to = fingerprint([list, name].into_iter().chain(used.flatten()));
        let after = after.map(|cursor| from_cursor(cursor, belongs_to));
        Ok(Self {
            range: Range {
                order,
                after: after.transpose()?,
                limit,
            },
            belongs_to,
        })
    }

    /// The entries of a page for its answer, and its cursor.
    pub fn answer<T, U: From<T>>(&self, page: Page<T>) -> (Vec<U>, Option<String>) {
        let next = page.next.map(|id| to_cursor(id, self.belongs_to));
        (page.items.into_iter().map(U::from).collect(), next)
    }
}

/// Tells lists, orders and filters apart. It protects nothing: whoever makes a cursor of
/// their own begins at another place of a list that they may see anyway. It must be the
/// same on every node and in every version, so it is FNV-1a and not a hash of the standard
/// library. The lengths keep `a`, `bc` and `ab`, `c` apart.
fn fingerprint<'a>(parts: impl Iterator<Item = &'a str>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut add = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for part in parts {
        add(&(part.len() as u64).to_be_bytes());
        add(part.as_bytes());
    }
    hash
}

fn to_cursor(last: Uuid, belongs_to: u64) -> String {
    let bytes = [VERSION].into_iter().chain(belongs_to.to_be_bytes());
    let bytes = bytes.chain(last.into_bytes());
    bytes.map(|byte| format!("{byte:02x}")).collect()
}

fn from_cursor(cursor: &str, belongs_to: u64) -> Result<Uuid, Problem> {
    let last = || {
        let mut bytes = [0; CURSOR];
        if cursor.len() != 2 * CURSOR {
            return None;
        }
        for (byte, pair) in bytes.iter_mut().zip(cursor.as_bytes().chunks(2)) {
            let digit = |at: usize| match pair[at] {
                digit @ b'0'..=b'9' => Some(digit - b'0'),
                digit @ b'a'..=b'f' => Some(digit - b'a' + 10),
                _ => None,
            };
            *byte = digit(0)? * 16 + digit(1)?;
        }
        let last = Uuid::from_slice(&bytes[9..]).ok()?;
        // So a cursor has exactly one form, and every other one is refused.
        (to_cursor(last, belongs_to) == cursor).then_some(last)
    };
    last().ok_or_else(Problem::invalid_cursor)
}

/// The filters that a request has must be exactly those of one entry of `allowed`, in
/// their order. Everything else would have to read a whole table.
pub fn check_filters(filters: &Filters<'_>, allowed: &[&[&str]]) -> Result<(), Problem> {
    let used = filters.iter().filter(|(_, value)| value.is_some());
    let used: Vec<_> = used.map(|(name, _)| *name).collect();
    if used.is_empty() || allowed.contains(&&used[..]) {
        return Ok(());
    }
    let list = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| format!("'{name}'")).collect();
        names.join(" with ")
    };
    let allowed: Vec<_> = allowed.iter().map(|names| list(names)).collect();
    let detail = format!(
        "This list cannot be filtered by {}. It can by {}.",
        list(&used),
        allowed.join(", ")
    );
    Err(Problem::new(
        StatusCode::BAD_REQUEST,
        "filters-not-supported",
        detail,
    ))
}

/// Checks the text of a filter. Nothing that is stored is longer than `max`, empty or has
/// the character U+0000, which PostgreSQL refuses in every text.
pub fn check_text(name: &str, text: Option<&str>, max: usize) -> Result<(), Problem> {
    match text {
        Some(text) if text.is_empty() || text.len() > max || text.contains('\0') => {
            Err(Problem::malformed(format!(
                "'{name}' must have 1 to {max} bytes, without the character U+0000."
            )))
        }
        _ => Ok(()),
    }
}

impl Api {
    /// The turn of a client for reading something large. It waits for its turn, and holds
    /// nothing meanwhile.
    pub async fn turn(&self, client: Client) -> Result<Share, Problem> {
        let turn = self.lists.take(client, 1, self.limits.wait).await;
        turn.ok_or_else(Problem::busy)
    }

    /// The turn of a client for reading a list, and room for a page. Its other lists wait
    /// for the turn, and hold nothing meanwhile.
    pub async fn turn_for_list(&self, client: Client) -> Result<(Share, Share), Problem> {
        let turn = self.turn(client).await?;
        let room = self.room(client, agata_engine::services::READ_MEMORY);
        Ok((turn, room.await?))
    }

    /// Room for so many bytes, for somebody who has the turn. If there is none now, the
    /// turn is free while they wait, so that the client can read something smaller.
    pub async fn turn_with_room(
        &self,
        client: Client,
        mut turn: Share,
        bytes: usize,
    ) -> Result<(Share, Share), Problem> {
        let deadline = Instant::now() + self.limits.wait;
        let left = || deadline.saturating_duration_since(Instant::now());
        loop {
            if let Some(room) = self.answers.take(client, bytes, Duration::ZERO).await {
                return Ok((turn, room));
            }
            drop(turn);
            if left().is_zero() {
                return Err(Problem::busy());
            }
            // Not kept: whoever has room and waits for a turn could stop the one who has the
            // turn and waits for room.
            let room = self.answers.take(client, bytes, left()).await;
            drop(room.ok_or_else(Problem::busy)?);
            let next = self.lists.take(client, 1, left()).await;
            turn = next.ok_or_else(Problem::busy)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use agata_engine::id::new_id;
    use agata_engine::services::Order;
    use uuid::Uuid;

    use super::{Direction, Paging, check_filters, check_text, from_cursor, to_cursor};

    /// Clients keep cursors, and nodes of several versions read them: this form can only
    /// change together with its version.
    #[test]
    fn the_form_of_a_cursor_stays() {
        let filters = [("state", Some("active")), ("businessKey", Some("order 1"))];
        let paging = Paging::new("jobs", &filters, Direction::Asc, Some(7), None);
        let paging = paging.expect("a page");
        assert_eq!(paging.range.limit, 7);
        assert_eq!(paging.range.order, Order::OldestFirst);
        let last = Uuid::from_u128(0x019b_0000_0000_7000_8000_0000_0000_00ff);
        let cursor = to_cursor(last, paging.belongs_to);
        assert_eq!(cursor, "0138305d1fd7f30fe5019b00000000700080000000000000ff");
        let next = Paging::new("jobs", &filters, Direction::Asc, None, Some(&cursor));
        let next = next.expect("a page");
        assert_eq!((next.range.after, next.range.limit), (Some(last), 50));
    }

    #[test]
    fn a_cursor_has_one_form() {
        let last = new_id();
        let cursor = to_cursor(last, 5);
        assert_eq!(from_cursor(&cursor, 5).ok(), Some(last));
        assert!(from_cursor(&cursor, 6).is_err());
        for at in 0..18 {
            // Its version and what it belongs to. Each other ID is a place in the list.
            let mut other = cursor.clone();
            let digit = if &cursor[at..=at] == "f" { "e" } else { "f" };
            other.replace_range(at..=at, digit);
            assert!(from_cursor(&other, 5).is_err(), "{other}");
        }
        for wrong in [
            "",
            "01",
            &cursor[1..],
            &format!("{cursor}0"),
            &"ä".repeat(25),
            &"g".repeat(50),
        ] {
            let problem = from_cursor(wrong, 5).expect_err("no cursor");
            assert_eq!(problem.code(), "invalid-cursor");
        }
    }

    #[test]
    fn values_of_different_filters_are_different_cursors() {
        let belongs_to = |filters: &super::Filters<'_>| {
            let paging = Paging::new("l", filters, Direction::Desc, None, None);
            paging.expect("a page").belongs_to
        };
        assert_ne!(
            belongs_to(&[("a", Some("bc"))]),
            belongs_to(&[("ab", Some("c"))])
        );
        assert_ne!(
            belongs_to(&[("a", Some("x")), ("b", None)]),
            belongs_to(&[("a", None), ("b", Some("x"))])
        );
    }

    #[test]
    fn a_refused_filter_names_those_that_work() {
        let allowed: &[&[&str]] = &[&["failed"], &["failed", "topic"]];
        let check = |topic, failed| check_filters(&[("failed", failed), ("topic", topic)], allowed);
        assert!(check(None, None).is_ok());
        assert!(check(None, Some("true")).is_ok());
        assert!(check(Some("a"), Some("true")).is_ok());
        let problem = check(Some("secret"), None).expect_err("refused");
        assert_eq!(
            problem.detail(),
            "This list cannot be filtered by 'topic'. It can by 'failed', 'failed' with 'topic'."
        );
    }

    #[test]
    fn a_text_has_a_length() {
        for (text, is_right) in [
            (None, true),
            (Some("abc"), true),
            (Some("abcd"), false),
            (Some(""), false),
            (Some("a\0"), false),
        ] {
            assert_eq!(check_text("topic", text, 3).is_ok(), is_right, "{text:?}");
        }
    }
}
