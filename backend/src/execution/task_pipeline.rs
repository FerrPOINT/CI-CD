//! Admission, preparation, and submission custody for an SDLC task pipeline.

use crate::{
    api::ApiError,
    config::{RuntimeConfig, SdlcWorkspaceConfig, SecretsConfig},
    delegated_credentials::{CredentialError, Identity, StoredCredential, TaskCredentialContext},
    development_workspaces::tracker::TrackerReadError,
    runner_workspace::{OwnedWorkspace, preparation},
    space_admission::CatalogError,
    store::sdlc_workspace as ledger,
    task_delivery::tracker::LifecycleReadError,
    task_owner::TaskOwnerError,
};
use chrono::Utc;
use cicd_app::auth::AccessClaims;
use cicd_app::workspace_receipt::{
    WorkspaceOperationError, matches_original_request, request_hash,
};
use cicd_domain::sdlc_workspace::{
    TaskWorkspaceIntent, WorkspaceOperationBlocker, WorkspaceOperationReceipt,
    WorkspaceOperationRequest, WorkspaceOperationStatus, WorkspaceRole,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{path::Path as FsPath, time::Instant};
use uuid::Uuid;

pub(crate) async fn authorize_machine(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    claims: &AccessClaims,
    project: Uuid,
    scope: &str,
) -> Result<(), WorkspaceOperationError> {
    let subject = config
        .operation_subject
        .ok_or(WorkspaceOperationError::UnconfiguredOwner)?;
    if claims.sub != subject
        || claims.role != "service_account"
        || claims.service_account_name.is_none()
        || claims.token_project_id != Some(project)
        || claims.sid.is_some()
    {
        return Err(WorkspaceOperationError::Forbidden);
    }
    // Re-read and lock credential state in the operation transaction; no human/admin fallback.
    let valid = ledger::lock_machine_token(conn, claims.token_id, subject, project, scope).await?;
    if valid.is_none() {
        return Err(WorkspaceOperationError::Forbidden);
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum AdmissionError {
    #[error("Task pipeline admission denied")]
    Forbidden,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    Unavailable(&'static str),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Tracker(#[from] TrackerReadError),
    #[error(transparent)]
    Lifecycle(#[from] LifecycleReadError),
    #[error(transparent)]
    Owner(#[from] TaskOwnerError),
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error(transparent)]
    Operation(#[from] WorkspaceOperationError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(crate) async fn task_project_matches(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    project: Uuid,
    intent: &TaskWorkspaceIntent,
) -> Result<bool, AdmissionError> {
    let repository = ledger::matching_repository_on(conn, project, intent.repository_id)
        .await?;
    let Some(repository) = repository else {
        return Ok(false);
    };
    let space = crate::development_workspaces::workspace_space(conn, repository).await?;
    let binding = &intent.binding;
    let tracker =
        Uuid::parse_str(&binding.tracker_instance_id).map_err(|_| AdmissionError::Forbidden)?;
    let (task, _) = crate::development_workspaces::tracker::read_task(
        &config.tracker_owner,
        &space,
        tracker,
        binding.tracker_project_id,
        &binding.task_id.to_string(),
    )
    .await?;
    Ok(task == binding.task_id)
}

pub(crate) struct Submission {
    pub subject: Uuid,
    pub token: Option<Uuid>,
    pub delegated: Option<StoredCredential>,
    pub intent: TaskWorkspaceIntent,
    pub config: SdlcWorkspaceConfig,
    pub secrets: SecretsConfig,
}

fn canonical(value: Value) -> Value {
    match value {
        Value::Object(v) => Value::Object(
            v.into_iter()
                .map(|(k, v)| (k, canonical(v)))
                .collect::<std::collections::BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Value::Array(v) => Value::Array(v.into_iter().map(canonical).collect()),
        v => v,
    }
}

pub(crate) fn current(value: &Value, intent: &TaskWorkspaceIntent) -> anyhow::Result<()> {
    use anyhow::ensure;
    intent.validate().map_err(anyhow::Error::msg)?;
    let b = &intent.binding;
    let task = &value["receipt"]["task"];
    let assignment = &value["receipt"]["assignment"];
    let lease = &value["receipt"]["lease"];
    let routing = &task["routing"];
    let native = &value["receipt"]["binding"];
    let (role, stage) = match intent.role {
        WorkspaceRole::Analyst => ("analyst", "Analysis"),
        WorkspaceRole::Architect => ("architect", "Architecture"),
        WorkspaceRole::Developer => (
            "developer",
            task["stage"]
                .as_str()
                .filter(|s| matches!(*s, "Development" | "Rework"))
                .unwrap_or(""),
        ),
        WorkspaceRole::Reviewer => ("reviewer", "Review"),
        WorkspaceRole::Tester => ("tester", "Testing"),
        WorkspaceRole::Devops => ("devops", "Deployment"),
    };
    ensure!(
        !stage.is_empty()
            && value["runtime_state"] == "running"
            && task["runtime"] == "running"
            && task["task_id"] == json!(b.task_id)
            && task["stage"] == stage
            && task["status"] == "InProgress"
            && task.get("waiting_reason") == Some(&Value::Null)
            && task["owner_subject"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            && task["owner_subject"] == assignment["owner_subject"]
            && task["cycle"].as_u64().is_some_and(|n| n <= 3),
        "task held or changed"
    );
    ensure!(
        assignment["task_id"] == json!(b.task_id)
            && assignment["assignment_id"] == json!(b.assignment_id)
            && assignment["execution_id"] == json!(b.execution_id)
            && assignment["execution"]["key"] == b.workflow_task_ref
            && assignment["agent_id"] == json!(intent.agent_id)
            && assignment["lease_id"] == json!(intent.tracker_lease_id)
            && assignment["role"] == role
            && assignment["stage"] == stage
            && assignment["cycle"] == task["cycle"]
            && assignment["attempt"].as_u64().is_some_and(|n| n > 0)
            && assignment["fencing_token"] == b.fencing_token
            && assignment["assignment_hash"] == b.assignment_hash
            && assignment["routing"] == *routing,
        "assignment changed"
    );
    let mut body = assignment.clone();
    body.as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("assignment absent"))?
        .remove("assignment_hash");
    ensure!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&canonical(body))?)
        ) == b.assignment_hash,
        "assignment hash mismatch"
    );
    ensure!(
        routing["tracker_instance_id"] == b.tracker_instance_id
            && routing["project_id"] == json!(b.tracker_project_id)
            && routing["task_id"] == json!(b.task_id)
            && routing["root_task_id"] == json!(b.root_task_id)
            && routing["snapshot_id"] == json!(b.routing_snapshot_id)
            && routing["requirement_revision"] == b.requirement_revision
            && routing["policy"]["tracker_instance_id"] == b.tracker_instance_id
            && routing["policy"]["project_id"] == json!(b.tracker_project_id)
            && routing["policy"]["routes"][role]["agent_id"] == json!(intent.agent_id),
        "routing changed"
    );
    ensure!(
        lease["lease_id"] == json!(intent.tracker_lease_id)
            && lease["version"]
                .as_i64()
                .is_some_and(|n| (intent.expected_lease_version..=9007199254740991).contains(&n))
            && lease["holder_subject"] == intent.holder_subject
            && lease["holder_subject"] != task["owner_subject"]
            && native["machine_subject"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            && native["machine_subject"] != lease["holder_subject"]
            && native["machine_subject"] != task["owner_subject"]
            && ["run_id", "chat_id"].iter().all(|key| native[*key]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .is_some_and(|id| !id.is_nil())),
        "lease or native binding changed"
    );
    Ok(())
}

pub(crate) async fn tracker_bound(
    config: &SdlcWorkspaceConfig,
    intent: &TaskWorkspaceIntent,
    context: Option<&TaskCredentialContext>,
) -> Result<Option<Instant>, AdmissionError> {
    let value = crate::task_delivery::tracker::read_lifecycle(config, intent.binding.task_id).await?;
    if context.is_some_and(|context| !context.native_matches(&value)) {
        return Err(AdmissionError::Conflict("Original native task run changed"));
    }
    current(&value, intent)
        .map_err(|_| AdmissionError::Conflict("Текущее назначение Tracker не совпадает"))?;
    crate::task_owner::intersect(
        value["receipt"]["task"]["owner_subject"]
            .as_str()
            .ok_or(AdmissionError::Forbidden)?,
        None,
    )
    .await
    .map_err(AdmissionError::from)
}

pub(crate) async fn authorize_saved(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    record: &ledger::TaskPipelineJournal,
    secrets: &SecretsConfig,
) -> Result<Option<Instant>, ApiError> {
    if record.delegated_credential.is_some() {
        if record.service_account_id.is_some() || record.api_token_id.is_some() {
            return Err(ApiError::forbidden());
        }
        let stored = crate::delegated_credentials::custody::current(conn, record).await?;
        return authorize_child(
            conn,
            config,
            secrets,
            record.project_id,
            &record.intent,
            &stored,
        )
        .await
        .map_err(Into::into);
    }
    authorize_keys(
        conn,
        config,
        record.service_account_id.ok_or_else(ApiError::forbidden)?,
        record.api_token_id.ok_or_else(ApiError::forbidden)?,
        record.project_id,
        &record.intent,
    )
    .await?;
    tracker_bound(config, &record.intent, None)
        .await
        .map_err(Into::into)
}

async fn authorize_child(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
    project: Uuid,
    intent: &TaskWorkspaceIntent,
    stored: &StoredCredential,
) -> Result<Option<Instant>, AdmissionError> {
    let child_until = stored.verify(config, secrets, project, intent).await?;
    if !task_project_matches(conn, config, project, intent).await? {
        return Err(AdmissionError::Conflict(
            "Task project/repository mapping changed",
        ));
    }
    bound_child_authority(
        child_until,
        tracker_bound(config, intent, Some(&stored.context)),
    )
    .await
    .map(Some)
}

async fn bound_child_authority<F>(child_until: Instant, tracker: F) -> Result<Instant, AdmissionError>
where
    F: std::future::Future<Output = Result<Option<Instant>, AdmissionError>>,
{
    if Instant::now() >= child_until {
        return Err(AdmissionError::Forbidden);
    }
    let until = tracker
        .await?
        .map_or(child_until, |owner_until| child_until.min(owner_until));
    if Instant::now() >= until {
        return Err(AdmissionError::Forbidden);
    }
    Ok(until)
}

pub(crate) async fn admit_delegated(
    db: &PgPool,
    config: &RuntimeConfig,
    identity: &Identity,
    project: Uuid,
    intent: TaskWorkspaceIntent,
    context: TaskCredentialContext,
) -> Result<Submission, AdmissionError> {
    if !config.runner.embedded_enabled {
        return Err(AdmissionError::Unavailable(
            "Task preparation requires embedded runner",
        ));
    }
    identity.bind(&context, project, &intent)?;
    let stored = identity.store(context, &config.secrets)?;
    let mut tx = db.begin().await?;
    authorize_child(
        &mut tx,
        &config.sdlc_workspace,
        &config.secrets,
        project,
        &intent,
        &stored,
    )
    .await?;
    tx.commit().await?;
    Ok(Submission {
        subject: identity.subject,
        token: None,
        delegated: Some(stored),
        intent,
        config: config.sdlc_workspace.clone(),
        secrets: config.secrets.clone(),
    })
}

async fn authorize_keys(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    subject: Uuid,
    token: Uuid,
    project: Uuid,
    intent: &TaskWorkspaceIntent,
) -> Result<(), AdmissionError> {
    if config.operation_subject != Some(subject) {
        return Err(AdmissionError::Forbidden);
    }
    let valid = ledger::lock_machine_token(conn, Some(token), subject, project, "api:write")
        .await?;
    if valid.is_none() {
        return Err(AdmissionError::Forbidden);
    }
    if !task_project_matches(conn, config, project, intent).await? {
        return Err(AdmissionError::Conflict(
            "Task project/repository mapping изменён",
        ));
    }
    Ok(())
}

pub(crate) async fn admit(
    db: &PgPool,
    config: &RuntimeConfig,
    claims: &AccessClaims,
    project: Uuid,
    intent: TaskWorkspaceIntent,
) -> Result<Submission, AdmissionError> {
    intent.validate().map_err(AdmissionError::Invalid)?;
    if !config.runner.embedded_enabled {
        return Err(AdmissionError::Unavailable(
            "Task preparation требует embedded runner",
        ));
    }
    let mut tx = db.begin().await?;
    authorize_machine(
        &mut tx,
        &config.sdlc_workspace,
        claims,
        project,
        "api:write",
    )
    .await?;
    if !task_project_matches(&mut tx, &config.sdlc_workspace, project, &intent).await? {
        return Err(AdmissionError::Conflict(
            "Task project/repository mapping не совпадает",
        ));
    }
    tx.commit().await?;
    Ok(Submission {
        subject: claims.sub,
        token: Some(claims.token_id.ok_or(AdmissionError::Forbidden)?),
        delegated: None,
        intent,
        config: config.sdlc_workspace.clone(),
        secrets: config.secrets.clone(),
    })
}

pub(crate) async fn verify_submission(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    submission: &Submission,
) -> Result<Option<Instant>, AdmissionError> {
    if let Some(stored) = &submission.delegated {
        if submission.token.is_some() || stored.subject != submission.subject {
            return Err(AdmissionError::Forbidden);
        }
        return authorize_child(
            conn,
            &submission.config,
            &submission.secrets,
            project,
            &submission.intent,
            stored,
        )
        .await;
    }
    authorize_keys(
        conn,
        &submission.config,
        submission.subject,
        submission.token.ok_or(AdmissionError::Forbidden)?,
        project,
        &submission.intent,
    )
    .await?;
    tracker_bound(&submission.config, &submission.intent, None).await
}

/// Rechecked just before actual job spawn; never returns a permit for legacy input.
pub(crate) async fn already_submitted(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<bool, ApiError> {
    let mut conn = pool.acquire().await.map_err(ApiError::internal)?;
    ledger::task_attempt_submitted(&mut conn, pipeline, attempt)
        .await
        .map_err(ApiError::internal)
}

pub(crate) enum Spawn {
    Legacy,
    Permit(Option<Instant>),
    Held,
}

pub(crate) async fn before_spawn(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
) -> Result<Spawn, ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let Some(record) = ledger::find_task_pipeline(&mut tx, pipeline, true)
        .await
        .map_err(ApiError::internal)?
    else {
        return Ok(Spawn::Legacy);
    };
    if ledger::task_attempt_submitted(&mut tx, pipeline, attempt)
        .await
        .map_err(ApiError::internal)?
    {
        return Ok(Spawn::Held);
    }
    let until = authorize_saved(&mut tx, config, &record, secrets).await?;
    if !ledger::claim_task_submission(&mut tx, pipeline, attempt)
        .await
        .map_err(ApiError::internal)?
    {
        return Ok(Spawn::Held);
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Spawn::Permit(until))
}

/// Reauthorize central child at ordinary publication boundaries; local SAT behavior is unchanged.
pub(crate) async fn before_delegated_effect(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &crate::runner::RuntimeRunnerConfig,
) -> Result<Option<crate::git_host::GitDeadline>, ApiError> {
    let owner_clock = crate::pipeline_authority::confirm(
        &mut *pool.acquire().await.map_err(ApiError::internal)?,
        pipeline,
        attempt,
    )
    .await?;
    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let Some(record) = ledger::find_task_pipeline(&mut tx, pipeline, false)
        .await
        .map_err(ApiError::internal)?
    else {
        return Ok(owner_clock);
    };
    if record.delegated_credential.is_none() && !crate::central_auth::application_policy_required()?
    {
        return Ok(owner_clock);
    }
    if !ledger::task_attempt_submitted(&mut tx, pipeline, attempt)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict(
            "Original task submission is not confirmed",
        ));
    }
    let until = authorize_saved(&mut tx, &config.sdlc_workspace, &record, &config.secrets).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    if until.is_some_and(|until| Instant::now() >= until) {
        return Err(ApiError::conflict(
            "Task authority expired before publication",
        ));
    }
    Ok(until
        .map(crate::git_host::GitDeadline::native)
        .transpose()?)
}

/// Verify an already submitted task attempt without claiming or replaying it.
pub(crate) async fn verify_submitted_attempt(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
) -> Result<Option<Instant>, ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let record = ledger::find_task_pipeline(&mut tx, pipeline, false)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("Task pipeline отсутствует"))?;
    if !ledger::task_attempt_submitted(&mut tx, pipeline, attempt)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict(
            "Исходная task submission не подтверждена",
        ));
    }
    let until = authorize_saved(&mut tx, config, &record, secrets).await?;
    tx.commit().await.map_err(ApiError::internal)?;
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
    config: &crate::runner::RuntimeRunnerConfig,
    root: &FsPath,
) -> Result<Option<OwnedWorkspace>, ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let Some(record) = ledger::find_task_pipeline(&mut tx, pipeline, true)
        .await
        .map_err(ApiError::internal)?
    else {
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
                .map_err(ApiError::conflict)?;
            if *request != expected {
                return Err(ApiError::conflict("Исходная preparation attempt неизменна"));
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
            .map_err(ApiError::conflict)?,
    };
    let workspace_id = request.workspace_id.clone();
    verify_lease(&mut tx, record.project_id, job, &request).await?;
    if fresh
        && !ledger::claim_task_preparation(&mut tx, pipeline, &request)
            .await
            .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict("Preparation уже начата"));
    }
    tx.commit().await.map_err(ApiError::internal)?;
    let storage = crate::repository_catalog::local_storage_for_project(pool, record.project_id)
        .await?
        .ok_or_else(|| ApiError::conflict("Hosted repository недоступен"))?;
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
    result.map_err(|_| ApiError::conflict("Preparation удержана; требуется original readback"))?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let until = authorize_saved(&mut tx, &config.sdlc_workspace, &record, &config.secrets).await?;
    verify_lease(&mut tx, record.project_id, job, &request).await?;
    if let Some(receipt) = find_owned_receipt(&mut tx, &record).await? {
        if !matches_original_request(&receipt, Some(&request))
            .map_err(|_| ApiError::conflict("Task intent невалиден"))?
        {
            return Err(ApiError::conflict("Original receipt не совпадает"));
        }
    } else {
        let receipt = WorkspaceOperationReceipt {
            schema: "forge/workspace-operation-receipt/v1".into(),
            operation_id: Uuid::new_v4(),
            project_id: record.project_id,
            request_hash: request_hash(&request)
                .map_err(|_| ApiError::conflict("Task intent невалиден"))?,
            request,
            recorded_at: Utc::now(),
            status: WorkspaceOperationStatus::Blocked,
            blockers: vec![
                WorkspaceOperationBlocker::TrackerAdmissionUnavailable,
                WorkspaceOperationBlocker::TrackerWorkspaceBindingUnavailable,
            ],
            physical_source_observed: true,
            dispatch_allowed: false,
        };
        if let Some(credential) = &record.delegated_credential {
            let stored = StoredCredential::from_value(&credential.0)?;
            ledger::append_delegated_receipt(
                &mut tx,
                stored.subject,
                &stored.context_hash,
                &receipt,
            )
            .await
            .map_err(ApiError::internal)?;
        } else {
            ledger::append_receipt(
                &mut tx,
                record.service_account_id.ok_or_else(ApiError::forbidden)?,
                &receipt,
            )
            .await
            .map_err(ApiError::internal)?;
        }
    }
    if until.is_some_and(|until| Instant::now() >= until) {
        return Err(ApiError::conflict("Lease истёк до receipt"));
    }
    ledger::acknowledge_embedded_preparation(&mut tx, lease)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    OwnedWorkspace::reopen(root, &workspace_id)
        .map(Some)
        .map_err(|_| ApiError::conflict("Owned workspace недоступен"))
}

async fn verify_lease(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    job: Uuid,
    request: &WorkspaceOperationRequest,
) -> Result<(), ApiError> {
    let observed = ledger::lease_observation(conn, project, request.lease_id, true)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("Lease отсутствует"))?;
    if observed.expired
        || observed.status != "active"
        || observed.attempt_id != request.attempt_id
        || observed.generation != request.workspace_generation
        || observed.current_generation != request.workspace_generation
        || observed.source_commit.as_deref() != Some(&request.source_commit)
    {
        return Err(ApiError::conflict("Source lease изменён"));
    }
    let valid = ledger::embedded_lease_matches(conn, project, job, request)
        .await
        .map_err(ApiError::internal)?;
    if !valid {
        return Err(ApiError::conflict("Текущий embedded lease не совпадает"));
    }
    Ok(())
}

pub(crate) async fn read_receipt(
    db: &PgPool,
    config: &RuntimeConfig,
    claims: Option<&AccessClaims>,
    child: Option<&Identity>,
    project: Uuid,
    pipeline: Uuid,
) -> Result<Option<WorkspaceOperationReceipt>, ApiError> {
    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    if child.is_none() {
        let claims = claims.ok_or_else(ApiError::forbidden)?;
        authorize_machine(&mut tx, &config.sdlc_workspace, claims, project, "api:read").await?;
    }
    let record = ledger::find_task_pipeline(&mut tx, pipeline, false)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if record.project_id != project {
        return Err(ApiError::forbidden());
    }
    match (child, claims, &record.delegated_credential) {
        (Some(identity), None, Some(_)) => {
            let stored = crate::delegated_credentials::custody::current(&mut tx, &record).await?;
            if stored.subject != identity.subject || stored.fingerprint != identity.fingerprint() {
                return Err(ApiError::forbidden());
            }
            identity.bind(&stored.context, project, &record.intent)?;
            authorize_saved(&mut tx, &config.sdlc_workspace, &record, &config.secrets).await?;
        }
        (None, Some(claims), None) => {
            if record.service_account_id != Some(claims.sub) {
                return Err(ApiError::forbidden());
            }
        }
        _ => return Err(ApiError::forbidden()),
    }
    let receipt = find_owned_receipt(&mut tx, &record).await?;
    if let Some(receipt) = &receipt {
        if !matches_original_request(receipt, record.preparation_request.as_ref().map(|r| &r.0))
            .map_err(|_| ApiError::conflict("Task intent невалиден"))?
        {
            return Err(ApiError::conflict("Original receipt locator не совпадает"));
        }
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(receipt)
}

pub(crate) async fn find_owned_receipt(
    conn: &mut sqlx::PgConnection,
    record: &ledger::TaskPipelineJournal,
) -> Result<Option<WorkspaceOperationReceipt>, ApiError> {
    if let Some(credential) = &record.delegated_credential {
        let stored = StoredCredential::from_value(&credential.0)?;
        ledger::find_delegated_receipt(
            conn,
            record.project_id,
            stored.subject,
            &stored.context_hash,
            &record.intent.operation_key,
        )
        .await
        .map_err(ApiError::internal)
    } else {
        ledger::find_receipt(
            conn,
            record.project_id,
            record.service_account_id.ok_or_else(ApiError::forbidden)?,
            &record.intent.operation_key,
        )
        .await
        .map_err(ApiError::internal)
    }
}

#[cfg(test)]
pub(crate) mod tests;
