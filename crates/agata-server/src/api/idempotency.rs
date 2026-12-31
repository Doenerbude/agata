//! The header `Idempotency-Key`: whoever repeats a request with its key gets the same
//! answer, and nothing happens twice (ADR-0068 point 5).

use agata_engine::runtime::{Once, RequestKey, StoredAnswer};
use agata_engine::services::ServiceError;
use axum::extract::{MatchedPath, Request};
use axum::http::{HeaderName, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::{Answer, Api, json};
use crate::http::limits::{Client, Share};
use crate::http::problem::Problem;
use crate::http::{held_answer, small_answer};

pub const HEADER: HeaderName = HeaderName::from_static("idempotency-key");

/// The longest key in bytes.
const MAX_KEY: usize = 255;

/// The routes whose `POST` accepts a key. All others refuse it, because a client that
/// sends one relies on it.
const ROUTES: [&str; 5] = [
    "/api/v1/deployments",
    "/api/v1/process-instances",
    "/api/v1/user-tasks/{id}/complete",
    "/api/v1/external-tasks/{id}/complete",
    "/api/v1/messages",
];

/// Refuses the header where nothing would store the key.
pub async fn refuse_elsewhere(request: Request, next: Next) -> Response {
    if request.headers().contains_key(HEADER) {
        let path = request.extensions().get::<MatchedPath>();
        let accepts = path.is_some_and(|path| ROUTES.contains(&path.as_str()));
        if !accepts || request.method() != Method::POST {
            let detail = "This request cannot have the header Idempotency-Key. This request has changed nothing.";
            let code = "idempotency-key-not-supported";
            return Problem::new(StatusCode::BAD_REQUEST, code, detail).into_response();
        }
    }
    next.run(request).await
}

/// The key of a request whose body is not read yet.
pub struct KeyOfHead {
    key: String,
    /// Has the method and the path with its query, each with a line break. Neither of
    /// them can contain one.
    hasher: Sha256,
}

impl KeyOfHead {
    /// `None` without the header.
    ///
    /// The hash is stored. Another form of it would refuse all repeated requests for a day.
    pub fn of(request: &Request) -> Result<Option<Self>, Problem> {
        let mut keys = request.headers().get_all(HEADER).iter();
        let Some(key) = keys.next() else {
            return Ok(None);
        };
        let key = key.as_bytes();
        let is_valid = (1..=MAX_KEY).contains(&key.len()) && key.iter().all(u8::is_ascii_graphic);
        let Some(key) = std::str::from_utf8(key)
            .ok()
            .filter(|_| is_valid && keys.next().is_none())
        else {
            return Err(Problem::new(
                StatusCode::BAD_REQUEST,
                "invalid-idempotency-key",
                format!(
                    "The header Idempotency-Key needs 1 to {MAX_KEY} visible ASCII characters, and can be there only once."
                ),
            ));
        };
        let uri = request.uri();
        let path = uri
            .path_and_query()
            .map_or(uri.path(), |path| path.as_str());
        let mut hasher = Sha256::new();
        for part in [request.method().as_str(), path] {
            hasher.update(part);
            hasher.update("\n");
        }
        let key = key.to_owned();
        Ok(Some(Self { key, hasher }))
    }

    pub fn with_body(mut self, body: &str) -> RequestKey {
        self.hasher.update(body);
        RequestKey {
            key: self.key,
            hash: self.hasher.finalize().into(),
        }
    }
}

/// The answer of a change, in the form that a key keeps. `None` is a mistake in Agata,
/// which is in the log.
pub fn to_answer(status: StatusCode, value: &impl Serialize) -> Option<StoredAnswer> {
    let body = String::from_utf8(json(value).ok()?).ok()?;
    Some(StoredAnswer {
        status: status.as_u16(),
        body,
    })
}

impl Api {
    /// Runs a change, or returns the answer of the same request before. `answer` makes the
    /// answer from its result.
    pub async fn once<T: 'static, F: Future<Output = Result<T, ServiceError>>>(
        &self,
        client: Client,
        key: Option<RequestKey>,
        answer: fn(&T) -> Option<StoredAnswer>,
        run: impl FnOnce(Option<Once<T>>) -> F,
    ) -> Answer {
        let send = |result: &T| {
            let StoredAnswer { status, body } = answer(result).ok_or_else(Problem::internal)?;
            Ok(small_answer(status_of(status)?, body.into()))
        };
        let Some(key) = key else {
            return send(&run(None).await?);
        };
        if let Some(stored) = self.stored(client, &key).await? {
            return Ok(stored);
        }
        let once = Once {
            key: key.clone(),
            answer: Box::new(answer),
        };
        match run(Some(once)).await {
            Ok(result) => send(&result),
            // The same request may have been faster, and has completed the task or given the
            // message to the only one that has waited.
            Err(
                error @ (ServiceError::KeyUsed
                | ServiceError::NoSuchTask(_)
                | ServiceError::NoReceiver
                | ServiceError::SeveralReceivers
                | ServiceError::TooManyCandidates { .. }),
            ) => {
                let stored = self.stored(client, &key).await?;
                stored.ok_or_else(|| error.into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Looks for the answer, in the turn of the client. The change itself needs no turn.
    async fn stored(&self, client: Client, key: &RequestKey) -> Result<Option<Response>, Problem> {
        let deadline = Instant::now() + self.limits.wait;
        let left = || deadline.saturating_duration_since(Instant::now());
        let turn = self.stored_answers.take(client, 1, left()).await;
        let turn = turn.ok_or_else(Problem::busy)?;
        // Whoever has a turn never waits for room, so those with room get their turn.
        let room = async |turn: Share, bytes| {
            drop(turn);
            let room = self.answers.take(client, bytes, left()).await?;
            let turn = self.stored_answers.take(client, 1, left()).await?;
            Some((room, turn))
        };
        let services = self.services();
        let stored = services.answer_of(self.caller(), key, turn, room).await?;
        let Some((StoredAnswer { status, body }, room)) = stored else {
            return Ok(None);
        };
        let (status, bytes) = (status_of(status)?, body.into_bytes());
        Ok(Some(match room {
            Some((room, _turn)) => held_answer(status, bytes, room),
            None => small_answer(status, bytes),
        }))
    }
}

fn status_of(status: u16) -> Result<StatusCode, Problem> {
    StatusCode::from_u16(status).map_err(|_| Problem::internal())
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::extract::Request;

    use super::KeyOfHead;

    /// Nodes of other versions compare with it, for as long as a key is valid.
    #[test]
    fn the_hash_of_a_request_never_changes() {
        let hash = |method: &str, uri: &str, body: &str| {
            let request = Request::builder().method(method).uri(uri);
            let request = request.header("Idempotency-Key", "k").body(Body::empty());
            let key = KeyOfHead::of(&request.expect("a request"));
            let key = key.expect("no problem").expect("a key").with_body(body);
            assert_eq!(key.key, "k");
            key.hash.map(|byte| format!("{byte:02x}")).concat()
        };
        // printf 'POST\n/api/v1/deployments?a=b\n{"a":"ä"}' | sha256sum
        let expected = "3da338c47a0e506327f4ed5557d469a6ac620b8b34681f48634c577f1d8f41e8";
        let body = r#"{"a":"ä"}"#;
        assert_eq!(hash("POST", "/api/v1/deployments?a=b", body), expected);
        // With the name of the server in the first line, as for a proxy.
        let uri = "http://localhost/api/v1/deployments?a=b";
        assert_eq!(hash("POST", uri, body), expected);
        assert_ne!(hash("PUT", uri, body), expected);
    }
}
