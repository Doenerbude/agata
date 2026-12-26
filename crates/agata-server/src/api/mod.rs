//! The REST API (ADR-0068). Every route is in the list of [`routes`], and a test
//! compares it with the OpenAPI file.

mod definitions;
mod deployments;
mod external_tasks;
mod instances;
mod jobs;
mod lists;
mod types;
mod user_tasks;

use std::sync::Arc;
use std::time::Duration;

use agata_engine::Engine;
use agata_engine::services::{Caller, Services};
use axum::Router;
use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, RETRY_AFTER, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, request};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post, put};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tower_http::cors::{AllowOrigin, CorsLayer};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::http::body::Bodies;
use crate::http::limits::{Client, Limits, Share, Shares};
use crate::http::origin::{Allowed, guard};
use crate::http::problem::{Details, Problem};
use crate::http::{held_answer, small_answer};
use types::Reader;

/// How long the database can take for the readiness probe, and how many probes ask it
/// at once.
const PROBE: Duration = Duration::from_secs(5);
const PROBES: usize = 2;

const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");

/// What the handlers share.
#[derive(Clone)]
pub struct Api {
    engine: Engine,
    bodies: Bodies,
    answers: Shares,
    long_polls: Shares,
    fetches: Shares,
    lock_changes: Shares,
    lists: Shares,
    limits: Arc<Limits>,
    probes: Arc<Semaphore>,
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Agata",
        version = "1",
        description = "The REST API of Agata. New fields, codes, states and types can come at any time: ignore what you do not know. Errors are problem details (RFC 9457) with a stable `code`.",
        license(name = "AGPL-3.0-only", identifier = "AGPL-3.0-only"),
    ),
    paths(
        info,
        deployments::deploy,
        definitions::list,
        definitions::read,
        definitions::xml,
        instances::start,
        instances::list,
        instances::read,
        instances::cancel,
        instances::variables,
        user_tasks::list,
        user_tasks::read,
        user_tasks::complete,
        external_tasks::list,
        external_tasks::fetch_and_lock,
        external_tasks::complete,
        external_tasks::fail,
        external_tasks::extend_lock,
        external_tasks::unlock,
        external_tasks::set_retries,
        jobs::list,
        jobs::set_retries,
    )
)]
struct Document;

/// The OpenAPI description, as it is in the file `docs/openapi.json`.
pub fn openapi() -> String {
    // Never fails: all keys are texts.
    let mut json = Document::openapi().to_pretty_json().unwrap_or_default();
    json.push('\n');
    json
}

/// Every route of the API with its methods.
fn routes() -> Vec<(&'static str, MethodRouter<Api>)> {
    vec![
        ("/api/v1/info", get(info)),
        ("/api/v1/deployments", post(deployments::deploy)),
        ("/api/v1/process-definitions", get(definitions::list)),
        ("/api/v1/process-definitions/{id}", get(definitions::read)),
        (
            "/api/v1/process-definitions/{id}/xml",
            get(definitions::xml),
        ),
        (
            "/api/v1/process-instances",
            get(instances::list).post(instances::start),
        ),
        ("/api/v1/process-instances/{id}", get(instances::read)),
        (
            "/api/v1/process-instances/{id}/cancel",
            post(instances::cancel),
        ),
        (
            "/api/v1/process-instances/{id}/variables",
            get(instances::variables),
        ),
        ("/api/v1/user-tasks", get(user_tasks::list)),
        ("/api/v1/user-tasks/{id}", get(user_tasks::read)),
        (
            "/api/v1/user-tasks/{id}/complete",
            post(user_tasks::complete),
        ),
        ("/api/v1/external-tasks", get(external_tasks::list)),
        (
            "/api/v1/external-tasks/fetch-and-lock",
            post(external_tasks::fetch_and_lock),
        ),
        (
            "/api/v1/external-tasks/{id}/complete",
            post(external_tasks::complete),
        ),
        (
            "/api/v1/external-tasks/{id}/failure",
            post(external_tasks::fail),
        ),
        (
            "/api/v1/external-tasks/{id}/extend-lock",
            post(external_tasks::extend_lock),
        ),
        (
            "/api/v1/external-tasks/{id}/unlock",
            post(external_tasks::unlock),
        ),
        (
            "/api/v1/external-tasks/{id}/retries",
            put(external_tasks::set_retries),
        ),
        ("/api/v1/jobs", get(jobs::list)),
        ("/api/v1/jobs/{id}/retries", put(jobs::set_retries)),
    ]
}

/// The API and the health checks. The health checks answer everybody, because they
/// tell nothing about processes (ADR-0069).
pub fn router(engine: Engine, allowed: Allowed, limits: Arc<Limits>) -> Router {
    let api = Api {
        engine,
        bodies: Bodies::new(limits.clone()),
        answers: Shares::new(limits.answers),
        long_polls: Shares::new(limits.long_polls),
        fetches: Shares::new(limits.fetches),
        lock_changes: Shares::new(limits.lock_changes),
        lists: Shares::new(limits.lists),
        limits,
        probes: Arc::new(Semaphore::new(PROBES)),
    };
    let mut guarded = Router::new();
    for (path, methods) in routes() {
        guarded = guarded.route(path, methods);
    }
    let mut guarded = guarded
        .method_not_allowed_fallback(async || {
            let detail = "This address has no such method.";
            Problem::new(StatusCode::METHOD_NOT_ALLOWED, "method-not-allowed", detail)
        })
        .fallback(async || {
            let detail = "The API has no such address.";
            Problem::new(StatusCode::NOT_FOUND, "no-such-route", detail)
        })
        .layer(middleware::from_fn(refuse_idempotency_key));
    let origins = allowed.origins();
    if !origins.is_empty() {
        // Only these websites get the headers with which a browser lets them in.
        guarded = guarded.layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(origins))
                .allow_methods([Method::GET, Method::POST, Method::PUT])
                .allow_headers([CONTENT_TYPE])
                // A script cannot read them otherwise.
                .expose_headers([RETRY_AFTER, CONTENT_DISPOSITION]),
        );
    }
    let guarded = guarded.layer(middleware::from_fn_with_state(Arc::new(allowed), guard));
    Router::new()
        .route("/health/live", get(async || StatusCode::OK))
        .route("/health/ready", get(ready))
        .merge(guarded)
        .layer(middleware::map_response(never_guess))
        .with_state(api)
}

/// A browser must not take an answer for something else than it says.
async fn never_guess(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// Nothing stores the keys yet, so a client that relies on one has to know (ADR-0068
/// point 5).
async fn refuse_idempotency_key(request: Request, next: Next) -> Response {
    if request.headers().contains_key(IDEMPOTENCY_KEY) {
        let detail =
            "This version does not support the header Idempotency-Key yet. Nothing has changed.";
        let code = "idempotency-key-not-supported";
        return Problem::new(StatusCode::BAD_REQUEST, code, detail).into_response();
    }
    next.run(request).await
}

async fn ready(State(api): State<Api>) -> StatusCode {
    let ping = async {
        let _probe = api.probes.acquire().await;
        api.engine.ping().await
    };
    match timeout(PROBE, ping).await {
        Ok(Ok(())) => StatusCode::OK,
        Ok(Err(error)) => {
            tracing::warn!(%error, "readiness check failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
        Err(_) => {
            tracing::warn!("the database did not answer the readiness check in time");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

/// The server that answers.
#[derive(Serialize, ToSchema)]
struct Info {
    /// Always `agata`.
    name: &'static str,
    version: &'static str,
    /// The node of the engine.
    node: String,
}

/// Tells the version of the server.
#[utoipa::path(
    get, path = "/api/v1/info", operation_id = "getServerInfo", tag = "server",
    responses((status = 200, description = "The server", body = Info), (status = "default", description = "An error", body = Details, content_type = "application/problem+json"))
)]
async fn info(State(api): State<Api>) -> Answer {
    let info = Info {
        name: "agata",
        version: env!("CARGO_PKG_VERSION"),
        node: api.engine.node_id().into(),
    };
    changed(StatusCode::OK, &info)
}

type Answer = Result<Response, Problem>;

impl Api {
    fn services(&self) -> &Services {
        self.engine.services()
    }

    /// Reads variables with the settings of the engine.
    fn reader(&self) -> Reader {
        Reader {
            options: self.services().deployment_options().expressions.clone(),
            max_memory: self.bodies.max_memory(),
        }
    }

    /// Who asks. There is no sign-in before M7.
    fn caller(&self) -> Caller {
        Caller::ANONYMOUS
    }

    /// Room for reading and writing an answer that needs at most so many bytes, or an
    /// error after some time.
    async fn room(&self, client: Client, bytes: usize) -> Result<Share, Problem> {
        let share = self.answers.take(client, bytes, self.limits.wait).await;
        share.ok_or_else(Problem::busy)
    }

    /// The answer of a read, which counts until it is sent.
    fn answer(&self, status: StatusCode, value: &impl Serialize, mut room: Share) -> Answer {
        let mut bytes = json(value)?;
        bytes.shrink_to_fit();
        room.set(bytes.len());
        Ok(held_answer(status, bytes, room))
    }
}

/// The answer of a change, or another small one. It needs no room: what has happened
/// must not be reported as `busy`.
fn changed(status: StatusCode, value: &impl Serialize) -> Answer {
    Ok(small_answer(status, json(value)?))
}

fn json(value: &impl Serialize) -> Result<Vec<u8>, Problem> {
    serde_json::to_vec(value).map_err(|error| {
        tracing::error!(%error, "an answer cannot be written");
        Problem::internal()
    })
}

/// The ID in a path.
struct Id(Uuid);

impl<S: Send + Sync> FromRequestParts<S> for Id {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut request::Parts, state: &S) -> Result<Self, Problem> {
        let id = Path::<Uuid>::from_request_parts(parts, state).await;
        let Path(id) = id.map_err(|_| Problem::malformed("The ID in the path is not a UUID."))?;
        Ok(Self(id))
    }
}

/// The parameters of the query. The error has none of their values.
struct Parameters<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for Parameters<T> {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut request::Parts, state: &S) -> Result<Self, Problem> {
        let query = Query::<T>::from_request_parts(parts, state).await;
        let Query(query) = query.map_err(|_| {
            Problem::malformed("The query has an unknown parameter or a wrong value.")
        })?;
        Ok(Self(query))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use serde_json::Value;

    use super::{openapi, routes};

    /// The API changes only on purpose, and every change is visible in review.
    #[test]
    fn the_openapi_file_fits_the_code() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/openapi.json");
        if std::env::var_os("OPENAPI_UPDATE").is_some() {
            std::fs::write(&path, openapi()).expect("the file is written");
        }
        let file = std::fs::read_to_string(&path).expect("docs/openapi.json");
        // Git on Windows may have changed the ends of the lines.
        assert!(
            file.replace("\r\n", "\n") == openapi(),
            "docs/openapi.json is old: run this test with OPENAPI_UPDATE=1 and look at the changes"
        );
    }

    /// `every_other_method_is_refused` in `tests/pg_http.rs` compares the methods.
    #[test]
    fn every_route_is_in_the_openapi_file() {
        let document: Value = serde_json::from_str(&openapi()).expect("JSON");
        assert_eq!(document["openapi"], "3.1.0");
        let paths = document["paths"].as_object().expect("paths");
        let described: BTreeSet<_> = paths.keys().map(String::as_str).collect();
        let served: BTreeSet<_> = routes().into_iter().map(|(path, _)| path).collect();
        assert_eq!(described, served);

        // Generators of clients name their functions by these.
        let operations: Vec<_> = paths
            .values()
            .flat_map(|item| item.as_object().expect("methods").values())
            .map(|operation| operation["operationId"].as_str().expect("an ID"))
            .collect();
        let different: BTreeSet<_> = operations.iter().collect();
        assert_eq!(different.len(), operations.len());
    }
}
