//! Reading requests from outside: with a limit for their length, for the time that
//! they take, and for the memory of all of them together (NFR-15).

use std::fmt;
use std::future::poll_fn;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::{Duration, Instant, timeout_at};

use super::limits::{Client, Limits, Share, Shares};
use super::problem::Problem;

/// How many requests are parsed at once, and how many of those that are large. While
/// it is parsed, a request takes its text in addition to its [`Share`].
const PARSING: usize = 2;
const PARSING_LARGE: usize = 1;

/// A larger text is a large one.
const LARGE: usize = 1024 * 1024;

/// Reads and parses the bodies of requests.
#[derive(Clone)]
pub struct Bodies {
    limits: Arc<Limits>,
    /// The longest body.
    max: usize,
    shares: Shares,
    parsing: Arc<Semaphore>,
    parsing_large: Arc<Semaphore>,
}

/// What was read from a request. Whoever uses `value` keeps `share` as long.
pub struct Parsed<T> {
    pub value: T,
    pub share: Share,
}

impl Bodies {
    pub fn new(limits: Arc<Limits>) -> Self {
        Self {
            max: limits.max_body,
            shares: Shares::new(limits.requests),
            limits,
            parsing: Arc::new(Semaphore::new(PARSING)),
            parsing_large: Arc::new(Semaphore::new(PARSING_LARGE)),
        }
    }

    /// The same, for a route whose bodies never need more than `max` bytes.
    pub fn up_to(&self, max: usize) -> Self {
        Self {
            max: self.max.min(max),
            ..self.clone()
        }
    }

    /// The most memory of one request.
    pub fn max_memory(&self) -> usize {
        self.shares.max_each()
    }

    /// Reads the body and calls `parse` with its text on a blocking thread. `parse`
    /// makes the share large enough for what it builds, before it does so.
    ///
    /// Without a body, `parse` gets an empty text at once and no content type is
    /// needed.
    pub async fn read<T: Send + 'static>(
        &self,
        client: Client,
        request: Request,
        parse: impl FnOnce(&str, &mut Share) -> Result<T, Problem> + Send + 'static,
    ) -> Result<Parsed<T>, Problem> {
        let (parts, body) = request.into_parts();
        let share = self.shares.try_take(client, 0).ok_or_else(Problem::busy)?;
        let (bytes, mut share) = if body.is_end_stream() {
            (Vec::new(), share)
        } else {
            check_type(&parts.headers)?;
            self.receive(&parts.headers, body, share).await?
        };
        if bytes.is_empty() {
            let value = parse("", &mut share)?;
            return Ok(Parsed { value, share });
        }
        let is_large = bytes.len() > LARGE;
        // Nobody closes these.
        let large = match is_large {
            true => self.parsing_large.clone().acquire_owned().await.ok(),
            false => None,
        };
        let slot = self.parsing.clone().acquire_owned().await.ok();
        let parsed = spawn_blocking(move || {
            let _slots = (slot, large);
            let text = String::from_utf8(bytes)
                .map_err(|_| Problem::malformed("The body is not UTF-8."))?;
            let value = parse(&text, &mut share)?;
            Ok(Parsed { value, share })
        });
        parsed.await.unwrap_or_else(|_| {
            tracing::error!("parsing a request has ended without a result");
            Err(Problem::internal())
        })
    }

    async fn receive(
        &self,
        headers: &HeaderMap,
        mut body: Body,
        mut share: Share,
    ) -> Result<(Vec<u8>, Share), Problem> {
        let max = self.max;
        let too_large = || {
            Problem::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request-too-large",
                format!("The body has more than {max} bytes."),
            )
        };
        let expected = headers.get(CONTENT_LENGTH);
        let expected = expected.and_then(|length| length.to_str().ok()?.parse::<usize>().ok());
        if expected.is_some_and(|length| length > max) {
            return Err(too_large());
        }
        let begin = Instant::now();
        let mut bytes = Vec::new();
        loop {
            let deadline = begin + self.patience(bytes.len());
            let frame = poll_fn(|context| Pin::new(&mut body).poll_frame(context));
            let frame = match timeout_at(deadline, frame).await {
                Ok(None) => return Ok((bytes, share)),
                Ok(Some(Ok(frame))) => frame,
                Ok(Some(Err(_))) => {
                    return Err(Problem::malformed("The body has ended too early."));
                }
                Err(_) => {
                    return Err(Problem::new(
                        StatusCode::REQUEST_TIMEOUT,
                        "request-timeout",
                        "The body was sent too slowly.",
                    ));
                }
            };
            // Trailers have no meaning here.
            let Ok(data) = frame.into_data() else {
                continue;
            };
            let length = bytes.len() + data.len();
            if length > max {
                return Err(too_large());
            }
            if length > bytes.capacity() {
                // Only what has arrived counts, not what the client has announced.
                let most = expected.unwrap_or(max).max(length);
                let capacity = length.saturating_mul(2).min(most);
                if !share.try_resize(capacity) {
                    return Err(Problem::busy());
                }
                bytes.reserve_exact(capacity - bytes.len());
            }
            bytes.extend_from_slice(&data);
        }
    }

    /// How long this many bytes can take.
    fn patience(&self, bytes: usize) -> Duration {
        self.limits.patience + time_for(bytes, self.limits.rate)
    }
}

/// How long a client with this rate needs.
pub fn time_for(bytes: usize, rate: usize) -> Duration {
    let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
    let rate = u64::try_from(rate).unwrap_or(u64::MAX).max(1);
    Duration::from_millis(bytes.saturating_mul(1_000) / rate)
}

/// Makes the share large enough for `memory` bytes that are about to be built.
pub fn reserve(share: &mut Share, memory: usize, max: usize) -> Result<(), Problem> {
    if share.try_resize(memory) {
        return Ok(());
    }
    if memory > max {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request-too-large",
            "The variables of the request need more memory than the server allows for one request.",
        ));
    }
    Err(Problem::busy())
}

/// Reads a list, but keeps only the first `MAX` entries. The others are skipped, because
/// many small ones are a short text, but take a lot of memory. So whoever wants to refuse a
/// longer list keeps one more than it can have.
pub fn at_most<'de, D: Deserializer<'de>, T: Deserialize<'de>, const MAX: usize>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    struct List<T, const MAX: usize>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for List<T, MAX> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Vec<T>, A::Error> {
            let mut kept = Vec::new();
            while kept.len() < MAX {
                match list.next_element()? {
                    Some(entry) => kept.push(entry),
                    None => return Ok(kept),
                }
            }
            while list.next_element::<IgnoredAny>()?.is_some() {}
            Ok(kept)
        }
    }
    deserializer.deserialize_seq(List::<T, MAX>(PhantomData))
}

fn check_type(headers: &HeaderMap) -> Result<(), Problem> {
    let text = |name| {
        let value = headers.get(name)?;
        Some(value.to_str().unwrap_or("?"))
    };
    let kind = text(CONTENT_TYPE).unwrap_or_default();
    let essence = kind.split(';').next().unwrap_or_default().trim();
    let is_json = essence.eq_ignore_ascii_case("application/json");
    let is_plain =
        text(CONTENT_ENCODING).is_none_or(|encoding| encoding.eq_ignore_ascii_case("identity"));
    if is_json && is_plain {
        Ok(())
    } else {
        Err(Problem::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "not-json",
            "The body must have the content type application/json, without compression.",
        ))
    }
}

/// Reads a JSON object. The messages have no values, only the names of fields.
pub fn from_json<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, Problem> {
    serde_json::from_str(text).map_err(|error| {
        let at = format!("at line {} column {}", error.line(), error.column());
        if !error.is_data() {
            return Problem::malformed(format!("The body is not valid JSON {at}."));
        }
        // Other messages can have the value that was found.
        let message = error.to_string();
        let names = ["missing field `", "unknown field `", "duplicate field `"];
        let name = names.iter().find_map(|kind| {
            let name = message.strip_prefix(kind)?.split('`').next()?;
            let kind = kind.trim_end_matches(" `");
            Some(format!(
                "{kind} '{}'",
                agata_engine::model::diagnostics::quote(name)
            ))
        });
        let what = name.unwrap_or_else(|| "a field has a wrong type or value".into());
        Problem::malformed(format!("The body cannot be used: {what} {at}."))
    })
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use axum::body::Body;
    use axum::extract::Request;
    use serde::Deserialize;
    use tokio::time::{Duration, timeout};

    use super::{Bodies, Limits, PARSING, from_json};

    /// So `Cancel` does not wait for the requests of others.
    #[tokio::test(start_paused = true)]
    async fn an_empty_body_does_not_wait_for_those_that_are_parsed() {
        let bodies = Bodies::new(Arc::new(Limits::default()));
        let all = u32::try_from(PARSING).expect("a few");
        let _busy = bodies.parsing.acquire_many(all).await.expect("all of them");
        let client = SocketAddr::from(([127, 0, 0, 1], 1)).into();
        let read = async |body: Body| {
            let request = Request::builder().header("content-type", "application/json");
            let request = request.body(body).expect("a request");
            let read = bodies.read(client, request, |text, _| Ok(text.len()));
            // The time is not real.
            let read = timeout(Duration::from_secs(60), read).await.ok()?;
            Some(read.expect("no error").value)
        };
        assert_eq!(read(Body::empty()).await, Some(0));
        assert_eq!(read(Body::from("{}")).await, None, "this one has to wait");
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Thing {
        #[allow(dead_code)]
        count: u8,
    }

    #[test]
    fn errors_name_fields_but_no_values() {
        for (json, expected) in [
            ("", "not valid JSON at line 1 column 0"),
            ("{", "not valid JSON"),
            (r#"{"count":1} x"#, "not valid JSON"),
            ("{}", "missing field 'count'"),
            (r#"{"count":1,"x\n":2}"#, r"unknown field 'x\u{000A}'"),
            (r#"{"count":1,"count":2}"#, "duplicate field 'count'"),
            (r#"{"count":"secret"}"#, "a field has a wrong type"),
            (r#"{"count":71717}"#, "a field has a wrong type"),
            (r#""secret""#, "a field has a wrong type"),
        ] {
            let problem = from_json::<Thing>(json).expect_err("an error");
            let detail = problem.detail();
            assert!(detail.contains(expected), "{json}: {detail}");
            assert!(!detail.contains("secret") && !detail.contains("71717"));
        }
    }
}
