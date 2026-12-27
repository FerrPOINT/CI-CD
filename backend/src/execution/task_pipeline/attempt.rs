//! Embedded and Kubernetes runners share one task attempt and preparation lifecycle.

use super::{TaskPipelineError, authorize_saved, receipt};
use crate::{
    config::{SdlcWorkspaceConfig, SecretsConfig},
    delegated_credentials::custody,
    git_host::GitDeadline,
    runner::RuntimeRunnerConfig,
    runner_workspace::{OwnedWorkspace, preparation},
    store::sdlc_workspace as ledger,
};
use cicd_app::workspace_receipt::{matches_original_request, request_hash};
use cicd_domain::sdlc_workspace::{
    WorkspaceOperationBlocker, WorkspaceOperationReceipt, WorkspaceOperationRequest,
    WorkspaceOperationStatus,
};
use sqlx::PgPool;
use std::{path::Path, time::Instant};
use time::OffsetDateTime;
use uuid::Uuid;

/// Read the persistent submission claim before choosing an execution path.
pub(crate) async fn already_submitted(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<bool, TaskPipelineError> {
    let mut conn = pool.acquire().await?;
    ledger::task_attempt_submitted(&mut conn, pipeline, attempt)
        .await
        .map_err(TaskPipelineError::from)
}

pub(crate) enum Spawn {
    NotTaskPipeline,
    Permit(Option<Instant>),
    Held,
}

pub(crate) async fn before_spawn(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
) -> Result<Spawn, TaskPipelineError> {
    let mut tx = pool.begin().await?;
    let Some(record) = ledger::find_task_pipeline(&mut tx, pipeline, true).await? else {
        return Ok(Spawn::NotTaskPipeline);
    };
    if ledger::task_attempt_submitted(&mut tx, pipeline, attempt).await? {
        return Ok(Spawn::Held);
    }
    let until = authorize_saved(&mut tx, config, &record, secrets).await?;
    if !ledger::claim_task_submission(&mut tx, pipeline, attempt).await? {
        return Ok(Spawn::Held);
    }
    tx.commit().await?;
    Ok(Spawn::Permit(until))
}

/// Confirm the saved task authority before publishing outputs.
pub(crate) async fn publication_clock(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &RuntimeRunnerConfig,
    owner_clock: Option<GitDeadline>,
) -> Result<Option<GitDeadline>, TaskPipelineError> {
    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    let mut tx = pool.begin().await?;
    let Some(record) = ledger::find_task_pipeline(&mut tx, pipeline, false).await? else {
        return Ok(owner_clock);
    };
    if record.delegated_credential.is_none() && !crate::central_auth::application_policy_required()?
    {
        return Ok(owner_clock);
    }
    if !ledger::task_attempt_submitted(&mut tx, pipeline, attempt).await? {
        return Err(TaskPipelineError::Conflict(
            "Original task submission is not confirmed",
        ));
    }
    let until = authorize_saved(&mut tx, &config.sdlc_workspace, &record, &config.secrets).await?;
    tx.commit().await?;
    if until.is_some_and(|until| Instant::now() >= until) {
        return Err(TaskPipelineError::Conflict(
            "Task authority expired before publication",
        ));
    }
    Ok(until.map(GitDeadline::native).transpose()?)
}

/// Verify an already submitted task attempt without claiming or replaying it.
pub(crate) async fn verify_submitted_attempt(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
) -> Result<Option<Instant>, TaskPipelineError> {
    let mut tx = pool.begin().await?;
    let record = ledger::find_task_pipeline(&mut tx, pipeline, false)
        .await?
        .ok_or_else(|| TaskPipelineError::Conflict("Task pipeline отсутствует"))?;
    if !ledger::task_attempt_submitted(&mut tx, pipeline, attempt).await? {
        return Err(TaskPipelineError::Conflict(
            "Исходная task submission не подтверждена",
        ));
    }
    let until = authorize_saved(&mut tx, config, &record, secrets).await?;
    tx.commit().await?;
    Ok(until)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare(
    pool: &PgPool,
    pipeline: Uuid,
    job: Uuid,
    lease: Uuid,
    attempt: Uuid,
    generation: i64,
    config: &RuntimeRunnerConfig,
    root: &Path,
) -> Result<Option<OwnedWorkspace>, TaskPipelineError> {
    let mut tx = pool.begin().await?;
    let Some(record) = ledger::find_task_pipeline(&mut tx, pipeline, true).await? else {
        return Ok(None);
    };
    let until = authorize_saved(&mut tx, &config.sdlc_workspace, &record, &config.secrets).await?;
    if job != record.preparation_job_id {
        return Ok(None);
    }
    let original = record.preparation_request.as_ref().map(|r| &r.0);
    let fresh = original.is_none();
    let request = match original {
        Some(request) => {
            let expected = record
                .intent
                .request(lease, attempt, generation, request.workspace_id.clone())
                .map_err(TaskPipelineError::Conflict)?;
            if *request != expected {
                return Err(TaskPipelineError::Conflict(
                    "Исходная preparation attempt неизменна",
                ));
            }
            request.clone()
        }
        None => record
            .intent
            .request(
                lease,
                attempt,
                generation,
                format!("attempt-{attempt}-{generation}-{}", Uuid::new_v4().simple()),
            )
            .map_err(TaskPipelineError::Conflict)?,
    };
    let workspace_id = request.workspace_id.clone();
    verify_lease(&mut tx, record.project_id, job, &request).await?;
    if fresh && !ledger::claim_task_preparation(&mut tx, pipeline, &request).await? {
        return Err(TaskPipelineError::Conflict("Preparation уже начата"));
    }
    tx.commit().await?;
    let storage = crate::repository_catalog::local_storage_for_project(pool, record.project_id)
        .await?
        .ok_or_else(|| TaskPipelineError::Conflict("Hosted repository недоступен"))?;
    let source = preparation::PreparationSource {
        project_id: record.project_id,
        repository_id: request.repository_id,
        repository: config.git_root.join(format!("{storage}.git")),
        source_commit: request.source_commit.clone(),
    };
    let result = if fresh {
        preparation::prepare_with_deadline(root, &source, &request, until).await
    } else {
        preparation::readback(root, &source, &request).await
    };
    result.map_err(|_| {
        TaskPipelineError::Conflict("Preparation удержана; требуется original readback")
    })?;
    let mut tx = pool.begin().await?;
    let until = authorize_saved(&mut tx, &config.sdlc_workspace, &record, &config.secrets).await?;
    verify_lease(&mut tx, record.project_id, job, &request).await?;
    if let Some(receipt) = receipt::find_owned(&mut tx, &record).await? {
        if !matches_original_request(&receipt, Some(&request))
            .map_err(|_| TaskPipelineError::Conflict("Task intent невалиден"))?
        {
            return Err(TaskPipelineError::Conflict("Original receipt не совпадает"));
        }
    } else {
        let receipt = WorkspaceOperationReceipt {
            schema: "forge/workspace-operation-receipt/v1".into(),
            operation_id: Uuid::new_v4(),
            project_id: record.project_id,
            request_hash: request_hash(&request)
                .map_err(|_| TaskPipelineError::Conflict("Task intent невалиден"))?,
            request,
            recorded_at: OffsetDateTime::now_utc(),
            status: WorkspaceOperationStatus::Blocked,
            blockers: vec![
                WorkspaceOperationBlocker::TrackerAdmissionUnavailable,
                WorkspaceOperationBlocker::TrackerWorkspaceBindingUnavailable,
            ],
            physical_source_observed: true,
            dispatch_allowed: false,
        };
        if record.delegated_credential.is_some() {
            let stored = custody::original(&record)?;
            ledger::append_delegated_receipt(
                &mut tx,
                stored.subject,
                &stored.context_hash,
                &receipt,
            )
            .await?;
        } else {
            ledger::append_receipt(
                &mut tx,
                record
                    .service_account_id
                    .ok_or(TaskPipelineError::Forbidden)?,
                &receipt,
            )
            .await?;
        }
    }
    if until.is_some_and(|until| Instant::now() >= until) {
        return Err(TaskPipelineError::Conflict("Lease истёк до receipt"));
    }
    ledger::acknowledge_embedded_preparation(&mut tx, lease).await?;
    tx.commit().await?;
    OwnedWorkspace::reopen(root, &workspace_id)
        .map(Some)
        .map_err(|_| TaskPipelineError::Conflict("Owned workspace недоступен"))
}

async fn verify_lease(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    job: Uuid,
    request: &WorkspaceOperationRequest,
) -> Result<(), TaskPipelineError> {
    let observed = ledger::lease_observation(conn, project, request.lease_id, true)
        .await?
        .ok_or_else(|| TaskPipelineError::Conflict("Lease отсутствует"))?;
    if observed.expired
        || observed.status != "active"
        || observed.attempt_id != request.attempt_id
        || observed.generation != request.workspace_generation
        || observed.current_generation != request.workspace_generation
        || observed.source_commit.as_deref() != Some(&request.source_commit)
    {
        return Err(TaskPipelineError::Conflict("Source lease изменён"));
    }
    let valid = ledger::embedded_lease_matches(conn, project, job, request).await?;
    if !valid {
        return Err(TaskPipelineError::Conflict(
            "Текущий embedded lease не совпадает",
        ));
    }
    Ok(())
}
