//! HTTP adapter for repository synchronization.
use crate::{
    api::{ApiError, AppState},
    execution::repository_sync as sync,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use cicd_domain::repository_sync::*;
use cicd_infra::{
    repository_sync::{PgSyncStore, SyncListFilter},
    secrets::Secrets,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

fn store(state: &AppState) -> Result<PgSyncStore, ApiError> {
    Ok(PgSyncStore {
        pool: super::pool(state)?.clone(),
        worker_enabled: state.config.git_sync.enabled,
        interval_seconds: state.config.git_sync.interval_seconds,
    })
}

fn write_context<'a>(
    state: &'a AppState,
    store: &'a PgSyncStore,
    secrets: &'a Secrets,
) -> sync::WriteContext<'a> {
    sync::WriteContext {
        store,
        git_root: &state.git.root,
        admission_pool: state.namespace_admission_pool.as_ref(),
        secrets,
        allowed_gitlab_origins: &state.config.git_sync.allowed_gitlab_origins,
        github_connect_proxy: state.config.git_sync.github_connect_proxy.as_ref(),
    }
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ConnectionPage {
    pub items: Vec<Connection>,
    pub total: i64,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct RunPage {
    pub items: Vec<SyncRun>,
    pub total: i64,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct RefPage {
    pub items: Vec<RefResult>,
    pub total: i64,
}
#[derive(Default, Deserialize, utoipa::IntoParams)]
pub struct SyncListQuery {
    pub view_spaces: Option<String>,
    pub view_projects: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub provider: Option<String>,
    pub state: Option<String>,
    pub group_id: Option<Uuid>,
    pub repository_id: Option<Uuid>,
}

#[derive(Default, Deserialize, utoipa::IntoParams)]
pub struct SyncQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub connection_id: Option<Uuid>,
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct SyncRunsQuery {
    pub view_spaces: Option<String>,
    pub view_projects: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub connection_id: Option<Uuid>,
}

fn operation_key(headers: &HeaderMap) -> Option<Uuid> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<Uuid>().ok())
        .filter(|v| !v.is_nil())
}
#[utoipa::path(get,operation_id="forge_repository_sync_list",path="/api/v1/repository-syncs",tag="repository-sync",params(SyncListQuery),responses((status=200,body=ConnectionPage),(status=403)))]
pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    Query(query): Query<SyncListQuery>,
    identity: Option<Extension<crate::request_identity::VerifiedRequestIdentity>>,
) -> Result<Response, ApiError> {
    let sync_store = store(&state)?;
    let view =
        crate::workspace_spaces::parse_view_selection(query.view_spaces, query.view_projects)?;
    let filter = SyncListFilter {
        search: query.search.as_deref().unwrap_or(""),
        provider: query.provider.as_deref().unwrap_or(""),
        state: query.state.as_deref().unwrap_or(""),
        group: query.group_id,
        repository: query.repository_id,
    };
    let (items, total, admission) = sync::list(
        &sync_store,
        &state.git.root,
        &claims,
        filter,
        view,
        identity.as_ref().map(|Extension(identity)| identity),
        (query.limit.unwrap_or(20), query.offset.unwrap_or(0)),
    )
    .await?;
    let response = Json(ConnectionPage { items, total }).into_response();
    if let Some(admission) = admission {
        admission.response(response)
    } else {
        Ok(response)
    }
}
#[utoipa::path(get,operation_id="forge_repository_sync_get",path="/api/v1/catalog/repositories/{id}/sync",tag="repository-sync",params(("id"=Uuid,Path),SyncQuery),responses((status=200,body=Connection),(status=403)))]
pub(crate) async fn get_connection(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    common: Option<Extension<crate::space_admission::RepositoryRead>>,
    Path(id): Path<Uuid>,
    Query(query): Query<SyncQuery>,
) -> Result<Json<Connection>, ApiError> {
    let connection = sync::connection(
        &store(&state)?,
        &state.git.root,
        id,
        query.connection_id.unwrap_or(id),
        &claims,
        common.is_some(),
    )
    .await?;
    Ok(Json(connection))
}

#[utoipa::path(put,operation_id="forge_repository_sync_save",path="/api/v1/catalog/repositories/{id}/sync",tag="repository-sync",params(("id"=Uuid,Path),("Idempotency-Key"=Uuid,Header),SyncQuery),request_body=SaveConnection,responses((status=200,body=Connection),(status=409)))]
pub(crate) async fn save_connection(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    permit: Option<Extension<crate::space_admission::RepositoryWrite>>,
    Path(id): Path<Uuid>,
    Query(query): Query<SyncQuery>,
    headers: HeaderMap,
    Json(input): Json<SaveConnection>,
) -> Result<Json<Connection>, ApiError> {
    let connection = sync::save_connection(
        write_context(&state, &store(&state)?, &Secrets(state.config.secrets.key)),
        &claims,
        permit.as_ref().map(|Extension(permit)| permit),
        id,
        query.connection_id.unwrap_or(id),
        operation_key(&headers),
        input,
    )
    .await?;
    Ok(Json(connection))
}
#[utoipa::path(post,operation_id="forge_repository_sync_check",path="/api/v1/catalog/repositories/{id}/sync/check",tag="repository-sync",params(("id"=Uuid,Path),SyncQuery),request_body=CheckConnection,responses((status=200,body=CheckResult),(status=503)))]
pub(crate) async fn check(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    permit: Option<Extension<crate::space_admission::RepositoryWrite>>,
    Path(id): Path<Uuid>,
    Query(query): Query<SyncQuery>,
    Json(input): Json<CheckConnection>,
) -> Result<Json<CheckResult>, ApiError> {
    let result = sync::check(
        write_context(&state, &store(&state)?, &Secrets(state.config.secrets.key)),
        &claims,
        permit.as_ref().map(|Extension(permit)| permit),
        id,
        query.connection_id.unwrap_or(id),
        input,
    )
    .await?;
    Ok(Json(result))
}
#[utoipa::path(post,operation_id="forge_repository_sync_start",path="/api/v1/catalog/repositories/{id}/sync/runs",tag="repository-sync",params(("id"=Uuid,Path),("Idempotency-Key"=Uuid,Header),SyncQuery),responses((status=202,body=SyncRun),(status=409),(status=503)))]
pub(crate) async fn start(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    permit: Option<Extension<crate::space_admission::RepositoryWrite>>,
    Path(id): Path<Uuid>,
    Query(query): Query<SyncQuery>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<SyncRun>), ApiError> {
    let run = sync::start(
        write_context(&state, &store(&state)?, &Secrets(state.config.secrets.key)),
        &claims,
        permit.as_ref().map(|Extension(permit)| permit),
        id,
        query.connection_id.unwrap_or(id),
        operation_key(&headers),
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}
#[utoipa::path(get,operation_id="forge_repository_sync_runs",path="/api/v1/catalog/repositories/{id}/sync/runs",tag="repository-sync",params(("id"=Uuid,Path),SyncRunsQuery),responses((status=200,body=RunPage)))]
pub(crate) async fn runs(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    common: Option<Extension<crate::space_admission::RepositoryRead>>,
    Path(id): Path<Uuid>,
    Query(query): Query<SyncRunsQuery>,
    identity: Option<Extension<crate::request_identity::VerifiedRequestIdentity>>,
) -> Result<Response, ApiError> {
    let sync_store = store(&state)?;
    sync::authorize(
        &sync_store,
        &state.git.root,
        id,
        &claims,
        false,
        common.is_some(),
    )
    .await?;
    let view =
        crate::workspace_spaces::parse_view_selection(query.view_spaces, query.view_projects)?;
    let (items, total, catalog) = sync::runs(
        &sync_store,
        id,
        query.connection_id.unwrap_or(id),
        view,
        identity.as_ref().map(|Extension(identity)| identity),
        (query.limit.unwrap_or(20), query.offset.unwrap_or(0)),
    )
    .await?;
    let response = Json(RunPage { items, total }).into_response();
    match catalog {
        Some(catalog) => catalog.response(response),
        None => Ok(response),
    }
}
#[utoipa::path(get,operation_id="forge_repository_sync_run",path="/api/v1/catalog/repositories/{id}/sync/runs/{run_id}",tag="repository-sync",params(("id"=Uuid,Path),("run_id"=Uuid,Path),SyncQuery),responses((status=200,body=SyncRun),(status=404)))]
pub(crate) async fn run(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    common: Option<Extension<crate::space_admission::RepositoryRead>>,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<SyncQuery>,
) -> Result<Json<SyncRun>, ApiError> {
    let sync_store = store(&state)?;
    sync::authorize(
        &sync_store,
        &state.git.root,
        id,
        &claims,
        false,
        common.is_some(),
    )
    .await?;
    Ok(Json(
        sync::run(&sync_store, id, run_id, query.connection_id).await?,
    ))
}
#[utoipa::path(get,operation_id="forge_repository_sync_refs",path="/api/v1/catalog/repositories/{id}/sync/runs/{run_id}/refs",tag="repository-sync",params(("id"=Uuid,Path),("run_id"=Uuid,Path),SyncQuery),responses((status=200,body=RefPage)))]
pub(crate) async fn refs(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    common: Option<Extension<crate::space_admission::RepositoryRead>>,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<SyncQuery>,
) -> Result<Json<RefPage>, ApiError> {
    let sync_store = store(&state)?;
    sync::authorize(
        &sync_store,
        &state.git.root,
        id,
        &claims,
        false,
        common.is_some(),
    )
    .await?;
    let (items, total) = sync::refs(
        &sync_store,
        id,
        run_id,
        query.connection_id,
        (query.limit.unwrap_or(50), query.offset.unwrap_or(0)),
    )
    .await?;
    Ok(Json(RefPage { items, total }))
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RepositorySyncScheduleStatus)]
pub struct ScheduleStatus {
    pub version: i64,
    pub settings: Schedule,
    pub worker_enabled: bool,
    pub concurrency: usize,
}
fn schedule_status(state: &AppState, policy: ScheduleState) -> ScheduleStatus {
    ScheduleStatus {
        version: policy.version,
        settings: policy.settings,
        worker_enabled: state.config.git_sync.enabled,
        concurrency: state.config.git_sync.concurrency,
    }
}
fn schedule_defaults(state: &AppState) -> Schedule {
    Schedule {
        interval_seconds: state.config.git_sync.interval_seconds,
        on_change: state.config.git_sync.on_change,
    }
}
#[utoipa::path(get,operation_id="forge_repository_sync_schedule_get",path="/api/v1/repository-sync-schedule",tag="repository-sync",responses((status=200,body=ScheduleStatus),(status=403)))]
pub(crate) async fn get_schedule(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<cicd_app::auth::AccessClaims>>,
) -> Result<Json<ScheduleStatus>, ApiError> {
    let claims = claims.ok_or_else(ApiError::forbidden)?.0;
    let policy = sync::get_schedule(&store(&state)?, &claims, schedule_defaults(&state)).await?;
    Ok(Json(schedule_status(&state, policy)))
}
#[utoipa::path(put,operation_id="forge_repository_sync_schedule_save",path="/api/v1/repository-sync-schedule",tag="repository-sync",params(("Idempotency-Key"=Uuid,Header)),request_body=SaveSchedule,responses((status=200,body=ScheduleStatus),(status=400),(status=403),(status=409)))]
pub(crate) async fn save_schedule(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<cicd_app::auth::AccessClaims>>,
    headers: HeaderMap,
    Json(input): Json<SaveSchedule>,
) -> Result<Json<ScheduleStatus>, ApiError> {
    let claims = claims.ok_or_else(ApiError::forbidden)?.0;
    let policy = sync::save_schedule(
        &store(&state)?,
        &claims,
        operation_key(&headers),
        input,
        schedule_defaults(&state),
    )
    .await?;
    Ok(Json(schedule_status(&state, policy)))
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/repository-syncs", get(list))
        .route(
            "/api/v1/repository-sync-schedule",
            get(get_schedule).put(save_schedule),
        )
        .route(
            "/api/v1/catalog/repositories/{id}/sync",
            get(get_connection).put(save_connection),
        )
        .route("/api/v1/catalog/repositories/{id}/sync/check", post(check))
        .route(
            "/api/v1/catalog/repositories/{id}/sync/runs",
            get(runs).post(start),
        )
        .route(
            "/api/v1/catalog/repositories/{id}/sync/runs/{run_id}",
            get(run),
        )
        .route(
            "/api/v1/catalog/repositories/{id}/sync/runs/{run_id}/refs",
            get(refs),
        )
}
