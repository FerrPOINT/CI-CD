use super::{ApiError, ApiResult, AppState, pool};
use crate::execution::workspace_operations;
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    routing::{get, post},
};
use cicd_app::auth::AccessClaims;
use cicd_app::workspace_receipt::WorkspaceOperationError;
use cicd_domain::sdlc_workspace::*;
use std::sync::Arc;
use uuid::Uuid;

pub(crate) mod task_pipeline;

impl From<WorkspaceOperationMismatch> for ApiError {
    fn from(error: WorkspaceOperationMismatch) -> Self {
        Self::conflict(error.to_string())
    }
}

impl From<WorkspaceOperationError> for ApiError {
    fn from(error: WorkspaceOperationError) -> Self {
        use WorkspaceOperationError::*;

        match error {
            InvalidInput(message) => Self::bad_request(message),
            Conflict(message) => Self::conflict(message),
            MissingProject | MissingReceipt => Self::not_found_named(error.to_string()),
            Forbidden => Self::forbidden(),
            Unavailable => Self::unavailable(),
            UnconfiguredOwner | ObservationTimeout => Self::service_unavailable(error.to_string()),
            Mismatch(error) => error.into(),
            Serialization(error) => Self::internal(sqlx::Error::Encode(Box::new(error))),
            Storage(error) => Self::internal(error),
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v1/projects/{project_id}/pipelines/{pipeline_id}/task-workspace",
            get(task_pipeline::read_receipt),
        )
        .route(
            "/api/v1/projects/{project_id}/sdlc/workspace-operations",
            post(prepare_workspace_operation),
        )
        .route(
            "/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}",
            get(get_workspace_operation),
        )
        .route(
            "/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/candidate-evidence",
            get(get_candidate_evidence),
        )
        .route("/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/delivery-operations", post(crate::task_delivery::execute_task_delivery))
        .route("/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/delivery-operations/{delivery_key}", get(crate::task_delivery::get_local_delivery))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::map_response(|mut response: axum::response::Response| async move {
            response.headers_mut().insert("cache-control", axum::http::HeaderValue::from_static("no-store"));
            response
        }))
}

#[utoipa::path(post, path="/api/v1/projects/{project_id}/sdlc/workspace-operations",
    params(("project_id"=Uuid, Path, description="Forge project UUID")),
    request_body=WorkspaceOperationRequest,
    responses((status=200, description="Immutable blocked operation receipt; no workspace admission", body=WorkspaceOperationReceipt),
        (status=400, description="Malformed binding or access"), (status=403, description="Machine/project/scope denied"),
        (status=401, description="Missing, expired or revoked credential"), (status=404, description="Owner project missing"),
        (status=409, description="Changed original key or stale local source/lease"),
        (status=413, description="Request exceeds 16 KiB"), (status=422, description="Unknown, null or malformed typed fields"),
        (status=503, description="Owner configuration unavailable")), tag="SDLC workspace")]
pub async fn prepare_workspace_operation(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<AccessClaims>,
    Path(project): Path<Uuid>,
    Json(request): Json<WorkspaceOperationRequest>,
) -> ApiResult<WorkspaceOperationReceipt> {
    workspace_operations::prepare(
        state.pool.as_ref(),
        &state.config.sdlc_workspace,
        &state.git.root,
        &claims,
        project,
        request,
    )
    .await
    .map(Json)
    .map_err(Into::into)
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}",
    params(("project_id"=Uuid, Path), ("operation_key"=String, Path),
        ("requestHash"=String, Query), ("taskId"=Uuid, Query), ("rootTaskId"=Uuid, Query),
        ("assignmentId"=Uuid, Query), ("executionId"=Uuid, Query), ("fencingToken"=i64, Query)),
    responses((status=200, description="Original receipt plus fresh lease observation; never renewal", body=WorkspaceOperationReadback),
        (status=403, description="Machine/project/read scope denied"), (status=404, description="No receipt owned by this subject"),
        (status=400, description="Missing or malformed original lookup identity"), (status=401, description="Missing, expired or revoked credential"),
        (status=409, description="Original binding/hash mismatch"), (status=503, description="Owner configuration unavailable")), tag="SDLC workspace")]
pub(crate) async fn get_workspace_operation(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<AccessClaims>>,
    child: Option<Extension<crate::delegated_credentials::Identity>>,
    Path((project, key)): Path<(Uuid, String)>,
    Query(expected): Query<WorkspaceOperationLookup>,
) -> ApiResult<WorkspaceOperationReadback> {
    let claims = match (claims, child) {
        (None, Some(Extension(identity))) => {
            return crate::task_delivery::delegated::workspace(
                &state, &identity, project, &key, &expected,
            )
            .await;
        }
        (Some(Extension(claims)), None) => claims,
        _ => return Err(ApiError::forbidden()),
    };
    workspace_operations::read_workspace(
        pool(&state)?,
        &state.config.sdlc_workspace,
        &claims,
        project,
        &key,
        &expected,
    )
    .await
    .map(Json)
    .map_err(Into::into)
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/candidate-evidence",
    params(("project_id"=Uuid, Path), ("operation_key"=String, Path),
        ("requestHash"=String, Query), ("taskId"=Uuid, Query), ("rootTaskId"=Uuid, Query),
        ("assignmentId"=Uuid, Query), ("executionId"=Uuid, Query), ("fencingToken"=i64, Query)),
    responses((status=200, description="Fresh bounded owner evidence; task delivery remains blocked", body=CandidateEvidenceReadback),
        (status=400), (status=401), (status=403), (status=404), (status=409), (status=503)), tag="SDLC workspace")]
pub(crate) async fn get_candidate_evidence(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<AccessClaims>>,
    child: Option<Extension<crate::delegated_credentials::Identity>>,
    Path((project, key)): Path<(Uuid, String)>,
    Query(expected): Query<WorkspaceOperationLookup>,
) -> ApiResult<CandidateEvidenceReadback> {
    let claims = match (claims, child) {
        (None, Some(Extension(identity))) => {
            return crate::task_delivery::delegated::candidate_read(
                &state, &identity, project, &key, &expected,
            )
            .await;
        }
        (Some(Extension(claims)), None) => claims,
        _ => return Err(ApiError::forbidden()),
    };
    workspace_operations::read_candidate(
        pool(&state)?,
        &state.config,
        &state.git.root,
        &claims,
        project,
        &key,
        &expected,
    )
    .await
    .map(Json)
    .map_err(Into::into)
}
