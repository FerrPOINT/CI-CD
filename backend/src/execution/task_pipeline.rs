//! Task pipeline admission and verification of the current authority.

use crate::{
    central_auth::InvalidApplicationPolicy,
    config::{RuntimeConfig, SdlcWorkspaceConfig, SecretsConfig},
    delegated_credentials::{CredentialError, Identity, StoredCredential, TaskCredentialContext},
    development_workspaces::tracker::TrackerReadError,
    git_host::DeadlineError,
    repository_catalog::RepositoryAccessError,
    space_admission::CatalogError,
    store::sdlc_workspace as ledger,
    task_delivery::tracker::LifecycleReadError,
    task_owner::TaskOwnerError,
};
use cicd_app::auth::AccessClaims;
use cicd_app::workspace_receipt::WorkspaceOperationError;
use cicd_domain::sdlc_workspace::{TaskWorkspaceIntent, WorkspaceRole};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Instant;
use uuid::Uuid;

pub(crate) mod attempt;
pub(crate) mod detail;
pub(crate) mod receipt;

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
pub(crate) enum TaskPipelineError {
    #[error("Task pipeline access denied")]
    Forbidden,
    #[error("Task pipeline not found")]
    NotFound,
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
    #[error(transparent)]
    Detail(sqlx::Error),
    #[error(transparent)]
    Repository(#[from] RepositoryAccessError),
    #[error(transparent)]
    Deadline(#[from] DeadlineError),
    #[error(transparent)]
    Policy(#[from] InvalidApplicationPolicy),
}

pub(crate) async fn task_project_matches(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    project: Uuid,
    intent: &TaskWorkspaceIntent,
) -> Result<bool, TaskPipelineError> {
    let repository = ledger::matching_repository_on(conn, project, intent.repository_id).await?;
    let Some(repository) = repository else {
        return Ok(false);
    };
    let space = crate::development_workspaces::workspace_space(conn, repository).await?;
    let binding = &intent.binding;
    let tracker =
        Uuid::parse_str(&binding.tracker_instance_id).map_err(|_| TaskPipelineError::Forbidden)?;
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
    ensure!(
        crate::task_delivery::tracker::assignment_hash(assignment)? == b.assignment_hash,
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
) -> Result<Option<Instant>, TaskPipelineError> {
    let value =
        crate::task_delivery::tracker::read_lifecycle(config, intent.binding.task_id).await?;
    if context.is_some_and(|context| !context.native_matches(&value)) {
        return Err(TaskPipelineError::Conflict(
            "Original native task run changed",
        ));
    }
    current(&value, intent)
        .map_err(|_| TaskPipelineError::Conflict("Текущее назначение Tracker не совпадает"))?;
    crate::task_owner::intersect(
        value["receipt"]["task"]["owner_subject"]
            .as_str()
            .ok_or(TaskPipelineError::Forbidden)?,
        None,
    )
    .await
    .map_err(TaskPipelineError::from)
}

pub(crate) async fn authorize_saved(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    record: &ledger::TaskPipelineJournal,
    secrets: &SecretsConfig,
) -> Result<Option<Instant>, TaskPipelineError> {
    if record.delegated_credential.is_some() {
        if record.service_account_id.is_some() || record.api_token_id.is_some() {
            return Err(TaskPipelineError::Forbidden);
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
        .await;
    }
    authorize_keys(
        conn,
        config,
        record
            .service_account_id
            .ok_or(TaskPipelineError::Forbidden)?,
        record.api_token_id.ok_or(TaskPipelineError::Forbidden)?,
        record.project_id,
        &record.intent,
    )
    .await?;
    tracker_bound(config, &record.intent, None).await
}

pub(crate) async fn authorize_child(
    conn: &mut sqlx::PgConnection,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
    project: Uuid,
    intent: &TaskWorkspaceIntent,
    stored: &StoredCredential,
) -> Result<Option<Instant>, TaskPipelineError> {
    let child_until = stored.verify(config, secrets, project, intent).await?;
    if !task_project_matches(conn, config, project, intent).await? {
        return Err(TaskPipelineError::Conflict(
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

async fn bound_child_authority<F>(
    child_until: Instant,
    tracker: F,
) -> Result<Instant, TaskPipelineError>
where
    F: std::future::Future<Output = Result<Option<Instant>, TaskPipelineError>>,
{
    if Instant::now() >= child_until {
        return Err(TaskPipelineError::Forbidden);
    }
    let until = tracker
        .await?
        .map_or(child_until, |owner_until| child_until.min(owner_until));
    if Instant::now() >= until {
        return Err(TaskPipelineError::Forbidden);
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
) -> Result<Submission, TaskPipelineError> {
    if !config.runner.embedded_enabled {
        return Err(TaskPipelineError::Unavailable(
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
) -> Result<(), TaskPipelineError> {
    if config.operation_subject != Some(subject) {
        return Err(TaskPipelineError::Forbidden);
    }
    let valid =
        ledger::lock_machine_token(conn, Some(token), subject, project, "api:write").await?;
    if valid.is_none() {
        return Err(TaskPipelineError::Forbidden);
    }
    if !task_project_matches(conn, config, project, intent).await? {
        return Err(TaskPipelineError::Conflict(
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
) -> Result<Submission, TaskPipelineError> {
    intent.validate().map_err(TaskPipelineError::Invalid)?;
    if !config.runner.embedded_enabled {
        return Err(TaskPipelineError::Unavailable(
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
        return Err(TaskPipelineError::Conflict(
            "Task project/repository mapping не совпадает",
        ));
    }
    tx.commit().await?;
    Ok(Submission {
        subject: claims.sub,
        token: Some(claims.token_id.ok_or(TaskPipelineError::Forbidden)?),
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
) -> Result<Option<Instant>, TaskPipelineError> {
    if let Some(stored) = &submission.delegated {
        if submission.token.is_some() || stored.subject != submission.subject {
            return Err(TaskPipelineError::Forbidden);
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
        submission.token.ok_or(TaskPipelineError::Forbidden)?,
        project,
        &submission.intent,
    )
    .await?;
    tracker_bound(&submission.config, &submission.intent, None).await
}

#[cfg(test)]
pub(crate) mod tests;
