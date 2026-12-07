use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use cicd_app::architecture_reports::ScanInput;
use cicd_infra::reports::architecture as snapshots;
use pdlc_auth_core::http_authority::RequestAuthority;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::{Admission, ApiError, AppState, FleetReader, credential, require_active_run};

/// Read from the server-owned launch only. The agent cannot select another snapshot.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SnapshotReference {
    pub(super) configuration_id: Uuid,
    pub(super) scan_id: Uuid,
    pub(super) content_sha256: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidenceQuery {
    repository_id: Option<Uuid>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub(crate) struct ArchitectureEvidence {
    run_id: Uuid,
    receipt: snapshots::SnapshotReceipt,
    inputs: Vec<ScanInput>,
    report: Option<serde_json::Value>,
}

pub(super) fn reference<'a>(
    admission: &'a Admission,
    run: Uuid,
    subject: &str,
) -> Result<&'a SnapshotReference, ApiError> {
    require_active_run(admission, run, subject)?;
    let snapshot = admission
        .context
        .architecture_snapshot
        .as_ref()
        .ok_or_else(ApiError::forbidden)?;
    if snapshot.configuration_id.is_nil()
        || snapshot.scan_id.is_nil()
        || snapshot.content_sha256.len() != 64
        || !snapshot
            .content_sha256
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ApiError::forbidden());
    }
    Ok(snapshot)
}

#[utoipa::path(
    get, operation_id = "background_architecture_evidence",
    path = "/api/v1/background/runs/{run}/architecture",
    params(("run" = Uuid, Path), EvidenceQuery),
    responses((status = 200, body = ArchitectureEvidence), (status = 401), (status = 403), (status = 404), (status = 503)),
    security(("bearer_auth" = [])), tag = "background",
)]
pub(crate) async fn evidence(
    State(state): State<Arc<AppState>>,
    Path(run): Path<Uuid>,
    Query(query): Query<EvidenceQuery>,
    Extension(authority): Extension<RequestAuthority>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let actor = credential(&headers, &authority).await?;
    let reader = FleetReader::shared().await?;
    let admission = reader.admission(run).await?;
    let snapshot = reference(&admission, run, &actor.context.user_id)?;
    let owner = crate::product_tokens::current_owner(admission.context.owner_subject).await?;
    if owner.decision.issuer != admission.context.owner_issuer {
        return Err(ApiError::forbidden());
    }
    let db = crate::api::pool(&state)?;
    let anchor =
        crate::api::report_routes::architecture::project_repository(db, snapshot.configuration_id)
            .await?;
    let selection = snapshots::select(db, snapshot.configuration_id, Some(snapshot.scan_id))
        .await
        .map_err(ApiError::internal)?
        .filter(|selection| selection.receipt.content_sha256 == snapshot.content_sha256)
        .ok_or_else(ApiError::forbidden)?;
    let scope = crate::space_admission::architecture_owner_read(db, anchor, &owner, false).await?;
    authority.restrict_to(scope.monotonic_deadline());
    for input in &selection.inputs {
        if input.repository_id != anchor {
            let proof = crate::space_admission::architecture_owner_read(
                db,
                input.repository_id,
                &owner,
                false,
            )
            .await?;
            authority.restrict_to(proof.monotonic_deadline());
        }
    }
    let report = if let Some(repository) = query.repository_id {
        let report = snapshots::snapshot_report(db, snapshot.configuration_id, &selection, repository)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if authority.original_deadline().is_none_or(|deadline| std::time::Instant::now() >= deadline) {
            return Err(ApiError::forbidden());
        }
        reader.record_read(run, &serde_json::json!({
            "architecture_snapshot": snapshot,
            "repository_id": repository,
            "input_count": selection.inputs.len(),
        })).await?;
        Some(report)
    } else {
        None
    };
    let mut response = Json(ArchitectureEvidence {
        run_id: run,
        receipt: selection.receipt,
        inputs: selection.inputs,
        report,
    })
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
    Ok(response)
}
