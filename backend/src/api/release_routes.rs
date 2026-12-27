//! HTTP entry points for repository release metadata.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Extension, Path, Query, State},
};
use cicd_app::auth::AccessClaims;
use cicd_infra::releases::{self, NewRelease, Release, ReleasePage};
use serde::Deserialize;

use super::{ApiError, ApiResult, AppState, pool};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateRelease {
    pub(crate) tag_name: String,
    #[serde(flatten)]
    pub(crate) metadata: ReleaseMetadata,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct ReleaseMetadata {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) prerelease: bool,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReleaseQuery {
    #[param(minimum = 1, maximum = 100, default = 50)]
    limit: Option<u32>,
    #[param(minimum = 0, default = 0)]
    offset: Option<u32>,
}

#[utoipa::path(get, path="/api/v1/repos/{repo}/releases", tag="releases", params(("repo"=String, Path), ReleaseQuery), responses((status=200, body=ReleasePage), (status=400)))]
pub(crate) async fn list_releases(
    State(state): State<Arc<AppState>>,
    Path(repo): Path<String>,
    Query(query): Query<ReleaseQuery>,
) -> ApiResult<ReleasePage> {
    let limit = query.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::bad_request("limit must be between 1 and 100"));
    }
    releases::list(pool(&state)?, &repo, limit, query.offset.unwrap_or(0))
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
    let name = input.metadata.name.trim();
    if tag.is_empty() || name.is_empty() {
        return Err(ApiError::bad_request("tag_name and name are required"));
    }
    releases::create(
        pool(&state)?,
        repo.trim(),
        NewRelease {
            tag,
            name,
            description: &input.metadata.description,
            prerelease: input.metadata.prerelease,
            principal: claims.map(|claims| claims.0.sub),
        },
    )
    .await
    .map_err(ApiError::internal)?
    .map(Json)
    .ok_or_else(|| ApiError::conflict("release_tag_already_exists"))
}

#[utoipa::path(put, path="/api/v1/repos/{repo}/releases/{tag}", tag="releases", params(("repo"=String, Path), ("tag"=String, Path)), request_body=ReleaseMetadata, responses((status=200, body=Release), (status=404)))]
pub(crate) async fn update_release(
    State(state): State<Arc<AppState>>,
    Path((repo, tag)): Path<(String, String)>,
    Json(input): Json<ReleaseMetadata>,
) -> ApiResult<Release> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("name is required"));
    }
    releases::update(
        pool(&state)?,
        &repo,
        &tag,
        name,
        &input.description,
        input.prerelease,
    )
    .await
    .map_err(ApiError::internal)?
    .map(Json)
    .ok_or_else(ApiError::not_found)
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
