//! HTTP entry points for repository release metadata.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Extension, Path, State},
};
use cicd_app::auth::AccessClaims;
use cicd_infra::releases::{self, NewRelease, Release};
use serde::Deserialize;

use super::{ApiError, ApiResult, AppState, pool};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateRelease {
    pub(crate) tag_name: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) prerelease: bool,
}

#[utoipa::path(get, path="/api/v1/repos/{repo}/releases", tag="releases", params(("repo"=String, Path)), responses((status=200, body=[Release])))]
pub(crate) async fn list_releases(
    State(state): State<Arc<AppState>>,
    Path(repo): Path<String>,
) -> ApiResult<Vec<Release>> {
    releases::list(pool(&state)?, &repo)
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

#[utoipa::path(post, path="/api/v1/repos/{repo}/releases", tag="releases", params(("repo"=String, Path)), request_body=CreateRelease, responses((status=200, body=Release)))]
pub(crate) async fn create_release(
    State(state): State<Arc<AppState>>,
    Path(repo): Path<String>,
    claims: Option<Extension<AccessClaims>>,
    Json(input): Json<CreateRelease>,
) -> ApiResult<Release> {
    let tag = input.tag_name.trim();
    let name = input.name.trim();
    if tag.is_empty() || name.is_empty() {
        return Err(ApiError::bad_request("tag_name and name are required"));
    }
    releases::upsert(
        pool(&state)?,
        repo.trim(),
        NewRelease {
            tag,
            name,
            description: &input.description,
            prerelease: input.prerelease,
            principal: claims.map(|claims| claims.0.sub),
        },
    )
    .await
    .map(Json)
    .map_err(ApiError::internal)
}

#[utoipa::path(get, path="/api/v1/repos/{repo}/releases/{tag}", tag="releases", params(("repo"=String, Path), ("tag"=String, Path)), responses((status=200, body=Release), (status=404)))]
pub(crate) async fn get_release(
    State(state): State<Arc<AppState>>,
    Path((repo, tag)): Path<(String, String)>,
) -> ApiResult<Release> {
    releases::find(pool(&state)?, &repo, &tag)
        .await
        .map_err(ApiError::internal)?
        .map(Json)
        .ok_or_else(ApiError::not_found)
}

#[utoipa::path(delete, path="/api/v1/repos/{repo}/releases/{tag}", tag="releases", params(("repo"=String, Path), ("tag"=String, Path)), responses((status=200), (status=404)))]
pub(crate) async fn delete_release(
    State(state): State<Arc<AppState>>,
    Path((repo, tag)): Path<(String, String)>,
) -> ApiResult<serde_json::Value> {
    let deleted = releases::delete(pool(&state)?, &repo, &tag)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(serde_json::json!({ "deleted": deleted.to_string() })))
}
