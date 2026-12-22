//! Forge owns PR/task links and exact-commit check evidence. Stored reads never call Tracker.
use crate::api::{ApiError, AppState};
use crate::repository_catalog::RegisteredReaderPage;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pdlc_shared::resource_context::*;
use sqlx::Row;
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

pub(crate) async fn verify_task(
    namespace: &NamespaceRef,
    task: &TaskRef,
) -> Result<String, ApiError> {
    if task.task_id.is_nil() || task.tracker_instance_id.is_nil() {
        return Err(ApiError::bad_request("unregistered_task_ref"));
    }
    let (_, key) = crate::development_workspaces::tracker::read_namespace_task(
        namespace,
        task.tracker_instance_id,
        &task.task_id.to_string(),
    )
    .await?;
    Ok(key)
}

pub(crate) async fn verify_primary_task(
    pool: &sqlx::PgPool,
    storage: &str,
    task: &TaskRef,
) -> Result<(Uuid, NamespaceRef, String), ApiError> {
    let (repository, group): (Uuid, Option<Uuid>) =
        sqlx::query_as("SELECT id,group_id FROM repository_catalog WHERE storage_name=$1")
            .bind(storage)
            .fetch_one(pool)
            .await
            .map_err(ApiError::internal)?;
    let binding = crate::namespace::binding(
        pool,
        group.ok_or_else(|| ApiError::bad_request("managed_repository_required"))?,
    )
    .await?
    .ok_or_else(|| ApiError::bad_request("managed_repository_required"))?;
    let key = verify_task(&binding, task).await?;
    Ok((repository, binding, key))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_link(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    pull: Uuid,
    repository: Uuid,
    namespace: &NamespaceRef,
    task: &TaskRef,
    key: &str,
    commit: &str,
    author: Uuid,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO pull_task_links(pull_request_id,repository_id,tracker_instance_id,task_id,registry_instance_id,namespace_id,source_commit_sha,created_by_user_id,task_key_snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(pull_request_id,tracker_instance_id,task_id) DO NOTHING")
        .bind(pull).bind(repository).bind(task.tracker_instance_id).bind(task.task_id)
        .bind(namespace.registry_instance_id).bind(namespace.namespace_id).bind(commit)
        .bind(author).bind(key).execute(&mut **tx).await.map_err(ApiError::internal)?;
    Ok(())
}

#[utoipa::path(post,operation_id="forge_link_task_pull",path="/api/v1/catalog/repositories/{id}/pulls/{number}/tasks",tag="namespaces",params(("id"=Uuid,Path),("number"=i32,Path)),request_body=LinkTaskRequest,responses((status=200,body=TaskRef)))]
pub async fn link(
    State(state): State<Arc<AppState>>,
    Path((repository, number)): Path<(Uuid, i32)>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    permit: Option<Extension<crate::space_admission::RepositoryWrite>>,
    Json(input): Json<LinkTaskRequest>,
) -> Result<Json<TaskRef>, ApiError> {
    let task = TaskRef {
        tracker_instance_id: input.tracker_instance_id,
        task_id: input.task_id,
    };
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let storage = crate::repository_catalog::storage_by_id(pool, repository).await?;
    let write = crate::space_admission::RepositoryWrite::for_repository(
        pool,
        &storage,
        permit.map(|permit| permit.0),
    )
    .await?;
    // The inactive policy preserves legacy readback of an already stored link.
    // Active-policy replays must retain current write role/lifecycle admission.
    let lease = if write.is_some() {
        Some(crate::repository_catalog::write_lease(&state, &storage).await?)
    } else {
        None
    };
    let mut transaction = pool.begin().await.map_err(ApiError::internal)?;
    if let Some(permit) = write.as_ref() {
        permit.lock(&mut transaction).await?;
    }
    // Stored identity is the original-key readback. Replay neither revalidates a
    // neighboring owner nor snapshots a newer source branch commit.
    let existing: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pull_task_links l JOIN pull_requests p ON p.id=l.pull_request_id WHERE p.repository_id=$1 AND p.number=$2 AND l.tracker_instance_id=$3 AND l.task_id=$4)").bind(repository).bind(number).bind(task.tracker_instance_id).bind(task.task_id).fetch_one(&mut *transaction).await.map_err(ApiError::internal)?;
    crate::space_admission::require_write(write.as_ref())?;
    if existing {
        if !input.primary {
            return Ok(Json(task));
        }
        let primary:(Option<Uuid>,Option<Uuid>)=sqlx::query_as("SELECT primary_tracker_instance_id,primary_task_id FROM pull_requests WHERE repository_id=$1 AND number=$2 FOR UPDATE")
            .bind(repository).bind(number).fetch_one(&mut *transaction).await.map_err(ApiError::internal)?;
        crate::space_admission::require_write(write.as_ref())?;
        if primary == (Some(task.tracker_instance_id), Some(task.task_id)) {
            return Ok(Json(task));
        }
        if primary.1.is_some() {
            return Err(ApiError::conflict("pull_primary_task_already_selected"));
        }
        // An existing link is already verified history. Selecting it as primary
        // must not require a branch that may have been deleted since the review.
        sqlx::query("UPDATE pull_requests SET primary_tracker_instance_id=$3,primary_task_id=$4 WHERE repository_id=$1 AND number=$2")
            .bind(repository).bind(number).bind(task.tracker_instance_id).bind(task.task_id)
            .execute(&mut *transaction).await.map_err(ApiError::internal)?;
        crate::space_admission::require_write(write.as_ref())?;
        transaction.commit().await.map_err(ApiError::internal)?;
        if let Some(lease) = lease {
            lease.commit().await.map_err(ApiError::internal)?;
        }
        return Ok(Json(task));
    }
    let lease = match lease {
        Some(lease) => lease,
        None => crate::repository_catalog::write_lease(&state, &storage).await?,
    };
    let group: Uuid = sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE id=$1")
        .bind(repository)
        .fetch_one(pool)
        .await
        .map_err(ApiError::internal)?;
    let binding = crate::namespace::binding(pool, group)
        .await?
        .ok_or_else(|| ApiError::bad_request("managed_repository_required"))?;
    let task_key = verify_task(&binding, &task).await?;
    crate::space_admission::require_write(write.as_ref())?;
    let pull = sqlx::query(
        "SELECT id,source_branch FROM pull_requests WHERE repository_id=$1 AND number=$2 FOR UPDATE",
    )
    .bind(repository)
    .bind(number)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    let source: String = pull.get("source_branch");
    let output = tokio::process::Command::new("git")
        .arg(format!(
            "--git-dir={}",
            state.git.root.join(format!("{storage}.git")).display()
        ))
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("refs/heads/{source}^{{commit}}"),
        ])
        .output()
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success()
        || !matches!(commit.len(), 40 | 64)
        || !commit.chars().all(|ch| ch.is_ascii_hexdigit())
    {
        return Err(ApiError::conflict("pull_source_commit_unavailable"));
    }
    crate::space_admission::require_write(write.as_ref())?;
    sqlx::query("INSERT INTO pull_task_links(pull_request_id,repository_id,tracker_instance_id,task_id,registry_instance_id,namespace_id,source_commit_sha,created_by_user_id,task_key_snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(pull_request_id,tracker_instance_id,task_id) DO NOTHING").bind(pull.get::<Uuid,_>("id")).bind(repository).bind(task.tracker_instance_id).bind(task.task_id).bind(binding.registry_instance_id).bind(binding.namespace_id).bind(commit).bind(claims.sub).bind(task_key).execute(&mut *transaction).await.map_err(ApiError::internal)?;
    if input.primary {
        let changed=sqlx::query("UPDATE pull_requests SET primary_tracker_instance_id=$2,primary_task_id=$3 WHERE id=$1 AND (primary_task_id IS NULL OR (primary_task_id=$3 AND primary_tracker_instance_id=$2))")
            .bind(pull.get::<Uuid,_>("id")).bind(task.tracker_instance_id).bind(task.task_id)
            .execute(&mut *transaction).await.map_err(ApiError::internal)?;
        if changed.rows_affected() != 1 {
            return Err(ApiError::conflict("pull_primary_task_already_selected"));
        }
    }
    crate::space_admission::require_write(write.as_ref())?;
    transaction.commit().await.map_err(ApiError::internal)?;
    lease.commit().await.map_err(ApiError::internal)?;
    Ok(Json(task))
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkTaskRequest {
    pub tracker_instance_id: Uuid,
    pub task_id: Uuid,
    #[serde(default)]
    pub primary: bool,
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct TaskLookupQuery {
    pub identifier: String,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct TaskLookup {
    pub task: TaskRef,
    pub task_key: String,
}

#[utoipa::path(get,operation_id="forge_repository_task_lookup",path="/api/v1/repos/{repo}/task",tag="pulls",params(("repo"=String,Path),TaskLookupQuery),
 responses((status=200,body=TaskLookup)))]
pub async fn lookup(
    State(state): State<Arc<AppState>>,
    Path(repo): Path<String>,
    Query(query): Query<TaskLookupQuery>,
) -> Result<Json<TaskLookup>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let storage = crate::repository_catalog::resolve_hosted(pool, &repo)
        .await?
        .storage;
    let group: Option<Uuid> =
        sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE storage_name=$1")
            .bind(storage)
            .fetch_one(pool)
            .await
            .map_err(ApiError::internal)?;
    let binding = crate::namespace::binding(
        pool,
        group.ok_or_else(|| ApiError::bad_request("managed_repository_required"))?,
    )
    .await?
    .ok_or_else(|| ApiError::bad_request("managed_repository_required"))?;
    let tracker = std::env::var("CICD_NAMESPACE__TRACKER_INSTANCE_ID")
        .ok()
        .and_then(|value| value.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::service_unavailable("tracker_reader_not_configured"))?;
    let (task_id, task_key) = crate::development_workspaces::tracker::read_namespace_task(
        &binding,
        tracker,
        &query.identifier,
    )
    .await?;
    Ok(Json(TaskLookup {
        task: TaskRef {
            tracker_instance_id: tracker,
            task_id,
        },
        task_key,
    }))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct TaskPullQuery {
    pub tracker_instance_id: Uuid,
    pub task_id: Uuid,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

#[utoipa::path(get,operation_id="forge_task_pull_catalog",path="/api/v1/task-pulls",tag="pulls",params(TaskPullQuery),
    responses((status=200,body=crate::pulls::PullRequestPage)))]
pub async fn task_pulls(
    State(state): State<Arc<AppState>>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    Query(query): Query<TaskPullQuery>,
    request: axum::extract::Request,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if query.task_id.is_nil() || query.tracker_instance_id.is_nil() {
        return Err(ApiError::bad_request("invalid_task_ref"));
    }
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let identity = request
        .extensions()
        .get::<crate::request_identity::VerifiedRequestIdentity>()
        .cloned();
    let native_actor = identity
        .as_ref()
        .filter(|i| crate::development_workspaces::machine::principal(i))
        .map(|i| i.claims.sub);
    let admission = if native_actor.is_some() {
        None
    } else {
        crate::space_admission::catalog_read(pool, identity).await?
    };
    let groups = admission.as_ref().map(|scope| scope.groups.clone());
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0);
    if !(0..=i64::from(u32::MAX)).contains(&offset) {
        return Err(ApiError::bad_request("invalid_offset"));
    }
    let mut read = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *read)
        .await
        .map_err(ApiError::internal)?;
    if let Some(actor) = native_actor {
        // A machine reader must see every linked PR, even when a repository has no CI config.
        // Use the same snapshot for authorization, count and page contents.
        let repositories: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT p.repository_id FROM pull_task_links l
             JOIN pull_requests p ON p.id=l.pull_request_id
             WHERE l.tracker_instance_id=$1 AND l.task_id=$2",
        )
        .bind(query.tracker_instance_id)
        .bind(query.task_id)
        .fetch_all(&mut *read)
        .await
        .map_err(ApiError::internal)?;
        for repository in repositories {
            crate::development_workspaces::machine::repository_access(
                &mut *read, actor, repository, false,
            )
            .await?;
        }
    }
    let filter = "FROM pull_requests p JOIN repository_catalog r ON r.id=p.repository_id WHERE EXISTS(SELECT 1 FROM pull_task_links l WHERE l.pull_request_id=p.id AND l.tracker_instance_id=$1 AND l.task_id=$2) AND ($3::uuid[] IS NULL OR r.group_id=ANY($3)) AND ($4::uuid IS NULL OR EXISTS(SELECT 1 FROM projects fp WHERE fp.id=$4 AND fp.repository_id=p.repository_id))";
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) {filter}"))
        .bind(query.tracker_instance_id)
        .bind(query.task_id)
        .bind(&groups)
        .bind(claims.token_project_id)
        .fetch_one(&mut *read)
        .await
        .map_err(ApiError::internal)?;
    let items = sqlx::query_as::<_, crate::pulls::PullRequest>(&format!(
        "SELECT p.id,p.repository_name,p.repository_id,p.number,p.title,p.description,p.source_branch,p.target_branch,p.status,p.created_by,p.created_at,p.updated_at,p.merged_at,p.merge_commit_sha,p.primary_tracker_instance_id,p.primary_task_id {filter} ORDER BY p.id LIMIT $5 OFFSET $6"
    ))
    .bind(query.tracker_instance_id)
    .bind(query.task_id)
    .bind(&groups)
    .bind(claims.token_project_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *read)
    .await
    .map_err(ApiError::internal)?;
    read.commit().await.map_err(ApiError::internal)?;
    let response = Json(crate::pulls::PullRequestPage {
        items,
        total,
        limit: limit as u32,
        offset: offset as u32,
    })
    .into_response();
    match admission {
        Some(scope) => scope.response(response),
        None => Ok(response),
    }
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct PullTaskLink {
    pub namespace: NamespaceRef,
    pub task: TaskRef,
    pub task_key: String,
    pub source_commit_sha: String,
}
#[utoipa::path(get,operation_id="forge_pull_task_links",path="/api/v1/catalog/repositories/{id}/pulls/{number}/tasks",tag="namespaces",params(("id"=Uuid,Path),("number"=i32,Path),crate::repository_catalog::Page),responses((status=200,body=Vec<PullTaskLink>)))]
pub async fn list(
    State(state): State<Arc<AppState>>,
    Path((repository, number)): Path<(Uuid, i32)>,
    Query(page): Query<crate::repository_catalog::Page>,
) -> Result<Json<Vec<PullTaskLink>>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let group: Option<Uuid> =
        sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE id=$1")
            .bind(repository)
            .fetch_optional(pool)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
    let Some(group) = group else {
        return Ok(Json(Vec::new()));
    };
    let binding = crate::namespace::binding(pool, group)
        .await?
        .ok_or_else(|| ApiError::service_unavailable("namespace_projection_missing"))?;
    let rows=sqlx::query("SELECT l.tracker_instance_id,l.task_id,l.registry_instance_id,l.namespace_id,l.task_key_snapshot,l.source_commit_sha FROM pull_task_links l JOIN pull_requests p ON p.id=l.pull_request_id WHERE p.repository_id=$1 AND p.number=$2 ORDER BY l.created_at,l.task_id LIMIT $3 OFFSET $4").bind(repository).bind(number).bind(page.limit.unwrap_or(50).clamp(1,100)).bind(page.offset.unwrap_or(0).max(0)).fetch_all(pool).await.map_err(ApiError::internal)?;
    let mut result = Vec::new();
    for row in rows {
        let namespace = NamespaceRef {
            registry_instance_id: row.get("registry_instance_id"),
            namespace_id: row.get("namespace_id"),
        };
        if namespace != binding {
            return Err(ApiError::service_unavailable(
                "invalid_task_link_projection",
            ));
        }
        result.push(PullTaskLink {
            namespace,
            task: TaskRef {
                tracker_instance_id: row.get("tracker_instance_id"),
                task_id: row.get("task_id"),
            },
            task_key: row.get("task_key_snapshot"),
            source_commit_sha: row.get("source_commit_sha"),
        });
    }
    Ok(Json(result))
}
/// Exact count of PRs visible to the confirmed task-space reader.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct TaskDeliveryEvidencePage {
    pub items: Vec<TaskPullEvidence>,
    pub total: u64,
}

/// The confirmed deployment covering the task on this stand.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct TaskDeploymentEvidence {
    pub task: TaskRef,
    pub repository: RepositoryRef,
    pub repository_name: String,
    pub operation_id: Uuid,
    pub namespace_uid: Uuid,
    pub namespace: String,
    /// Published request URL of the verified stand, when one is registered.
    pub stand_url: Option<String>,
    pub source_commit: String,
    #[serde(with = "time::serde::rfc3339")]
    pub confirmed_at: OffsetDateTime,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct TaskDeploymentEvidencePage {
    pub items: Vec<TaskDeploymentEvidence>,
    pub uncovered_namespace_uids: Vec<Uuid>,
    pub next_offset: Option<u32>,
}

#[derive(sqlx::FromRow)]
struct TaskDeploymentCheck {
    id: Uuid,
    repository_id: Uuid,
    repository_name: String,
    storage_name: String,
    source_commit: String,
    result: serde_json::Value,
    current_id: Option<Uuid>,
    current_repository_id: Option<Uuid>,
    current_commit: Option<String>,
    current_result: Option<serde_json::Value>,
    confirmed_at: Option<OffsetDateTime>,
    stand_url: Option<String>,
}

impl TaskDeploymentCheck {
    async fn covered_deployment(
        self,
        git_root: &std::path::Path,
        forge_instance_id: Uuid,
        task: TaskRef,
    ) -> Result<(Uuid, Option<TaskDeploymentEvidence>), ApiError> {
        let invalid = || ApiError::service_unavailable("invalid_task_deployment_evidence");
        let (namespace_uid, namespace) =
            deployment_namespace(&self.result, self.id, &self.source_commit).ok_or_else(invalid)?;
        let (Some(operation_id), Some(source_commit), Some(result), Some(confirmed_at)) = (
            self.current_id,
            self.current_commit,
            self.current_result,
            self.confirmed_at,
        ) else {
            return Ok((namespace_uid, None));
        };
        if self.current_repository_id != Some(self.repository_id) {
            return Ok((namespace_uid, None));
        }
        let (current_uid, current_namespace) =
            deployment_namespace(&result, operation_id, &source_commit).ok_or_else(invalid)?;
        if current_uid != namespace_uid || current_namespace != namespace {
            return Ok((namespace_uid, None));
        }
        if source_commit != self.source_commit
            && !crate::development_workspaces::machine::branch_contains(
                git_root,
                &self.storage_name,
                &self.source_commit,
                &source_commit,
            )
            .await?
        {
            return Ok((namespace_uid, None));
        }
        Ok((
            namespace_uid,
            Some(TaskDeploymentEvidence {
                task,
                repository: RepositoryRef {
                    forge_instance_id,
                    repository_id: self.repository_id,
                },
                repository_name: self.repository_name,
                operation_id,
                namespace_uid,
                namespace,
                stand_url: self.stand_url,
                source_commit,
                confirmed_at,
            }),
        ))
    }
}

#[utoipa::path(get,operation_id="forge_task_deployment_evidence",path="/api/v2/spaces/{registry}/{space}/task-deployments/{tracker}/{task}",tag="spaces-v2",params(("registry"=Uuid,Path),("space"=Uuid,Path),("tracker"=Uuid,Path),("task"=Uuid,Path),RegisteredReaderPage),responses((status=200,body=TaskDeploymentEvidencePage),(status=400),(status=403,description="Registered namespace reader required"),(status=503)))]
pub async fn deployment_evidence(
    State(state): State<Arc<AppState>>,
    Path((registry, space, tracker, task)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    Query(page): Query<RegisteredReaderPage>,
) -> Result<Json<TaskDeploymentEvidencePage>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let limit = page.limit(10)?;
    let offset = page.offset.unwrap_or_default();
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let owner = sqlx::query_scalar(
        "SELECT command->>'participant_instance_id' FROM forge_space_catalog
         WHERE registry_instance_id=$1 AND space_id=$2 AND state='active'",
    )
    .bind(registry)
    .bind(space)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| match error {
        sqlx::Error::RowNotFound => ApiError::forbidden(),
        other => ApiError::internal(other),
    })?;
    crate::namespace::confirm_space_owner(registry, space, owner)?;
    let forge_instance_id = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")?;
    let rows = sqlx::query_as::<_, TaskDeploymentCheck>(include_str!("task_deployments.sql"))
        .bind(tracker)
        .bind(registry)
        .bind(space)
        .bind(task)
        .bind(limit + 1)
        .bind(i64::from(offset))
        .fetch_all(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    let next_offset = (rows.len() > limit as usize)
        .then(|| offset.checked_add(limit as u32))
        .flatten();
    let mut items = Vec::new();
    let mut uncovered = std::collections::BTreeSet::new();
    for row in rows.into_iter().take(limit as usize) {
        let task = TaskRef {
            tracker_instance_id: tracker,
            task_id: task,
        };
        let (namespace_uid, deployment) = row
            .covered_deployment(&state.git.root, forge_instance_id, task)
            .await?;
        if let Some(deployment) = deployment {
            items.push(deployment);
        } else {
            uncovered.insert(namespace_uid);
        }
    }
    Ok(Json(TaskDeploymentEvidencePage {
        items,
        uncovered_namespace_uids: uncovered.into_iter().collect(),
        next_offset,
    }))
}

fn deployment_namespace(
    result: &serde_json::Value,
    operation: Uuid,
    commit: &str,
) -> Option<(Uuid, String)> {
    if !cicd_domain::image_build::valid_commit(commit) {
        return None;
    }
    // Both receipts come from Forge's immutable operation result after owner verification.
    let (uid, namespace) = match (
        result.get("deploymentObservation"),
        result.get("baseOperationObservation"),
    ) {
        (Some(observed), None) => {
            let observed: cicd_domain::helm_deploy::DeploymentObservation =
                serde_json::from_value(observed.clone()).ok()?;
            let receipt = observed.receipt?;
            if observed.phase != "deployed"
                || observed.source_commit != commit
                || receipt.source_commit != commit
                || receipt.namespace_uid != observed.namespace_uid
            {
                return None;
            }
            (receipt.namespace_uid, receipt.namespace)
        }
        (None, Some(observed)) => {
            let receipt = &observed["deliveryReceipt"]["receipt"];
            let target = &observed["target"];
            if observed["schema"] != "forge/base-operation-observation/v1"
                || observed["workspaceOperationId"] != operation.to_string()
                || observed["sourceCommit"] != commit
                || receipt["phase"] != "complete"
                || receipt["component"]["namespaceUid"] != target["namespaceUid"]
                || receipt["component"]["namespace"] != target["namespace"]
            {
                return None;
            }
            (
                serde_json::from_value(target["namespaceUid"].clone()).ok()?,
                target["namespace"].as_str()?.to_owned(),
            )
        }
        _ => return None,
    };
    (!uid.is_nil() && !namespace.trim().is_empty()).then_some((uid, namespace))
}

#[cfg(test)]
mod deployment_evidence_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn replacement_must_still_cover_the_task_commit() {
        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("repo.git");
        std::fs::create_dir(&repository).unwrap();
        let git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=Forge tests",
                    "-c",
                    "user.email=forge@example.invalid",
                ])
                .args(args)
                .current_dir(&repository)
                .output()
                .unwrap();
            assert!(result.status.success(), "{:?}", result.stderr);
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "--object-format=sha1"]);
        let tree = git(&["write-tree"]);
        let original = git(&["commit-tree", &tree, "-m", "Original task"]);
        let cumulative = git(&["commit-tree", &tree, "-p", &original, "-m", "Both tasks"]);
        let unrelated = git(&["commit-tree", &tree, "-m", "Unrelated task"]);
        let original_id = Uuid::new_v4();
        let stand = Uuid::new_v4();
        let repository_id = Uuid::new_v4();
        let observation = |id, commit: &str| {
            json!({"baseOperationObservation": {
                "schema": "forge/base-operation-observation/v1", "workspaceOperationId": id,
                "sourceCommit": commit, "target": {"namespaceUid": stand, "namespace": "integration"},
                "deliveryReceipt": {"receipt": {
                    "phase": "complete", "component": {"namespaceUid": stand, "namespace": "integration"}
                }}
            }})
        };
        for (replacement, expected) in [(cumulative, true), (unrelated, false)] {
            let current_id = Uuid::new_v4();
            let check = TaskDeploymentCheck {
                id: original_id,
                repository_id,
                repository_name: "test/repo".into(),
                storage_name: "repo".into(),
                source_commit: original.clone(),
                result: observation(original_id, &original),
                current_id: Some(current_id),
                current_repository_id: Some(repository_id),
                current_result: Some(observation(current_id, &replacement)),
                current_commit: Some(replacement.clone()),
                confirmed_at: Some(OffsetDateTime::now_utc()),
                stand_url: None,
            };
            let (namespace_uid, covered) = check
                .covered_deployment(
                    directory.path(),
                    Uuid::new_v4(),
                    TaskRef {
                        tracker_instance_id: Uuid::new_v4(),
                        task_id: Uuid::new_v4(),
                    },
                )
                .await
                .unwrap();
            assert_eq!(namespace_uid, stand);
            assert_eq!(
                covered.map(|evidence| (evidence.operation_id, evidence.source_commit)),
                expected.then_some((current_id, replacement))
            );
        }
    }

    #[test]
    fn base_evidence_needs_the_original_operation_and_commit() {
        let operation = Uuid::new_v4();
        let namespace = Uuid::new_v4();
        let commit = "a".repeat(40);
        let mut result = json!({"baseOperationObservation": {
            "schema":"forge/base-operation-observation/v1",
            "workspaceOperationId":operation,
            "sourceCommit":commit,
            "target":{"namespaceUid":namespace,"namespace":"integration"},
            "deliveryReceipt":{"receipt":{
                "phase":"complete",
                "component":{"namespaceUid":namespace,"namespace":"integration"}
            }}
        }});
        assert_eq!(
            deployment_namespace(&result, operation, &commit),
            Some((namespace, "integration".into()))
        );
        assert_eq!(deployment_namespace(&result, Uuid::new_v4(), &commit), None);
        assert_eq!(
            deployment_namespace(&result, operation, &"b".repeat(40)),
            None
        );
        let mut wrong_stand = result.clone();
        wrong_stand["baseOperationObservation"]["deliveryReceipt"]["receipt"]["component"]["namespaceUid"] =
            json!(Uuid::new_v4());
        assert_eq!(deployment_namespace(&wrong_stand, operation, &commit), None);
        result["deploymentObservation"] = json!({});
        assert_eq!(deployment_namespace(&result, operation, &commit), None);
        assert_eq!(
            deployment_namespace(&json!({"state":"succeeded"}), operation, &commit),
            None
        );
    }

    #[test]
    fn helm_evidence_uses_the_commit_and_namespace_confirmed_by_the_runner() {
        let operation = Uuid::new_v4();
        let namespace = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let lease = Uuid::new_v4();
        let pipeline = Uuid::new_v4();
        let commit = "a".repeat(40);
        let mut result = json!({"deploymentObservation": {
            "schema": "forge/kubernetes-deployment-observation/v1",
            "phase": "deployed",
            "deploymentId": operation,
            "pipelineId": pipeline,
            "attemptId": attempt,
            "leaseId": lease,
            "generation": 1,
            "sourceCommit": commit,
            "namespaceUid": namespace,
            "releaseRevision": 1,
            "receipt": {
                "schema": "forge/kubernetes-deployment/v1",
                "deploymentId": operation,
                "pipelineId": pipeline,
                "attemptId": attempt,
                "leaseId": lease,
                "generation": 1,
                "sourceCommit": commit,
                "cluster": "fixture",
                "namespace": "integration",
                "namespaceUid": namespace,
                "release": "backend",
                "releaseRevision": 1,
                "images": {},
                "healthStatus": 200,
                "healthTransport": "https"
            }
        }});
        assert_eq!(
            deployment_namespace(&result, operation, &commit),
            Some((namespace, "integration".into()))
        );
        result["deploymentObservation"]["receipt"]["sourceCommit"] = json!("b".repeat(40));
        assert_eq!(deployment_namespace(&result, operation, &commit), None);
    }
}

#[utoipa::path(get,operation_id="forge_task_pull_evidence",path="/api/v2/spaces/{registry}/{space}/task-evidence/{tracker}/{task}",tag="spaces-v2",params(("registry"=Uuid,Path),("space"=Uuid,Path),("tracker"=Uuid,Path),("task"=Uuid,Path),crate::repository_catalog::RegisteredReaderPage),responses((status=200,body=TaskDeliveryEvidencePage)))]
pub async fn evidence(
    State(state): State<Arc<AppState>>,
    Path((registry_instance_id, space_id, tracker, task)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    Query(query): Query<crate::repository_catalog::RegisteredReaderPage>,
) -> Result<Json<TaskDeliveryEvidencePage>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let limit = query.limit(10)?;
    let offset = i64::from(query.offset.unwrap_or(0));
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let owner: Option<String> = sqlx::query_scalar(
        "SELECT command->>'participant_instance_id' FROM forge_space_catalog
         WHERE registry_instance_id=$1 AND space_id=$2",
    )
    .bind(registry_instance_id)
    .bind(space_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .flatten();
    if owner.is_none() {
        return Err(ApiError::forbidden());
    }
    crate::namespace::confirm_space_owner(registry_instance_id, space_id, owner.clone())?;
    let space = pdlc_shared::space_access::SpaceRef {
        registry_instance_id,
        space_id,
    };
    const SCOPE: &str =
        "FROM pull_task_links l JOIN pull_requests p ON p.id=l.pull_request_id
         JOIN repository_catalog r ON r.id=l.repository_id
         LEFT JOIN git_groups g ON g.id=r.group_id
         LEFT JOIN forge_space_catalog c ON c.group_id=r.group_id
         WHERE l.tracker_instance_id=$1 AND l.task_id=$2 AND l.registry_instance_id=$3 AND l.namespace_id=$4";
    let (count, invalid): (i64, i64) = sqlx::query_as(&format!(
        "SELECT count(*),count(*) FILTER (WHERE c.registry_instance_id IS DISTINCT FROM $3
          OR c.space_id IS DISTINCT FROM $4) {SCOPE}"
    ))
    .bind(tracker)
    .bind(task)
    .bind(registry_instance_id)
    .bind(space_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    if invalid != 0 {
        return Err(ApiError::service_unavailable(
            "invalid_task_link_projection",
        ));
    }
    let total = u64::try_from(count)
        .map_err(|_| ApiError::service_unavailable("invalid_task_link_count"))?;
    let rows = if offset < count {
        sqlx::query(&format!(
            "SELECT p.id,p.number,p.title,p.status,p.merge_commit_sha,l.source_commit_sha,l.repository_id,
                    g.slug||'/'||r.slug AS repository_name,
                    c.command->>'participant_instance_id' AS participant_instance_id {SCOPE}
             ORDER BY p.created_at DESC,p.id LIMIT $5 OFFSET $6"
        ))
        .bind(tracker).bind(task).bind(registry_instance_id).bind(space_id)
        .bind(limit).bind(offset).fetch_all(&mut *tx).await.map_err(ApiError::internal)?
    } else {
        Vec::new()
    };
    let instance = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")?;
    let mut items = Vec::new();
    for row in rows {
        crate::namespace::confirm_space_owner(
            registry_instance_id,
            space_id,
            row.get("participant_instance_id"),
        )?;
        let repository: Uuid = row.get("repository_id");
        let mut commits = vec![row.get::<String, _>("source_commit_sha")];
        if let Some(merge) = row.get::<Option<String>, _>("merge_commit_sha") {
            if !commits.contains(&merge) {
                commits.push(merge);
            }
        }
        let checks=sqlx::query("SELECT pl.id,pl.commit_sha,pl.status FROM pipelines pl JOIN projects p ON p.id=pl.project_id WHERE p.repository_id=$1 AND pl.commit_sha=ANY($2) ORDER BY pl.created_at DESC,pl.id LIMIT 5").bind(repository).bind(&commits).fetch_all(&mut *tx).await.map_err(ApiError::internal)?.into_iter().map(|row| RepositoryCheckRef {pipeline_id:row.get("id"),commit_sha:row.get("commit_sha"),status:row.get("status")}).collect();
        items.push(TaskPullEvidence {
            space: space.clone(),
            repository: RepositoryRef {
                forge_instance_id: instance,
                repository_id: repository,
            },
            repository_name: row
                .try_get("repository_name")
                .map_err(|_| ApiError::service_unavailable("invalid_task_link_projection"))?,
            pull_request_id: row.get("id"),
            number: row.get("number"),
            title: row.get("title"),
            status: row.get("status"),
            commits,
            checks,
        });
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::namespace::confirm_space_owner(registry_instance_id, space_id, owner)?;
    Ok(Json(TaskDeliveryEvidencePage { items, total }))
}
