use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use cicd_app::architecture_reports::{ScanInput, normalize_inputs};
use cicd_infra::reports::architecture::{self as snapshots, ConfigurationChoices};
use pdlc_auth_core::service_bridge::ConfirmedSpaceRead;
use pdlc_shared::space_access::ProjectRef;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    api::{ApiError, AppState, dto::ResourceListParams, pool},
    execution::pipeline_trigger::{architecture as execution, resolve_commit_sha},
    git_host::GitDeadline,
    request_identity::VerifiedRequestIdentity,
};

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScanRequest {
    sources: Vec<ArchitectureScanSource>,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
struct ArchitectureScanSource {
    project_id: Uuid,
    commit: String,
}

#[derive(Deserialize)]
pub(crate) struct ConfigurationQuery {
    repository_id: Uuid,
}

#[derive(Deserialize, utoipa::IntoParams)]
pub(crate) struct SnapshotQuery {
    scan_id: Option<Uuid>,
    /// Canonical Tracker instance and project, separated by `/`.
    tracker_project: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub(crate) struct Snapshot {
    receipt: snapshots::SnapshotReceipt,
    inputs: Vec<ScanInput>,
    c4_inputs: Vec<snapshots::C4Input>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tracker_project: Option<ProjectRef>,
}

fn human(identity: &VerifiedRequestIdentity) -> Result<(), ApiError> {
    if !matches!(identity.claims.role.as_str(), "admin" | "user")
        || identity.claims.service_account_name.is_some()
    {
        return Err(ApiError::forbidden());
    }
    identity.require_scope("ci-cd:read")?;
    Ok(())
}

pub(crate) async fn project_repository(db: &PgPool, project: Uuid) -> Result<Uuid, ApiError> {
    sqlx::query_scalar(
        "SELECT r.id FROM projects p JOIN repository_catalog r ON r.id=p.repository_id
         WHERE p.id=$1 AND r.ready AND r.kind='hosted'",
    )
    .bind(project)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::forbidden)
}

async fn repository_read(
    db: &PgPool,
    repository: Uuid,
    identity: &VerifiedRequestIdentity,
    write: bool,
) -> Result<(String, ConfirmedSpaceRead), ApiError> {
    let storage: String = sqlx::query_scalar(
        "SELECT storage_name FROM repository_catalog WHERE id=$1 AND ready AND kind='hosted'",
    )
    .bind(repository)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::forbidden)?;
    if let Some(project) = identity.claims.token_project_id {
        if !cicd_infra::project_access::repository_linked_to_project(db, &storage, project)
            .await
            .map_err(ApiError::internal)?
        {
            return Err(ApiError::forbidden());
        }
    }
    let proof = crate::space_admission::repository(db, &storage, identity, write).await?;
    Ok((storage, proof))
}

async fn snapshot_access(
    db: &PgPool,
    anchor: Uuid,
    identity: &VerifiedRequestIdentity,
    mut scope: ConfirmedSpaceRead,
    inputs: &[ScanInput],
) -> Result<ConfirmedSpaceRead, ApiError> {
    for input in inputs {
        if input.repository_id != anchor {
            let (_, proof) = repository_read(db, input.repository_id, identity, false).await?;
            if proof.monotonic_deadline() < scope.monotonic_deadline() {
                scope = proof;
            }
        }
    }
    Ok(scope)
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/reports/architecture/configurations", tag="reports",
    params(("project_id"=Uuid, Path), ("repository_id"=Uuid, Query),
        ("limit"=Option<i64>, Query, minimum=1, maximum=101),
        ("offset"=Option<i64>, Query, minimum=0), ("q"=Option<String>, Query, max_length=200)),
    responses((status=200, body=ConfigurationChoices), (status=403)))]
pub(crate) async fn configuration_choices(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path(project): Path<Uuid>,
    Query(query): Query<ConfigurationQuery>,
    Query(page): Query<ResourceListParams>,
) -> Result<Response, ApiError> {
    let (limit, offset, search) = page.bounds()?;
    human(&identity)?;
    let db = pool(&state)?;
    let anchor = project_repository(db, project).await?;
    let (_, mut scope) = repository_read(db, anchor, &identity, false).await?;
    if query.repository_id != anchor {
        let (_, proof) = repository_read(db, query.repository_id, &identity, false).await?;
        if proof.monotonic_deadline() < scope.monotonic_deadline() {
            scope = proof;
        }
    }
    let page = snapshots::configuration_choices(
        db,
        query.repository_id,
        identity.claims.token_project_id,
        search,
        limit,
        offset,
    )
    .await
    .map_err(ApiError::internal)?;
    crate::space_admission::read_response(scope, Json(page).into_response())
}

#[utoipa::path(post, path="/api/v1/projects/{project_id}/reports/architecture/scans", tag="reports",
    params(("project_id"=Uuid, Path), ("Idempotency-Key"=Uuid, Header)), request_body=ScanRequest,
    responses((status=202, body=snapshots::Reservation), (status=400), (status=403), (status=409), (status=503)))]
pub(crate) async fn start_scan(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path(project): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<ScanRequest>,
) -> Result<(StatusCode, Json<snapshots::Reservation>), ApiError> {
    human(&identity)?;
    let origin = crate::pipeline_authority::current()?.ok_or_else(ApiError::forbidden)?;
    if !crate::central_auth::application_policy_required()? {
        return Err(ApiError::service_unavailable(
            "architecture_runner_unavailable",
        ));
    }
    let image = state
        .config
        .runner
        .architecture_scanner_image()
        .ok_or_else(|| ApiError::service_unavailable("architecture_runner_unavailable"))?;
    let key = headers
        .get("idempotency-key")
        .and_then(|header| header.to_str().ok())
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| ApiError::bad_request("Expected a UUID Idempotency-Key"))?;
    let db = pool(&state)?;
    let (_, proof) =
        repository_read(db, project_repository(db, project).await?, &identity, true).await?;
    let mut origin = origin.restrict(GitDeadline::admission(&proof));
    let mut sources = Vec::new();
    for source in request.sources {
        let repository_id = project_repository(db, source.project_id).await?;
        let (storage, proof) = repository_read(db, repository_id, &identity, true).await?;
        origin = origin.restrict(GitDeadline::admission(&proof));
        sources.push((
            storage,
            execution::Source {
                project_id: source.project_id,
                input: ScanInput {
                    repository_id,
                    commit: source.commit,
                },
            },
        ));
    }
    normalize_inputs(
        sources
            .iter()
            .map(|(_, source)| source.input.clone())
            .collect(),
    )
    .map_err(|error| ApiError::bad_request(error.to_string()))?;
    for (storage, source) in &sources {
        let commit = &source.input.commit;
        if resolve_commit_sha(Some(storage), commit, &state.git.root)
            .await
            .as_deref()
            != Some(commit.as_str())
        {
            return Err(ApiError::conflict("architecture_source_commit_unavailable"));
        }
    }
    let reservation = execution::enqueue(
        db,
        project,
        origin,
        key,
        image,
        sources.into_iter().map(|(_, source)| source).collect(),
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(reservation)))
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/reports/architecture", tag="reports",
    params(("project_id"=Uuid, Path), SnapshotQuery),
    responses((status=200, body=Option<Snapshot>), (status=403), (status=404)))]
pub(crate) async fn read_snapshot(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path(project): Path<Uuid>,
    Query(query): Query<SnapshotQuery>,
) -> Result<Response, ApiError> {
    human(&identity)?;
    let db = pool(&state)?;
    let anchor = project_repository(db, project).await?;
    let (selection, scope) =
        authorized_snapshot(db, project, anchor, query.scan_id, &identity).await?;
    let (tracker_project, catalog) = if let Some(requested) = query.tracker_project {
        if query.scan_id.is_none() {
            return Err(ApiError::bad_request(
                "Expected an exact scan_id for the Tracker project",
            ));
        }
        let view = crate::workspace_spaces::parse_view_selection(None, Some(requested))?;
        let Some([tracker_project]) = view.projects.as_deref() else {
            return Err(ApiError::bad_request("Expected one Tracker project"));
        };
        let tracker_project = tracker_project.clone();
        let catalog =
            crate::space_admission::view_catalog(db, &identity, view, Some(vec![anchor])).await?;
        if !catalog
            .view_bindings()
            .1
            .is_some_and(|repositories| repositories.contains(&anchor))
        {
            return Err(ApiError::forbidden());
        }
        (Some(tracker_project), Some(catalog))
    } else {
        (None, None)
    };
    let overview = if let Some(selection) = selection {
        let c4_inputs = snapshots::snapshot_c4(db, project, &selection)
            .await
            .map_err(ApiError::internal)?;
        Some(Snapshot {
            receipt: selection.receipt,
            inputs: selection.inputs,
            c4_inputs,
            tracker_project,
        })
    } else {
        None
    };
    let response = crate::space_admission::read_response(scope, Json(overview).into_response())?;
    match catalog {
        Some(catalog) => catalog.response(response),
        None => Ok(response),
    }
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/reports/architecture/scans/{scan_id}/repositories/{repository_id}", tag="reports",
    params(("project_id"=Uuid, Path), ("scan_id"=Uuid, Path), ("repository_id"=Uuid, Path)),
    responses((status=200, body=serde_json::Value), (status=403), (status=404)))]
pub(crate) async fn read_repository_report(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((project, scan, repository)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    human(&identity)?;
    let db = pool(&state)?;
    let anchor = project_repository(db, project).await?;
    let (selection, scope) =
        authorized_snapshot(db, project, anchor, Some(scan), &identity).await?;
    let selection = selection.ok_or_else(ApiError::not_found)?;
    let report = snapshots::snapshot_report(db, project, &selection, repository)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    crate::space_admission::read_response(scope, Json(report).into_response())
}

async fn authorized_snapshot(
    db: &PgPool,
    project: Uuid,
    anchor: Uuid,
    scan: Option<Uuid>,
    identity: &VerifiedRequestIdentity,
) -> Result<(Option<snapshots::SnapshotSelection>, ConfirmedSpaceRead), ApiError> {
    let (_, scope) = repository_read(db, anchor, identity, false).await?;
    let selection = snapshots::select(db, project, scan)
        .await
        .map_err(ApiError::internal)?;
    let scope = match &selection {
        Some(snapshot) => snapshot_access(db, anchor, identity, scope, &snapshot.inputs).await?,
        None if scan.is_some() => return Err(ApiError::not_found()),
        None => scope,
    };
    Ok((selection, scope))
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/reports/architecture/scans/{scan_id}", tag="reports",
    params(("project_id"=Uuid, Path), ("scan_id"=Uuid, Path)),
    responses((status=200, body=snapshots::ScanProgress), (status=403), (status=404)))]
pub(crate) async fn scan_progress(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((project, scan)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    human(&identity)?;
    let db = pool(&state)?;
    let anchor = project_repository(db, project).await?;
    let (_, scope) = repository_read(db, anchor, &identity, false).await?;
    let (progress, inputs) = snapshots::progress(db, project, scan)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let scope = snapshot_access(db, anchor, &identity, scope, &inputs).await?;
    crate::space_admission::read_response(scope, Json(progress).into_response())
}
