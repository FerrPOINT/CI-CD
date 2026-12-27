//! Durable instance/session/operation storage. Resource admission belongs to ingress.

use cicd_domain::development_workspace::WorkspaceAction;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

pub async fn bind_native_pipeline(
    tx: &mut Transaction<'_, Postgres>,
    operation: Uuid,
    workspace: Uuid,
    pipeline: Uuid,
) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query(
        "UPDATE development_workspace_operations SET pipeline_id=$3
         WHERE id=$1 AND workspace_id=$2 AND state='running' AND pipeline_id IS NULL
         AND execution_plan ? 'developerAuthority'",
    )
    .bind(operation)
    .bind(workspace)
    .bind(pipeline)
    .execute(&mut **tx)
    .await?;
    Ok(changed.rows_affected() == 1)
}
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Conflict(&'static str),
    #[error("workspace_not_found")]
    NotFound,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow, utoipa::ToSchema)]
#[schema(as = DevelopmentWorkspace)]
pub struct Workspace {
    pub id: Uuid,
    pub project_id: Uuid,
    pub tracker_instance_id: Uuid,
    pub tracker_project_id: Uuid,
    pub repository_id: Uuid,
    pub environment_id: Uuid,
    pub environment_hash: String,
    pub name: String,
    pub profile_id: Uuid,
    pub target_id: Uuid,
    pub catalog_target_id: Uuid,
    pub profile_hash: String,
    pub catalog_hash: String,
    #[serde(skip)]
    pub recipes_hash: Option<String>,
    pub public_origin: Option<String>,
    pub profile: Value,
    pub sources: Value,
    pub local_preparation: Value,
    pub preparation: String,
    pub runtime: String,
    pub desired_runtime: String,
    pub observation: Value,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub observed_at: Option<OffsetDateTime>,
    pub version: i64,
    pub created_by: Uuid,
    #[sqlx(default)]
    pub owner_name: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub retired_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow, utoipa::ToSchema)]
#[schema(as = DevelopmentWorkspaceSession)]
pub struct Session {
    pub id: Uuid,
    pub owner_subject: Uuid,
    pub workspace_id: Uuid,
    pub actor_id: Uuid,
    #[sqlx(default)]
    pub actor_name: Option<String>,
    pub task_id: Uuid,
    pub task_ref: String,
    pub sources: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(default)]
    pub machine_assignment: Option<Value>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow, utoipa::ToSchema)]
#[schema(as = DevelopmentWorkspaceOperation)]
pub struct Operation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub actor_id: Uuid,
    pub request: Value,
    pub pipeline_id: Option<Uuid>,
    pub recovery_actor_id: Option<Uuid>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub recovery_requested_at: Option<OffsetDateTime>,
    pub expected_version: i64,
    pub state: String,
    pub result: Option<Value>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(sqlx::FromRow)]
pub struct SessionCheck {
    #[sqlx(flatten)]
    pub operation: Operation,
    pub execution_plan: Value,
}

/// Latest original operation for each exact check selection in the active session.
/// The caller must validate its frozen plan against the current accepted inputs.
pub async fn session_checks(
    pool: &PgPool,
    workspace: Uuid,
    session: Uuid,
    actor: Uuid,
    owner: Uuid,
) -> Result<Vec<SessionCheck>, Error> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT ON (o.request->>'recipe', o.request->>'source_commit') o.*
         FROM development_workspace_operations o
         JOIN development_workspace_sessions s ON s.workspace_id=o.workspace_id
         WHERE s.id=$1 AND s.workspace_id=$2 AND s.ended_at IS NULL
           AND s.actor_id=$3 AND s.owner_subject=$4
           AND o.actor_id=s.actor_id AND o.owner_subject=s.owner_subject
           AND o.created_at>=s.started_at AND o.request->>'action'='check'
           AND o.request->>'source_pipeline_id' IS NULL
         ORDER BY o.request->>'recipe', o.request->>'source_commit', o.created_at DESC, o.id DESC",
    )
    .bind(session)
    .bind(workspace)
    .bind(actor)
    .bind(owner)
    .fetch_all(pool)
    .await?)
}

pub async fn workspace(database: impl PgExecutor<'_>, id: Uuid) -> Result<Workspace, Error> {
    sqlx::query_as("SELECT w.*,u.username AS owner_name FROM development_workspaces w JOIN users u ON u.id=w.created_by WHERE w.id=$1")
        .bind(id)
        .fetch_optional(database)
        .await?
        .ok_or(Error::NotFound)
}

pub async fn session(pool: &PgPool, id: Uuid) -> Result<Option<Session>, Error> {
    Ok(sqlx::query_as(
        "SELECT s.*,u.username AS actor_name FROM development_workspace_sessions s JOIN users u ON u.id=s.actor_id WHERE s.workspace_id=$1 AND s.ended_at IS NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn operation(pool: &PgPool, workspace: Uuid, id: Uuid) -> Result<Operation, Error> {
    sqlx::query_as("SELECT * FROM development_workspace_operations WHERE workspace_id=$1 AND id=$2")
        .bind(workspace)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or(Error::NotFound)
}

pub async fn list(
    pool: &PgPool,
    project: Uuid,
    selected: Option<&[(Uuid, Uuid)]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Workspace>, i64), Error> {
    let mut tx = crate::read_snapshot(pool).await?;
    let (trackers, projects) = selected
        .map(|pairs| pairs.iter().copied().unzip::<_, _, Vec<_>, Vec<_>>())
        .unzip();
    let scope = "FROM development_workspaces WHERE project_id=$1
        AND ($2::uuid[] IS NULL OR (tracker_instance_id, tracker_project_id)
            IN (SELECT * FROM unnest($2::uuid[], $3::uuid[])))";
    let total = sqlx::query_scalar(&format!("SELECT count(*) {scope}"))
        .bind(project)
        .bind(trackers.as_deref())
        .bind(projects.as_deref())
        .fetch_one(&mut *tx)
        .await?;
    let items = sqlx::query_as(&format!(
        "SELECT * {scope} ORDER BY created_at,id LIMIT $4 OFFSET $5"
    ))
    .bind(project)
    .bind(trackers.as_deref())
    .bind(projects.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((items, total))
}

pub async fn original(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    operation: Uuid,
    actor: Uuid,
    owner: Uuid,
    hash: &str,
) -> Result<Option<Operation>, Error> {
    let row: Option<(Uuid, Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT workspace_id,actor_id,owner_subject,request_hash FROM development_workspace_operations WHERE id=$1")
        .bind(operation).fetch_optional(&mut **tx).await?;
    if let Some(row) = row {
        if row != (workspace, actor, owner, hash.to_owned()) {
            return Err(Error::Conflict("operation_key_payload_conflict"));
        }
        return Ok(
            sqlx::query_as("SELECT * FROM development_workspace_operations WHERE id=$1")
                .bind(operation)
                .fetch_optional(&mut **tx)
                .await?,
        );
    }
    Ok(None)
}

pub fn request_hash(value: &Value) -> Result<String, Error> {
    // serde_json's default map is ordered; caller DTO is serialized once before hashing.
    let bytes =
        serde_json::to_vec(value).map_err(|_| Error::Conflict("invalid_operation_payload"))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[allow(clippy::too_many_arguments)]
pub async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    operation: Uuid,
    actor: Uuid,
    owner: Uuid,
    expected_version: i64,
    action: &WorkspaceAction,
    execution_plan: &Value,
) -> Result<Operation, Error> {
    action.validate().map_err(Error::Conflict)?;
    let request = serde_json::to_value(action).map_err(|_| Error::Conflict("invalid_action"))?;
    let hash = request_hash(
        &serde_json::json!({"action": request, "expected_version": expected_version}),
    )?;
    if let Some(original) = original(tx, workspace, operation, actor, owner, &hash).await? {
        return Ok(original);
    }
    type LockedWorkspace = (
        i64,
        Option<OffsetDateTime>,
        String,
        String,
        Option<OffsetDateTime>,
        Uuid,
    );
    let actual: Option<LockedWorkspace> =
        sqlx::query_as("SELECT version,retired_at,runtime,desired_runtime,observed_at,environment_id FROM development_workspaces WHERE id=$1 FOR UPDATE")
            .bind(workspace)
            .fetch_optional(&mut **tx)
            .await?;
    if let Some(original) = original(tx, workspace, operation, actor, owner, &hash).await? {
        return Ok(original);
    }
    let (version, retired_at, runtime, desired, observed_at, environment) =
        actual.ok_or(Error::NotFound)?;
    if retired_at.is_some() {
        return Err(Error::Conflict("workspace_retired"));
    }
    if version != expected_version {
        return Err(Error::Conflict("workspace_version_conflict"));
    }
    let retirement = matches!(
        action,
        WorkspaceAction::Close {} | WorkspaceAction::ConvertToStand {}
    );
    if retirement {
        let purpose: String =
            sqlx::query_scalar("SELECT purpose FROM environments WHERE id=$1 FOR UPDATE")
                .bind(environment)
                .fetch_one(&mut **tx)
                .await?;
        if purpose != "workspace_target" {
            return Err(Error::Conflict("workspace_environment_purpose_changed"));
        }
        let required = if matches!(action, WorkspaceAction::Close {}) {
            "stopped"
        } else {
            "running"
        };
        if observed_at.is_none() || runtime != required || desired != required {
            return Err(Error::Conflict("workspace_retirement_runtime_unconfirmed"));
        }
    }
    let busy: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM development_workspace_operations WHERE workspace_id=$1 AND state IN ('queued','running','unknown'))")
        .bind(workspace).fetch_one(&mut **tx).await?;
    if busy {
        return Err(Error::Conflict("workspace_operation_in_progress"));
    }
    let session: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as("SELECT id,actor_id,owner_subject FROM development_workspace_sessions WHERE workspace_id=$1 AND ended_at IS NULL")
        .bind(workspace).fetch_optional(&mut **tx).await?;
    if action.requires_free_workspace() && session.is_some() {
        return Err(Error::Conflict("workspace_has_active_session"));
    }
    if !matches!(
        action,
        WorkspaceAction::Observe {} | WorkspaceAction::RecoverSession { .. }
    ) && session.is_some_and(|(_, user, subject)| user != actor || subject != owner)
    {
        return Err(Error::Conflict("workspace_session_owned_by_another_actor"));
    }
    if action.requires_session()
        && !session.is_some_and(|(_, user, subject)| user == actor && subject == owner)
    {
        return Err(Error::Conflict("workspace_session_required"));
    }
    if let WorkspaceAction::RecoverSession { session_id } = action {
        if session.is_none_or(|(id, _, _)| id != *session_id) {
            return Err(Error::Conflict("workspace_session_changed"));
        }
    }
    if let WorkspaceAction::EndSession { session_id } = action {
        if session.is_none_or(|(id, _, _)| id != *session_id) {
            return Err(Error::Conflict("workspace_session_changed"));
        }
    }
    let jobs = workspace_busy(tx, workspace).await?;
    if matches!(
        action,
        WorkspaceAction::Stop {}
            | WorkspaceAction::AdoptProfile { .. }
            | WorkspaceAction::Start {}
            | WorkspaceAction::EndSession { .. }
            | WorkspaceAction::RecoverSession { .. }
            | WorkspaceAction::BeginSession { .. }
            | WorkspaceAction::Close {}
            | WorkspaceAction::ConvertToStand {}
    ) && jobs
    {
        return Err(Error::Conflict("workspace_has_active_pipeline"));
    }
    let mut operation: Operation = sqlx::query_as("INSERT INTO development_workspace_operations(id,workspace_id,actor_id,owner_subject,request_hash,request,expected_version,execution_plan) VALUES($1,$2,$3,$4,$5,$6,$7,$8) RETURNING *")
        .bind(operation).bind(workspace).bind(actor).bind(owner).bind(hash).bind(request)
        .bind(expected_version).bind(execution_plan).fetch_one(&mut **tx).await?;
    if let WorkspaceAction::AdoptProfile { catalog_target_id } = action {
        let target = &execution_plan["profileAdoption"]["target"];
        if target["id"] != catalog_target_id.to_string() || !target["profile"].is_object() {
            return Err(Error::Conflict(
                "workspace_profile_adoption_snapshot_invalid",
            ));
        }
        let recipes_hash = execution_plan["recipesHash"]
            .as_str()
            .ok_or(Error::Conflict(
                "workspace_profile_adoption_snapshot_invalid",
            ))?;
        sqlx::query("UPDATE development_workspaces SET catalog_target_id=$2,profile_id=$3,profile=$4,
            profile_hash=$5,catalog_hash=$6,recipes_hash=$7,preparation='unprepared',local_preparation='{}' WHERE id=$1")
            .bind(workspace).bind(catalog_target_id)
            .bind(target["profile_id"].as_str().and_then(|id|id.parse::<Uuid>().ok()).ok_or(Error::Conflict("workspace_profile_adoption_snapshot_invalid"))?)
            .bind(&target["profile"]).bind(execution_plan["profileHash"].as_str().ok_or(Error::Conflict("workspace_profile_adoption_snapshot_invalid"))?)
            .bind(execution_plan["catalogHash"].as_str().ok_or(Error::Conflict("workspace_profile_adoption_snapshot_invalid"))?)
            .bind(recipes_hash)
            .execute(&mut **tx).await?;
        operation = sqlx::query_as("UPDATE development_workspace_operations SET state='succeeded',finished_at=clock_timestamp(),result=$2 WHERE id=$1 RETURNING *")
            .bind(operation.id).bind(serde_json::json!({"state":"succeeded","catalogTargetId":catalog_target_id,
                "profileId":target["profile_id"],"profileHash":execution_plan["profileHash"],
                "catalogHash":execution_plan["catalogHash"],"recipesHash":recipes_hash}))
            .fetch_one(&mut **tx).await?;
    }
    if retirement {
        let promote = matches!(action, WorkspaceAction::ConvertToStand {});
        if promote {
            sqlx::query("UPDATE environments SET purpose='stand' WHERE id=$1")
                .bind(environment)
                .execute(&mut **tx)
                .await?;
        }
        sqlx::query("UPDATE development_workspaces SET retired_at=clock_timestamp() WHERE id=$1")
            .bind(workspace)
            .execute(&mut **tx)
            .await?;
        operation = sqlx::query_as("UPDATE development_workspace_operations SET state='succeeded',finished_at=clock_timestamp(),result=$2 WHERE id=$1 RETURNING *")
            .bind(operation.id)
            .bind(serde_json::json!({"state":"succeeded","environmentId":environment,"convertedToStand":promote}))
            .fetch_one(&mut **tx).await?;
    }
    sqlx::query("UPDATE development_workspaces SET version=version+1 WHERE id=$1")
        .bind(workspace)
        .execute(&mut **tx)
        .await?;
    Ok(operation)
}

/// Scope native custody to this instance, including legacy delivery to its
/// environment. A terminal projection is not a completion acknowledgement.
pub async fn workspace_busy(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "WITH selected AS (
           SELECT pipeline_id FROM development_workspace_operations WHERE workspace_id=$1 AND pipeline_id IS NOT NULL
           UNION SELECT d.pipeline_id FROM deployments d JOIN development_workspaces w ON w.environment_id=d.environment_id WHERE w.id=$1 AND d.pipeline_id IS NOT NULL
         ), selected_jobs AS (
           SELECT j.id FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id IN (SELECT pipeline_id FROM selected)
         )
         SELECT EXISTS(SELECT 1 FROM pipelines WHERE id IN (SELECT pipeline_id FROM selected) AND status IN ('queued','running'))
         OR EXISTS(SELECT 1 FROM deployments d JOIN development_workspaces w ON w.environment_id=d.environment_id WHERE w.id=$1 AND (d.status IN ('pending','running') OR d.runtime_phase IN ('prepared','running','held')))
         OR EXISTS(SELECT 1 FROM execution_attempts a LEFT JOIN job_leases l ON l.attempt_id=a.id WHERE a.job_id IN (SELECT id FROM selected_jobs) AND (a.status='running' OR l.lease_status='active' OR (l.runner_id IS NOT NULL AND l.completion_received_at IS NULL)))
         OR EXISTS(SELECT 1 FROM job_queue WHERE job_id IN (SELECT id FROM selected_jobs) AND state='leased')
         OR EXISTS(SELECT 1 FROM artifact_upload_sessions WHERE job_id IN (SELECT id FROM selected_jobs) AND status='open')"
    ).bind(workspace).fetch_one(&mut **tx).await?)
}
