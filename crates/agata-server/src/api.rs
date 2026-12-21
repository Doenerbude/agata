//! HTTP routes. M0: health probes and server info.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use agata_engine::Engine;

pub fn router(engine: Engine) -> Router {
    Router::new()
        .route("/health/live", get(|| async { StatusCode::OK }))
        .route("/health/ready", get(ready))
        .route("/api/v1/info", get(info))
        .with_state(engine)
}

async fn ready(State(engine): State<Engine>) -> StatusCode {
    match engine.ping().await {
        Ok(()) => StatusCode::OK,
        Err(err) => {
            tracing::warn!(%err, "readiness check failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

async fn info(State(engine): State<Engine>) -> Json<Value> {
    Json(json!({
        "name": "agata",
        "version": env!("CARGO_PKG_VERSION"),
        "node": engine.node_id(),
    }))
}
