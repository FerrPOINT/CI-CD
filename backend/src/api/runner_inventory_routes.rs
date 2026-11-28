//! HTTP boundary for runner inventory.

use super::dto::{ResourceListParams, ResourceStatusParam};
use super::{ApiError, ApiResult, AppState, pool};
use crate::execution::runner_inventory::{self, InventoryError};
use crate::platform::ResourcePage;
use axum::{
    Json,
    extract::{Extension, Path, Query, State},
};
use cicd_app::auth::AccessClaims;
use cicd_infra::runner_inventory::Runner;
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct RegisterRunner {
    name: String,
    #[serde(default)]
    tags: Vec<String>,
}

impl From<InventoryError> for ApiError {
    fn from(error: InventoryError) -> Self {
        match error {
            InventoryError::Invalid(message) => Self::bad_request(message),
            InventoryError::NotFound => Self::not_found(),
            InventoryError::Unavailable => Self::unavailable(),
            InventoryError::Storage(error) => Self::internal(error),
        }
    }
}

#[utoipa::path(get, path = "/api/v1/runners", tag = "runners", params(ResourceListParams, ResourceStatusParam), responses((status = 200, body = ResourcePage<Runner>), (status = 400)))]
pub(crate) async fn list_runners(
    State(state): State<Arc<AppState>>,
    Query(params): Query<ResourceListParams>,
    Query(filter): Query<ResourceStatusParam>,
) -> ApiResult<ResourcePage<Runner>> {
    let (limit, offset, search) = params.bounds()?;
    let (items, total) = runner_inventory::list(
        state.pool.as_ref(),
        limit,
        offset,
        search,
        filter.status.as_deref(),
    )
    .await?;
    Ok(Json(ResourcePage { items, total }))
}

#[utoipa::path(post, path = "/api/v1/runners", tag = "runners", request_body = RegisterRunner, responses((status = 200, body = Runner), (status = 400)))]
pub(crate) async fn register_runner(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<AccessClaims>>,
    Json(input): Json<RegisterRunner>,
) -> ApiResult<Runner> {
    let actor = claims.ok_or_else(ApiError::unauthorized)?.0.sub;
    let runner = runner_inventory::register(pool(&state)?, actor, &input.name, input.tags).await?;
    Ok(Json(runner))
}

#[utoipa::path(delete, path = "/api/v1/runners/{runner_id}", tag = "runners", params(("runner_id" = Uuid, Path)), responses((status = 200), (status = 404)))]
pub(crate) async fn delete_runner(
    State(state): State<Arc<AppState>>,
    Path(runner_id): Path<Uuid>,
    claims: Option<Extension<AccessClaims>>,
) -> ApiResult<serde_json::Value> {
    let actor = claims.ok_or_else(ApiError::unauthorized)?.0.sub;
    let deleted = runner_inventory::delete(pool(&state)?, actor, runner_id).await?;
    Ok(Json(serde_json::json!({"deleted": deleted})))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request, StatusCode},
    };
    use tower::ServiceExt;
    use uuid::Uuid;

    #[tokio::test]
    async fn inventory_routes_require_configured_authentication() {
        let app = crate::api::app_with_auth_secret(None, None);
        let detail = format!("/api/v1/runners/{}", Uuid::new_v4());
        for (method, path) in [
            (Method::GET, "/api/v1/runners"),
            (Method::POST, "/api/v1/runners"),
            (Method::DELETE, detail.as_str()),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                body["error"]["message"],
                "CI/CD authentication is not configured"
            );
        }
    }
}
