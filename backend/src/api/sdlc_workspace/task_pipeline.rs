//! HTTP entry points for SDLC task pipeline custody.

use super::{ApiResult, AppState, pool};
use crate::{delegated_credentials::Identity, execution::task_pipeline};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use cicd_app::auth::AccessClaims;
use cicd_domain::sdlc_workspace::WorkspaceOperationReceipt;
use std::sync::Arc;
use uuid::Uuid;

pub(crate) mod read_detail;
pub(crate) mod renewal;

/// Authenticated original locator: pending is null, not accepted/success; no lease token.
#[utoipa::path(get, path="/api/v1/projects/{project_id}/pipelines/{pipeline_id}/task-workspace",
    tag="SDLC workspace", params(("project_id"=Uuid, Path),("pipeline_id"=Uuid, Path)),
    responses((status=200,body=Option<WorkspaceOperationReceipt>),(status=403),(status=404)))]
pub(crate) async fn read_receipt(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<AccessClaims>>,
    child: Option<Extension<Identity>>,
    Path((project, pipeline)): Path<(Uuid, Uuid)>,
) -> ApiResult<Option<WorkspaceOperationReceipt>> {
    let receipt = task_pipeline::receipt::read(
        pool(&state)?,
        &state.config,
        claims.as_ref().map(|Extension(claims)| claims),
        child.as_ref().map(|Extension(identity)| identity),
        project,
        pipeline,
    )
    .await?;
    Ok(Json(receipt))
}
