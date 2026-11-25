//! HTTP health and readiness entry points.

use super::AppState;
use crate::database_readiness::{self, Readiness};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use std::sync::Arc;

#[utoipa::path(
    get,
    path = "/api/v1/health",
    tag = "health",
    responses((status = 200, description = "Liveness"))
)]
pub(crate) async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok", "service": "cicd"}))
}

#[utoipa::path(
    get,
    path = "/api/v1/readiness",
    tag = "health",
    responses(
        (status = 200, description = "Database-aware readiness", body = Readiness),
        (status = 503, description = "Database or migrations are not ready", body = Readiness)
    )
)]
pub(crate) async fn readiness(State(state): State<Arc<AppState>>) -> axum::response::Response {
    let report = database_readiness::check(state.pool.as_ref()).await;
    let status = if report.status == "ready" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(report)).into_response()
}
