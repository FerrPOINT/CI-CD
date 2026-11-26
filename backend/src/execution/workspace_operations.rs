//! Original workspace receipts and readback for Forge machine credentials.
use crate::{
    api::ApiError,
    candidate_evidence,
    config::{RuntimeConfig, SdlcWorkspaceConfig},
    store::sdlc_workspace as ledger,
};
use chrono::Utc;
use cicd_app::auth::AccessClaims;
use cicd_domain::sdlc_workspace::*;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use std::{path::Path, time::Duration};
use uuid::Uuid;

use super::task_pipeline::authorize_machine;

pub(crate) fn verify_lookup(
    receipt: &WorkspaceOperationReceipt,
    expected: &WorkspaceOperationLookup,
) -> Result<(), ApiError> {
    let b = &receipt.request.binding;
    if expected.request_hash != receipt.request_hash
        || expected.task_id != b.task_id
        || expected.root_task_id != b.root_task_id
        || expected.assignment_id != b.assignment_id
        || expected.execution_id != b.execution_id
        || expected.fencing_token != b.fencing_token
    {
        return Err(ApiError::conflict(
            "original operation binding or hash mismatch",
        ));
    }
    Ok(())
}

fn source_lease_matches(
    request: &WorkspaceOperationRequest,
    lease: &ledger::LeaseObservation,
) -> bool {
    // DevOps observes a retained completed build; it does not claim that job or gain write access.
    let completed_read = request.role == WorkspaceRole::Devops
        && request.access == WorkspaceAccess::ReadOnly
        && lease.status == "completed"
        && lease.completion_received;
    lease_matches_request(request, lease)
        && (completed_read || (lease.status == "active" && !lease.expired))
}

fn lease_matches_request(
    request: &WorkspaceOperationRequest,
    lease: &ledger::LeaseObservation,
) -> bool {
    lease.attempt_id == request.attempt_id
        && lease.generation == request.workspace_generation
        && lease.current_generation == request.workspace_generation
        && lease.acknowledged
        && lease.source_commit.as_deref() == Some(&request.source_commit)
}

fn needs_reconciliation(
    request: &WorkspaceOperationRequest,
    lease: Option<&ledger::LeaseObservation>,
) -> bool {
    lease.is_none_or(|lease| {
        !lease_matches_request(request, lease)
            || (lease.expired || lease.status != "active") && !lease.completion_received
    })
}

pub(crate) async fn prepare(
    pool: Option<&PgPool>,
    config: &SdlcWorkspaceConfig,
    git_root: &Path,
    claims: &AccessClaims,
    project: Uuid,
    request: WorkspaceOperationRequest,
) -> Result<WorkspaceOperationReceipt, ApiError> {
    request.validate().map_err(ApiError::bad_request)?;
    let hash = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&request)
                .map_err(|e| ApiError::internal(sqlx::Error::Encode(Box::new(e))))?
        )
    );
    let mut tx = pool
        .ok_or_else(ApiError::unavailable)?
        .begin()
        .await
        .map_err(ApiError::internal)?;
    authorize_machine(&mut tx, config, claims, project, "api:write").await?;
    // Serializes original-key inserts within one owner project. No job is queued or claimed.
    let exists = ledger::lock_operation_project(&mut tx, project)
        .await
        .map_err(ApiError::internal)?;
    if exists.is_none() {
        return Err(ApiError::not_found_named("project"));
    }
    if let Some(receipt) =
        ledger::find_receipt(&mut tx, project, claims.sub, &request.operation_key)
            .await
            .map_err(ApiError::internal)?
    {
        if receipt.request != request || receipt.request_hash != hash {
            return Err(ApiError::conflict(
                "operation key already has different immutable input",
            ));
        }
        tx.commit().await.map_err(ApiError::internal)?;
        return Ok(receipt);
    }
    let claimed_key = ledger::operation_key_taken(&mut tx, project, &request.operation_key)
        .await
        .map_err(ApiError::internal)?;
    if claimed_key {
        return Err(ApiError::conflict(
            "operation key belongs to another owner subject",
        ));
    }
    let lease = ledger::lease_observation(&mut tx, project, request.lease_id, true)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("lease does not belong to this project"))?;
    if !source_lease_matches(&request, &lease) {
        return Err(ApiError::conflict(
            "stale lease, generation, attempt or source pin",
        ));
    }
    let repository = ledger::lock_repository_name(&mut tx, request.repository_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("unknown pinned repository"))?;
    let repository =
        crate::git_host::validate_repo_name(&repository).map_err(ApiError::bad_request)?;
    let linked =
        cicd_infra::projects::belongs_to_repository(&mut *tx, project, request.repository_id)
            .await
            .map_err(ApiError::internal)?;
    if !linked {
        return Err(ApiError::conflict(
            "repository is not linked to owner project",
        ));
    }
    let mut blockers = vec![
        WorkspaceOperationBlocker::TrackerAdmissionUnavailable,
        WorkspaceOperationBlocker::TrackerWorkspaceBindingUnavailable,
    ];
    let mut observed = false;
    if let Some(root) = &config.observation_root {
        let owned = crate::runner_workspace::OwnedWorkspace::reopen(root, &request.workspace_id)
            .map_err(|_| {
                ApiError::conflict("owned physical workspace unavailable or mismatched")
            })?;
        owned
            .verify_identity(
                request.attempt_id,
                request.lease_id,
                request.workspace_generation,
            )
            .map_err(|_| ApiError::conflict("physical workspace identity mismatch"))?;
        let source = git_root.join(format!("{repository}.git"));
        tokio::time::timeout(
            Duration::from_secs(3),
            owned.observe_pinned_source(&source, &request.source_commit),
        )
        .await
        .map_err(|_| {
            ApiError::service_unavailable("bounded physical source observation timed out")
        })?
        .map_err(|error| {
            if error.is::<crate::runner_workspace::SourceObservationTimeout>() {
                ApiError::service_unavailable("bounded physical source observation timed out")
            } else {
                ApiError::conflict("physical repository/source pin or clean state mismatch")
            }
        })?;
        observed = true;
    } else {
        blockers.push(WorkspaceOperationBlocker::PhysicalWorkspaceObservationUnavailable);
    }
    let fresh = ledger::lease_observation(&mut tx, project, request.lease_id, false)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("lease unavailable"))?;
    if !source_lease_matches(&request, &fresh) {
        return Err(ApiError::conflict(
            "lease expired or superseded during observation",
        ));
    }
    // Tracker reservation is preparation only. It cannot authorize this binding or an effect.
    let receipt = WorkspaceOperationReceipt {
        schema: "forge/workspace-operation-receipt/v1".into(),
        operation_id: Uuid::new_v4(),
        project_id: project,
        request_hash: hash,
        request,
        recorded_at: Utc::now(),
        status: WorkspaceOperationStatus::Blocked,
        blockers,
        physical_source_observed: observed,
        dispatch_allowed: false,
    };
    ledger::append_receipt(&mut tx, claims.sub, &receipt)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(receipt)
}

async fn authorized_receipt(
    connection: &mut PgConnection,
    config: &SdlcWorkspaceConfig,
    claims: &AccessClaims,
    project: Uuid,
    key: &str,
    expected: &WorkspaceOperationLookup,
) -> Result<WorkspaceOperationReceipt, ApiError> {
    authorize_machine(connection, config, claims, project, "api:read").await?;
    let receipt = ledger::find_receipt(connection, project, claims.sub, key)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found_named("workspace operation"))?;
    verify_lookup(&receipt, expected)?;
    Ok(receipt)
}

pub(crate) async fn read_workspace(
    pool: &PgPool,
    config: &SdlcWorkspaceConfig,
    claims: &AccessClaims,
    project: Uuid,
    key: &str,
    expected: &WorkspaceOperationLookup,
) -> Result<WorkspaceOperationReadback, ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let receipt = authorized_receipt(&mut tx, config, claims, project, key, expected).await?;
    let result = observe_receipt(&mut tx, receipt).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(result)
}

pub(crate) async fn observe_receipt(
    connection: &mut PgConnection,
    receipt: WorkspaceOperationReceipt,
) -> Result<WorkspaceOperationReadback, ApiError> {
    let observation = ledger::lease_observation(
        connection,
        receipt.project_id,
        receipt.request.lease_id,
        false,
    )
    .await
    .map_err(ApiError::internal)?;
    let current_generation = observation.as_ref().map(|l| l.current_generation);
    let expired = observation.as_ref().is_none_or(|l| l.expired);
    let reconciliation_needed = needs_reconciliation(&receipt.request, observation.as_ref());
    Ok(WorkspaceOperationReadback {
        receipt,
        lease_status: observation.as_ref().map(|l| l.status.clone()),
        lease_expires_at: observation.map(|l| l.expires_at),
        expired,
        current_generation,
        reconciliation_needed,
    })
}

pub(crate) async fn read_candidate(
    pool: &PgPool,
    config: &RuntimeConfig,
    git_root: &Path,
    claims: &AccessClaims,
    project: Uuid,
    key: &str,
    expected: &WorkspaceOperationLookup,
) -> Result<CandidateEvidenceReadback, ApiError> {
    let mut tx = ledger::begin_candidate_snapshot(pool)
        .await
        .map_err(ApiError::internal)?;
    let receipt = authorized_receipt(
        &mut tx,
        &config.sdlc_workspace,
        claims,
        project,
        key,
        expected,
    )
    .await?;
    let result =
        candidate_evidence::observe(git_root, &config.artifacts.root, &mut tx, receipt).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_readback_requires_receipt_for_expired_lease_and_rejects_superseded_generation() {
        let source_commit = "a".repeat(40);
        let attempt = Uuid::new_v4();
        let request = WorkspaceOperationRequest {
            contract_version: 1,
            operation_key: "original".into(),
            binding: WorkspaceTaskBinding {
                tracker_instance_id: Uuid::new_v4().to_string(),
                tracker_project_id: Uuid::new_v4(),
                task_id: Uuid::new_v4(),
                root_task_id: Uuid::new_v4(),
                assignment_id: Uuid::new_v4(),
                execution_id: Uuid::new_v4(),
                routing_snapshot_id: Uuid::new_v4(),
                requirement_revision: 1,
                fencing_token: 1,
                assignment_hash: "b".repeat(64),
                workflow_task_ref: "review".into(),
            },
            repository_id: Uuid::new_v4(),
            source_commit: source_commit.clone(),
            lease_id: Uuid::new_v4(),
            attempt_id: attempt,
            workspace_generation: 1,
            workspace_id: format!("attempt-{attempt}-1-{}", Uuid::new_v4().simple()),
            role: WorkspaceRole::Devops,
            access: WorkspaceAccess::ReadOnly,
        };
        let mut lease = ledger::LeaseObservation {
            attempt_id: attempt,
            generation: 1,
            current_generation: 1,
            status: "active".into(),
            expires_at: Utc::now(),
            expired: false,
            acknowledged: true,
            completion_received: false,
            source_commit: Some(source_commit),
        };
        assert!(!needs_reconciliation(&request, Some(&lease)));
        assert!(source_lease_matches(&request, &lease));
        assert!(needs_reconciliation(&request, None));
        lease.expired = true;
        lease.status = "completed".into();
        assert!(needs_reconciliation(&request, Some(&lease)));
        assert!(!source_lease_matches(&request, &lease));
        lease.completion_received = true;
        assert!(!needs_reconciliation(&request, Some(&lease)));
        assert!(source_lease_matches(&request, &lease));
        lease.current_generation = 2;
        assert!(needs_reconciliation(&request, Some(&lease)));
        assert!(!source_lease_matches(&request, &lease));
    }
}
