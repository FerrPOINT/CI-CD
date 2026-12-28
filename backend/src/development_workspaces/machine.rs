//! Native agent access through project membership and assignment-scoped workspace operations.
use super::{
    assignment::{AssignmentAccess, WorkspaceAssignment, machine_action},
    catalog, tracker,
};
use crate::{
    api::{ApiError, AppState},
    git_host::{DeadlineError, GitDeadline},
    request_identity::VerifiedRequestIdentity,
};
use cicd_app::auth::AccessClaims;
use cicd_domain::development_workspace::WorkspaceAction;
use cicd_infra::development_workspace::{self as store, Workspace};
use pdlc_auth_core::service_bridge::{VerifiedCentralToken, VerifiedSubjectKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgExecutor, PgPool};
use std::future::Future;
use uuid::Uuid;

tokio::task_local! { static CREATION: (Uuid, GitDeadline); }

pub(crate) fn creation_for(variables: &Value) -> Option<PipelineCreation> {
    let (operation, clock) = CREATION.try_with(|permit| *permit).ok()?;
    (clock.require().is_ok()
        && variables["development_workspace_operation_id"] == operation.to_string())
    .then(|| PipelineCreation {
        operation,
        clock,
        workspace: variables["development_workspace_id"]
            .as_str()
            .and_then(canonical),
    })
}

pub(super) async fn with_creation<T>(
    operation: Uuid,
    clock: GitDeadline,
    future: impl Future<Output = T>,
) -> T {
    CREATION.scope((operation, clock), future).await
}

pub(crate) fn creation_clock() -> Option<GitDeadline> {
    CREATION.try_with(|(_, clock)| *clock).ok()
}

pub(crate) struct PipelineCreation {
    operation: Uuid,
    clock: GitDeadline,
    workspace: Option<Uuid>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PipelineBindingError {
    #[error("workspace pipeline authority denied")]
    Denied,
    #[error("workspace_machine_pipeline_binding_changed")]
    Changed,
    #[error(transparent)]
    Deadline(#[from] DeadlineError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

impl PipelineCreation {
    pub(crate) async fn bind(
        self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        pipeline: Uuid,
    ) -> Result<(), PipelineBindingError> {
        if self.operation.is_nil() {
            return Err(PipelineBindingError::Denied);
        }
        self.clock
            .require()
            .map_err(|_| PipelineBindingError::Denied)?;
        let workspace = self.workspace.ok_or(PipelineBindingError::Denied)?;
        self.clock.bind_commit_clock(tx).await?;
        if !store::bind_native_pipeline(tx, self.operation, workspace, pipeline).await? {
            return Err(PipelineBindingError::Changed);
        }
        Ok(())
    }
}

fn canonical(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
}

enum Target {
    Identity,
    TaskPulls,
    Repository(Uuid),
    RepositoryComment(Uuid),
    Storage,
    Project(Uuid),
    Workspace(Uuid),
    StandComponent(Uuid),
    Pipeline(Uuid),
    Job(Uuid),
    Artifact(Uuid),
}

/// Workspace operations retain assignment checks; PR and ready CI reads use project membership.
fn target(method: &str, path: &str) -> Option<Target> {
    let parts: Vec<_> = path.strip_prefix("/api/v1/")?.split('/').collect();
    match parts.as_slice() {
        ["auth", "principal"] if method == "GET" => Some(Target::Identity),
        ["task-pulls"] if method == "GET" => Some(Target::TaskPulls),
        ["catalog", "repositories", repository] if method == "GET" => {
            Some(Target::Repository(canonical(repository)?))
        }
        ["catalog", "repositories", repository, "pulls"] if matches!(method, "GET" | "POST") => {
            Some(Target::Repository(canonical(repository)?))
        }
        ["catalog", "repositories", repository, "pulls", number]
            if method == "GET" && number.parse::<u32>().is_ok_and(|n| n > 0) =>
        {
            Some(Target::Repository(canonical(repository)?))
        }
        [
            "catalog",
            "repositories",
            repository,
            "pulls",
            number,
            operation,
        ] if number.parse::<u32>().is_ok_and(|n| n > 0)
            && ((method == "GET"
                && matches!(
                    *operation,
                    "review-context" | "patch" | "comments" | "checks" | "tasks"
                ))
                || (method == "POST" && *operation == "comments")) =>
        {
            let repository = canonical(repository)?;
            Some(if method == "POST" {
                Target::RepositoryComment(repository)
            } else {
                Target::Repository(repository)
            })
        }
        ["repos", _storage, operation]
            if (method == "GET"
                && matches!(
                    *operation,
                    "tree" | "blob" | "compare" | "refs" | "commits" | "task" | "pulls"
                ))
                || (method == "POST" && *operation == "pulls") =>
        {
            Some(Target::Storage)
        }
        ["repos", _storage, "pulls", number, "action"]
            if method == "POST" && number.parse::<u32>().is_ok_and(|n| n > 0) =>
        {
            Some(Target::Storage)
        }
        [
            "catalog",
            "repositories",
            repository,
            "pulls",
            number,
            "action",
        ] if method == "POST" && number.parse::<u32>().is_ok_and(|n| n > 0) => {
            Some(Target::Repository(canonical(repository)?))
        }
        [
            "projects",
            id,
            "development-workspaces" | "development-workspace-profiles" | "environments",
        ] if method == "GET" => Some(Target::Project(canonical(id)?)),
        ["development-workspaces", id] if method == "GET" => {
            Some(Target::Workspace(canonical(id)?))
        }
        ["development-workspaces", id, "operations"] if matches!(method, "GET" | "POST") => {
            Some(Target::Workspace(canonical(id)?))
        }
        ["development-workspaces", id, "operations", operation]
            if method == "GET" && canonical(operation).is_some() =>
        {
            Some(Target::Workspace(canonical(id)?))
        }
        ["environments", id] if method == "PATCH" => Some(Target::StandComponent(canonical(id)?)),
        ["pipelines", id] if method == "GET" => Some(Target::Pipeline(canonical(id)?)),
        ["jobs", id] if method == "GET" => Some(Target::Job(canonical(id)?)),
        ["jobs", id, "logs" | "attempts" | "artifacts"] if method == "GET" => {
            Some(Target::Job(canonical(id)?))
        }
        ["jobs", id, "logs", "page"] if method == "GET" => Some(Target::Job(canonical(id)?)),
        ["jobs", id, "attempts", attempt, "logs"]
            if method == "GET" && canonical(attempt).is_some() =>
        {
            Some(Target::Job(canonical(id)?))
        }
        ["jobs", id, "attempts", attempt, "logs", "page"]
            if method == "GET" && canonical(attempt).is_some() =>
        {
            Some(Target::Job(canonical(id)?))
        }
        ["artifacts", id, "download"] if method == "GET" => Some(Target::Artifact(canonical(id)?)),
        _ => None,
    }
}

pub(crate) fn repository_path(method: &str, path: &str) -> bool {
    matches!(target(method, path), Some(Target::Storage))
}

pub(crate) fn handles(method: &str, path: &str) -> bool {
    target(method, path).is_some()
}

pub(crate) fn principal(identity: &VerifiedRequestIdentity) -> bool {
    identity.claims.role == "service_account"
        && identity
            .central
            .as_ref()
            .is_some_and(|v| v.subject_kind == VerifiedSubjectKind::Agent)
}

fn require_token(verified: &VerifiedCentralToken, write: bool) -> Result<Uuid, ApiError> {
    let ctx = &verified.context;
    if !verified.lifetime.is_current()
        || verified.subject_kind != VerifiedSubjectKind::Agent
        || ctx.session_id.is_some()
        || !pdlc_auth_core::is_personal_token(&ctx.token)
        || !ctx.has_scope(if write { "ci-cd:write" } else { "ci-cd:read" })
        || crate::namespace::registered_machine(&ctx.user_id)
        || crate::delegated_credentials::has_grant(ctx)
    {
        return Err(ApiError::forbidden());
    }
    canonical(&ctx.user_id).ok_or_else(ApiError::forbidden)
}

async fn project_access(
    database: impl PgExecutor<'_>,
    actor: Uuid,
    project: Uuid,
    write: bool,
) -> Result<(), ApiError> {
    let allowed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM project_memberships m JOIN users u ON u.id=m.user_id WHERE m.project_id=$1 AND m.user_id=$2 AND u.enabled AND u.role='service_account' AND (NOT $3 OR m.role IN ('developer','maintainer')))")
        .bind(project).bind(actor).bind(write).fetch_one(database).await.map_err(ApiError::internal)?;
    if allowed {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

pub(crate) async fn authenticate(
    pool: &PgPool,
    verified: VerifiedCentralToken,
    method: &str,
    path: &str,
    decoded_repository: Option<&str>,
) -> Result<VerifiedRequestIdentity, ApiError> {
    let selected = target(method, path).ok_or_else(ApiError::forbidden)?;
    let subject = require_token(&verified, method != "GET")?;
    let actor: Option<(Uuid, String, bool)> =
        sqlx::query_as("SELECT id,role,enabled FROM users WHERE central_sub=$1")
            .bind(subject.to_string())
            .fetch_optional(pool)
            .await
            .map_err(ApiError::internal)?;
    let actor = match actor {
        Some((id, kind, true)) if kind == "service_account" => id,
        Some(_) => return Err(ApiError::forbidden()),
        None => {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO users(id,username,role,enabled,central_sub) VALUES($1,$2,'service_account',true,$3) ON CONFLICT(central_sub) WHERE central_sub IS NOT NULL DO NOTHING")
                .bind(id).bind(format!("machine-{}",subject.simple())).bind(subject.to_string()).execute(pool).await.map_err(ApiError::internal)?;
            let (id, kind, enabled): (Uuid, String, bool) =
                sqlx::query_as("SELECT id,role,enabled FROM users WHERE central_sub=$1")
                    .bind(subject.to_string())
                    .fetch_one(pool)
                    .await
                    .map_err(ApiError::internal)?;
            if kind != "service_account" || !enabled {
                return Err(ApiError::forbidden());
            }
            id
        }
    };
    let project = match selected {
        Target::Identity | Target::TaskPulls => None,
        Target::Repository(repository) => {
            repository_access(pool, actor, repository, method != "GET").await?;
            None
        },
        Target::RepositoryComment(repository) => {
            repository_access(pool, actor, repository, false).await?;
            None
        },
        Target::Storage => {
            let storage = decoded_repository.ok_or_else(ApiError::forbidden)?;
            let repository = crate::repository_catalog::resolve_hosted(pool, storage).await?.id;
            repository_access(pool, actor, repository, method != "GET").await?;
            None
        },
        Target::Project(id) => Some(id),
        Target::Workspace(id) => Some(sqlx::query_scalar("SELECT project_id FROM development_workspaces WHERE id=$1")
            .bind(id).fetch_optional(pool).await.map_err(ApiError::internal)?.ok_or_else(ApiError::not_found)?),
        Target::StandComponent(id) => Some(sqlx::query_scalar("SELECT project_id FROM environments WHERE id=$1 AND purpose='stand_component'")
            .bind(id).fetch_optional(pool).await.map_err(ApiError::internal)?.ok_or_else(ApiError::forbidden)?),
        Target::Pipeline(id) => Some(sqlx::query_scalar("SELECT project_id FROM pipelines WHERE id=$1")
            .bind(id).fetch_optional(pool).await.map_err(ApiError::internal)?.ok_or_else(ApiError::forbidden)?),
        Target::Job(id) => Some(sqlx::query_scalar("SELECT p.project_id FROM jobs j JOIN stages s ON s.id=j.stage_id JOIN pipelines p ON p.id=s.pipeline_id WHERE j.id=$1")
            .bind(id).fetch_optional(pool).await.map_err(ApiError::internal)?.ok_or_else(ApiError::forbidden)?),
        Target::Artifact(id) => Some(sqlx::query_scalar("SELECT p.project_id FROM artifacts a JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id JOIN pipelines p ON p.id=s.pipeline_id WHERE a.id=$1")
            .bind(id).fetch_optional(pool).await.map_err(ApiError::internal)?.ok_or_else(ApiError::forbidden)?),
    };
    if let Some(project) = project {
        project_access(pool, actor, project, method != "GET").await?;
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let claims = AccessClaims {
        sub: actor,
        sid: None,
        token_id: None,
        token_project_id: project,
        token_scopes: verified.context.scopes.iter().cloned().collect(),
        role: "service_account".into(),
        service_account_name: Some(format!("central:{subject}")),
        ver: 0,
        iat: now,
        exp: verified.lifetime.local_valid_until(),
    };
    Ok(VerifiedRequestIdentity {
        claims,
        central: Some(verified),
        product_personal: None,
    })
}

pub(crate) async fn repository_access(
    database: impl PgExecutor<'_>,
    actor: Uuid,
    repository: Uuid,
    write: bool,
) -> Result<(), ApiError> {
    repository_membership(database, repository, actor, write, None).await
}

// Repository metadata uses direct configuration membership or an exact current
// Tracker repository link in a workspace for which the actor holds membership.
async fn repository_membership(
    db: impl PgExecutor<'_>,
    repository: Uuid,
    actor: Uuid,
    write: bool,
    commit_subject: Option<Uuid>,
) -> Result<(), ApiError> {
    let select = "SELECT p.repository_id=r.id AS direct,w.tracker_instance_id,w.tracker_project_id,
          c.registry_instance_id,c.space_id FROM repository_catalog r
        LEFT JOIN git_groups g ON g.id=r.group_id
        LEFT JOIN forge_space_catalog c ON c.group_id=g.id AND c.state='active'
        JOIN repository_catalog anchor ON anchor.id=r.id OR anchor.group_id=r.group_id
        JOIN projects p ON p.repository_id=anchor.id
        JOIN project_memberships m ON m.project_id=p.id
        JOIN users u ON u.id=m.user_id
        LEFT JOIN development_workspaces w ON w.project_id=p.id AND w.repository_id=anchor.id AND w.retired_at IS NULL
        WHERE r.id=$1 AND m.user_id=$2 AND u.enabled AND u.role='service_account'
          AND r.ready AND (g.namespace_managed IS DISTINCT FROM true OR forge_effective_group_state(g.id)='active')
          AND (p.repository_id=r.id OR (w.id IS NOT NULL AND c.group_id IS NOT NULL))
          AND (NOT $3 OR m.role IN ('developer','maintainer'))
          AND ($4::text IS NULL OR u.central_sub=$4)
        ORDER BY direct DESC,p.id";
    let statement;
    let query = if commit_subject.is_some() {
        statement = format!("{select} FOR SHARE OF r,p,m,u");
        statement.as_str()
    } else {
        select
    };
    let memberships: Vec<(bool, Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as(query)
            .bind(repository)
            .bind(actor)
            .bind(write)
            .bind(commit_subject.map(|id| id.to_string()))
            .fetch_all(db)
            .await
            .map_err(ApiError::internal)?;
    for (direct, tracker, project, registry, space) in memberships {
        if direct {
            return Ok(());
        }
        let (
            Some(tracker_instance_id),
            Some(project_id),
            Some(registry_instance_id),
            Some(space_id),
        ) = (tracker, project, registry, space)
        else {
            return Err(ApiError::forbidden());
        };
        let allowed = tracker::project_repositories(
            &pdlc_shared::space_access::SpaceRef {
                registry_instance_id,
                space_id,
            },
            pdlc_shared::space_access::ProjectRef {
                tracker_instance_id,
                project_id,
            },
        )
        .await?;
        if allowed.contains(&repository) {
            return Ok(());
        }
    }
    Err(ApiError::forbidden())
}

/// Reuse native identity, project membership and the original request clock at COMMIT.
/// This is a PR metadata write, never workspace execution or a human Space permit.
pub(crate) async fn lock_repository(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    storage: &str,
    identity: &VerifiedRequestIdentity,
    code_write: bool,
) -> Result<GitDeadline, ApiError> {
    let verified = identity.central.as_ref().ok_or_else(ApiError::forbidden)?;
    let subject = require_token(verified, true)?;
    let repository = sqlx::query_scalar("SELECT id FROM repository_catalog WHERE storage_name=$1")
        .bind(storage)
        .fetch_optional(&mut **tx)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::forbidden)?;
    repository_membership(
        &mut **tx,
        repository,
        identity.claims.sub,
        code_write,
        Some(subject),
    )
    .await?;
    let clock = GitDeadline::identity(verified);
    clock.bind_commit_clock(tx).await?;
    Ok(clock)
}

pub(crate) struct MergeSession {
    pub(crate) clock: GitDeadline,
    workspace: Workspace,
    assignment: WorkspaceAssignment,
    space: pdlc_shared::space_access::SpaceRef,
}

impl MergeSession {
    pub(crate) async fn tested_head(
        &self,
        pr: &crate::pulls::PullRequest,
    ) -> Result<String, ApiError> {
        let (assignment, _, candidate, repository_ids) = tracker::read_assignment(
            &self.space,
            &self.workspace,
            self.assignment.task_id,
            self.assignment.machine_subject,
            AssignmentAccess::Active,
        )
        .await?;
        assignment.require_same(&self.assignment)?;
        if !pr.repository_id.is_some_and(|id| repository_ids.contains(&id)) {
            return Err(ApiError::forbidden());
        }
        candidate
            .and_then(|pulls| {
                pulls.into_iter().find(|pull| {
                    pull.pull_request_id == pr.id && Some(pull.repository_id) == pr.repository_id
                })
            })
            .map(|pull| pull.head_sha)
            .ok_or_else(ApiError::forbidden)
    }
}

pub(crate) async fn lock_merge_session(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    pr: &crate::pulls::PullRequest,
    identity: &VerifiedRequestIdentity,
    repository_path: &std::path::Path,
) -> Result<MergeSession, ApiError> {
    let verified = identity.central.as_ref().ok_or_else(ApiError::forbidden)?;
    let subject = require_token(verified, true)?;
    let (Some(repository), Some(task), Some(tracker)) = (
        pr.repository_id,
        pr.primary_task_id,
        pr.primary_tracker_instance_id,
    ) else {
        return Err(ApiError::forbidden());
    };
    let id: Uuid = sqlx::query_scalar(
        "SELECT w.id FROM development_workspaces w
         JOIN development_workspace_sessions s ON s.workspace_id=w.id
         JOIN repository_catalog primary_repo ON primary_repo.id=w.repository_id
         JOIN repository_catalog target_repo ON target_repo.id=$1 AND target_repo.group_id=primary_repo.group_id
         JOIN project_memberships m ON m.project_id=w.project_id AND m.user_id=s.actor_id
         JOIN users u ON u.id=s.actor_id
         WHERE w.tracker_instance_id=$2 AND s.task_id=$3
           AND (w.repository_id=$1
             OR (s.sources=w.sources
               AND s.sources @> jsonb_build_array(jsonb_build_object('repository_id',$1::uuid))))
           AND s.actor_id=$4 AND s.owner_subject=$5 AND s.ended_at IS NULL
           AND w.retired_at IS NULL AND m.role IN ('developer','maintainer')
           AND u.enabled AND u.role='service_account' AND u.central_sub=$6
         FOR SHARE OF w,s,m,u,target_repo",
    )
    .bind(repository)
    .bind(tracker)
    .bind(task)
    .bind(identity.claims.sub)
    .bind(subject)
    .bind(subject.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::forbidden)?;
    let workspace = store::workspace(&mut **tx, id)
        .await
        .map_err(super::error)?;
    let saved =
        owned_session_assignment(tx, &workspace, identity.claims.sub, subject, None).await?;
    let (source, target) = (branch_ref(&pr.source_branch), branch_ref(&pr.target_branch));
    let target_matches = if workspace.repository_id == repository {
        saved.source["base_ref"].as_str() == Some(target.as_str())
    } else {
        crate::registered_source::default_branch(repository_path).await? == target
    };
    if !saved.is_devops()
        || saved.source["candidate_ref"].as_str() != Some(source.as_str())
        || !target_matches
    {
        return Err(ApiError::forbidden());
    }
    let group = catalog::project_source_group(&mut **tx, repository).await?;
    let clock = GitDeadline::identity(verified);
    clock.bind_commit_clock(tx).await?;
    Ok(MergeSession {
        clock,
        workspace,
        assignment: saved,
        space: group.space,
    })
}

fn branch_ref(branch: &str) -> String {
    format!(
        "refs/heads/{}",
        branch.strip_prefix("refs/heads/").unwrap_or(branch)
    )
}

/// Current machines use only their explicitly published Check executor.
pub(super) fn require_pipeline(
    action: &WorkspaceAction,
    plan: &Value,
    profile: &Value,
) -> Result<(), ApiError> {
    if plan.get("baseResourceTarget").is_some() {
        return super::base_delivery::require_action(action, plan, profile);
    }
    if let WorkspaceAction::Check {
        recipe,
        source_pipeline_id: None,
        ..
    } = action
        && let Some(check) = profile["checks"].as_array().and_then(|checks| {
            checks
                .iter()
                .find(|check| check["key"] == *recipe && check["executor"] == "forge-build")
        })
    {
        return super::catalog::validate_publication_recipe(check, &plan["pipeline"]);
    }
    let Some(jobs) = plan["pipeline"]["jobs"].as_object() else {
        return Ok(());
    };
    let typed = jobs
        .values()
        .any(|job| job.get("image_publish").is_some() || job.get("helm_deploy").is_some());
    if !typed {
        return Ok(());
    }
    if let WorkspaceAction::Check {
        source_pipeline_id: Some(source),
        ..
    } = action
        && !source.is_nil()
        && jobs.len() == 1
        && jobs.values().all(|job| {
            job.get("image_publish").is_none()
                && job["helm_deploy"]["source_pipeline_id"] == source.to_string()
        })
    {
        return Ok(());
    }
    Err(ApiError::forbidden())
}

// No Debug: the ciphertext and decrypted bearer must never enter API DTOs/logs.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Credential {
    workspace: Uuid,
    operation: Uuid,
    actor: Uuid,
    subject: Uuid,
    issuer: String,
    assignment: WorkspaceAssignment,
    token: String,
}

pub(super) async fn seal(
    state: &AppState,
    workspace: &Workspace,
    operation: Uuid,
    identity: &VerifiedRequestIdentity,
    action: &WorkspaceAction,
) -> Result<Value, ApiError> {
    if !principal(identity) || !machine_action(action) {
        return Err(ApiError::forbidden());
    }
    let verified = identity.central.as_ref().ok_or_else(ApiError::forbidden)?;
    let subject = require_token(verified, true)?;
    let pool = super::pool(state)?;
    project_access(pool, identity.claims.sub, workspace.project_id, true).await?;
    let space = super::workspace_space(pool, workspace.repository_id).await?;
    let access = AssignmentAccess::for_action(action);
    let mut connection = pool.acquire().await.map_err(ApiError::internal)?;
    let (assignment, preparation, repository_ids) =
        if let AssignmentAccess::OwnedSession(session) = access {
            (
                owned_session_assignment(
                    &mut connection,
                    workspace,
                    identity.claims.sub,
                    subject,
                    Some(session),
                )
                .await?,
                None,
                Default::default(),
            )
        } else {
            let saved = if matches!(action, WorkspaceAction::BeginSession { .. }) {
                None
            } else {
                Some(
                    owned_session_assignment(
                        &mut connection,
                        workspace,
                        identity.claims.sub,
                        subject,
                        None,
                    )
                    .await?,
                )
            };
            let task = if let WorkspaceAction::BeginSession { task } = action {
                tracker::read_task(
                    &state.config.sdlc_workspace.tracker_owner,
                    &space,
                    workspace.tracker_instance_id,
                    workspace.tracker_project_id,
                    task,
                )
                .await?
                .0
            } else {
                saved.as_ref().ok_or_else(ApiError::forbidden)?.task_id
            };
            let (assignment, preparation, _, repository_ids) =
                tracker::read_assignment(&space, workspace, task, subject, access).await?;
            if let Some(saved) = saved {
                assignment.require_same(&saved)?;
            }
            (assignment, preparation, repository_ids)
        };
    assignment.require_action(action, &workspace.profile)?;
    require_current_sources(action, workspace, &repository_ids)?;
    if let Some(preparation) = preparation {
        require_preparation_source(
            &mut connection,
            workspace.id,
            &assignment,
            &preparation,
            operation,
            action,
        )
        .await?;
        require_preparation_checkout(
            &state.git.root,
            &mut connection,
            workspace,
            &assignment,
            &preparation,
            operation,
            action,
        )
        .await?;
    }
    let credential = Credential {
        workspace: workspace.id,
        operation,
        actor: identity.claims.sub,
        subject,
        issuer: verified.issuer.clone(),
        assignment,
        token: verified.context.token.clone(),
    };
    let plain = serde_json::to_string(&credential).map_err(|_| ApiError::forbidden())?;
    let encrypted =
        crate::platform::encrypt_secret(&plain, &state.config.secrets).map_err(|_| {
            ApiError::service_unavailable("workspace_machine_credential_storage_unavailable")
        })?;
    identity.original_deadline()?;
    Ok(json!({"sealed":encrypted}))
}

pub(super) struct Confirmed {
    pub assignment: WorkspaceAssignment,
    pub clock: GitDeadline,
    pub(super) source_group: Uuid,
    pub(super) repository_ids: std::collections::BTreeSet<Uuid>,
    pub(super) preparation: Option<super::assignment::WorkspacePreparation>,
}

pub(super) fn prepared_source_ids(
    workspace: &Workspace,
) -> Result<std::collections::BTreeSet<Uuid>, ApiError> {
    let sources: Vec<cicd_domain::development_workspace::SelectedSource> =
        serde_json::from_value(workspace.sources.clone())
            .map_err(|_| ApiError::conflict("workspace_source_bindings_invalid"))?;
    Ok(sources
        .into_iter()
        .map(|source| source.repository_id)
        .collect())
}

fn require_current_sources(
    action: &WorkspaceAction,
    workspace: &Workspace,
    repository_ids: &std::collections::BTreeSet<Uuid>,
) -> Result<(), ApiError> {
    let selected: std::collections::BTreeSet<Uuid> = match action {
        WorkspaceAction::Prepare { sources, .. } => {
            sources.iter().map(|source| source.repository_id).collect()
        }
        WorkspaceAction::Check { .. } | WorkspaceAction::Build { .. } => {
            prepared_source_ids(workspace)?
        }
        _ => return Ok(()),
    };
    if selected != *repository_ids {
        return Err(ApiError::conflict("workspace_source_bindings_mismatch"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn verify(
    connection: &mut PgConnection,
    workspace: &Workspace,
    operation: Uuid,
    actor: Uuid,
    subject: Uuid,
    action: &WorkspaceAction,
    plan: &Value,
    secrets: &crate::config::SecretsConfig,
) -> Result<Confirmed, ApiError> {
    if !machine_action(action) {
        return Err(ApiError::forbidden());
    }
    require_pipeline(action, plan, &workspace.profile)?;
    let encrypted = plan["developerAuthority"]["sealed"]
        .as_str()
        .filter(|s| s.len() < 65536)
        .ok_or_else(ApiError::forbidden)?;
    let plain =
        crate::platform::decrypt_secret(encrypted, secrets).map_err(|_| ApiError::forbidden())?;
    let credential: Credential = serde_json::from_str(&plain).map_err(|_| ApiError::forbidden())?;
    if credential.workspace != workspace.id
        || credential.operation != operation
        || credential.actor != actor
        || credential.subject != subject
    {
        return Err(ApiError::forbidden());
    }
    credential
        .assignment
        .require_action(action, &workspace.profile)?;
    let verified = crate::central_auth::try_verified_central(&credential.token)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    if require_token(&verified, true)? != subject || verified.issuer != credential.issuer {
        return Err(ApiError::forbidden());
    }
    let proof = confirm_identity(
        connection,
        workspace,
        actor,
        verified,
        &credential.assignment,
        true,
        AssignmentAccess::for_action(action),
    )
    .await?;
    require_current_sources(action, workspace, &proof.repository_ids)?;
    if let Some(preparation) = &proof.preparation {
        require_preparation_source(
            connection,
            workspace.id,
            &proof.assignment,
            preparation,
            operation,
            action,
        )
        .await?;
    }
    Ok(proof)
}

fn checkpoint_source<'a>(
    assignment: &WorkspaceAssignment,
    preparation: &super::assignment::WorkspacePreparation,
    action: &'a WorkspaceAction,
) -> Result<Option<&'a cicd_domain::development_workspace::SelectedSource>, ApiError> {
    let WorkspaceAction::Prepare { sources, local } = action else {
        return Ok(None);
    };
    let mut primary = sources
        .iter()
        .filter(|source| assignment.source["repository_id"] == source.repository_id.to_string());
    let source = primary
        .next()
        .filter(|_| primary.next().is_none())
        .ok_or_else(ApiError::forbidden)?;
    if preparation
        .commit
        .as_deref()
        .is_none_or(|commit| source.commit == commit)
    {
        return Ok(None);
    }
    if !assignment.is_developer()
        || !local
            .repositories
            .iter()
            .any(|repo| repo.key == source.key && repo.commit == source.commit && !repo.dirty)
    {
        return Err(ApiError::forbidden());
    }
    Ok(Some(source))
}

fn require_checkpoint_session(
    proof: &Value,
    workspace: Uuid,
    assignment: &WorkspaceAssignment,
) -> Result<(), ApiError> {
    let current = &proof["current"];
    let previous = &proof["previous"];
    let begin = &proof["begin"];
    let close = &proof["close"];
    if proof["unresolved"] != false
        || current["workspace_id"] != workspace.to_string()
        || current["task_id"] != assignment.task_id.to_string()
        || !current["ended_at"].is_null()
        || current["machine_assignment"]
            != serde_json::to_value(assignment).map_err(|_| ApiError::forbidden())?
        || previous["workspace_id"] != workspace.to_string()
        || previous["task_id"] != assignment.task_id.to_string()
        || previous["ended_at"].as_str().is_none()
        || previous["id"] == current["id"]
        || begin["id"] != previous["id"]
        || begin["workspace_id"] != workspace.to_string()
        || begin["request"]["action"] != "begin_session"
        || begin["request"]["task"] != assignment.task_id.to_string()
        || begin["state"] != "succeeded"
        || begin["result"]["state"] != "succeeded"
        || begin["result"]["sessionId"] != previous["id"]
        || close["workspace_id"] != workspace.to_string()
        || !matches!(
            close["request"]["action"].as_str(),
            Some("end_session" | "recover_session")
        )
        || close["request"]["session_id"] != previous["id"]
        || close["state"] != "succeeded"
        || close["result"]["state"] != "succeeded"
        || close["result"]["sessionId"] != previous["id"]
    {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

async fn require_preparation_source(
    connection: &mut PgConnection,
    workspace: Uuid,
    assignment: &WorkspaceAssignment,
    preparation: &super::assignment::WorkspacePreparation,
    operation: Uuid,
    action: &WorkspaceAction,
) -> Result<(), ApiError> {
    if checkpoint_source(assignment, preparation, action)?.is_none() {
        return Ok(());
    }
    require_preceding_checkpoint(connection, workspace, assignment, operation).await
}

async fn require_preceding_checkpoint(
    connection: &mut PgConnection,
    workspace: Uuid,
    assignment: &WorkspaceAssignment,
    operation: Uuid,
) -> Result<(), ApiError> {
    // Profile adoption invalidates preparation, not the closed task session.
    // Select the actual preceding session, so a foreign or unknown one cannot
    // be skipped by searching only for an older matching task.
    let proof: Value = sqlx::query_scalar(
        "WITH own AS (SELECT * FROM development_workspace_sessions WHERE workspace_id=$1 AND ended_at IS NULL),
         previous AS (SELECT * FROM development_workspace_sessions WHERE workspace_id=$1 AND id<>(SELECT id FROM own)
                      ORDER BY started_at DESC,id DESC LIMIT 1)
         SELECT json_build_object(
           'current',(SELECT row_to_json(s) FROM own s),
           'previous',(SELECT row_to_json(s) FROM previous s),
           'begin',(SELECT row_to_json(o) FROM development_workspace_operations o WHERE workspace_id=$1 AND id=(SELECT id FROM previous)),
           'close',(SELECT row_to_json(o) FROM development_workspace_operations o WHERE workspace_id=$1
                    AND request->>'action' IN ('end_session','recover_session') AND request->>'session_id'=(SELECT id::text FROM previous)
                    ORDER BY created_at DESC,id DESC LIMIT 1),
           'unresolved',EXISTS(SELECT 1 FROM development_workspace_operations WHERE workspace_id=$1 AND id<>$2
                               AND state IN ('queued','running','unknown')))"
    ).bind(workspace).bind(operation).fetch_one(connection).await.map_err(ApiError::internal)?;
    require_checkpoint_session(&proof, workspace, assignment)
}

pub(super) async fn require_preparation_checkout(
    root: &std::path::Path,
    connection: &mut PgConnection,
    workspace: &Workspace,
    assignment: &WorkspaceAssignment,
    preparation: &super::assignment::WorkspacePreparation,
    operation: Uuid,
    action: &WorkspaceAction,
) -> Result<(), ApiError> {
    let WorkspaceAction::Prepare { sources, .. } = action else {
        return Ok(());
    };
    let source = sources
        .iter()
        .find(|source| source.repository_id == workspace.repository_id)
        .ok_or_else(ApiError::forbidden)?;
    let repository: String =
        sqlx::query_scalar("SELECT storage_name FROM repository_catalog WHERE id=$1")
            .bind(workspace.repository_id)
            .fetch_one(&mut *connection)
            .await
            .map_err(ApiError::internal)?;
    let candidate = assignment.source["candidate_ref"]
        .as_str()
        .ok_or_else(ApiError::forbidden)?;
    if let Some(previous) = preparation.commit.as_deref() {
        return confirm_candidate_commit(root, &repository, previous, candidate, &source.commit)
            .await;
    }
    let base = assignment.source["base_ref"]
        .as_str()
        .ok_or_else(ApiError::forbidden)?;
    if branch_contains(root, &repository, &source.commit, base).await? {
        return Ok(());
    }
    require_preceding_checkpoint(connection, workspace.id, assignment, operation).await?;
    super::worker::confirm_commit(root, &repository, &source.commit, Some(candidate)).await
}

pub(super) async fn confirm_candidate_commit(
    root: &std::path::Path,
    repository: &str,
    ancestor: &str,
    candidate: &str,
    commit: &str,
) -> Result<(), ApiError> {
    super::worker::confirm_commit(root, repository, commit, Some(candidate)).await?;
    if !branch_contains(root, repository, ancestor, commit).await? {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

pub(crate) async fn branch_contains(
    root: &std::path::Path,
    repository: &str,
    ancestor: &str,
    reference: &str,
) -> Result<bool, ApiError> {
    let name =
        crate::git_host::validate_repo_name(repository).map_err(|_| ApiError::forbidden())?;
    let mut command = tokio::process::Command::new("git");
    command
        .arg("--git-dir")
        .arg(root.join(format!("{name}.git")))
        .args(["merge-base", "--is-ancestor", ancestor, reference])
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), command.output())
        .await
        .map_err(|_| ApiError::service_unavailable("workspace_source_observation_timeout"))?
        .map_err(|_| ApiError::conflict("workspace_source_unavailable"))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(ApiError::conflict("workspace_source_unavailable")),
    }
}

/// The original workspace session authorizes its own release even after
/// Tracker records that its run ended. The same custody is checked at execution.
async fn owned_session_assignment(
    connection: &mut PgConnection,
    workspace: &Workspace,
    actor: Uuid,
    subject: Uuid,
    session: Option<Uuid>,
) -> Result<WorkspaceAssignment, ApiError> {
    let row: Option<(Uuid, Option<Value>)> = sqlx::query_as(
        "SELECT task_id,machine_assignment FROM development_workspace_sessions
         WHERE workspace_id=$1 AND actor_id=$2 AND owner_subject=$3
           AND ended_at IS NULL AND ($4::uuid IS NULL OR id=$4)",
    )
    .bind(workspace.id)
    .bind(actor)
    .bind(subject)
    .bind(session)
    .fetch_optional(connection)
    .await
    .map_err(ApiError::internal)?;
    let (task, saved) = row.ok_or_else(ApiError::forbidden)?;
    let saved: WorkspaceAssignment = serde_json::from_value(saved.ok_or_else(ApiError::forbidden)?)
        .map_err(|_| ApiError::forbidden())?;
    if saved.task_id != task || saved.machine_subject != subject {
        return Err(ApiError::forbidden());
    }
    Ok(saved)
}

/// Configuring delivery metadata is allowed only in the current DevOps
/// session for this repository's permanent component. It grants no Git or
/// Kubernetes access and cannot change the approved physical stand.
pub(crate) async fn stand_component_clock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    configuration: Uuid,
    identity: &VerifiedRequestIdentity,
) -> Result<GitDeadline, ApiError> {
    let verified = identity.central.clone().ok_or_else(ApiError::forbidden)?;
    let subject = require_token(&verified, true)?;
    let workspace=sqlx::query_as::<_,Workspace>("SELECT * FROM development_workspaces WHERE project_id=$1 AND retired_at IS NULL AND profile->>'recipeSource'='repository' FOR UPDATE")
        .bind(configuration).fetch_optional(&mut **tx).await.map_err(ApiError::internal)?.ok_or_else(ApiError::forbidden)?;
    let assignment =
        owned_session_assignment(&mut **tx, &workspace, identity.claims.sub, subject, None).await?;
    if !assignment.is_devops()
        || store::workspace_busy(tx, workspace.id)
            .await
            .map_err(super::error)?
    {
        return Err(ApiError::forbidden());
    }
    let confirmed = confirm_identity(
        &mut **tx,
        &workspace,
        identity.claims.sub,
        verified,
        &assignment,
        true,
        AssignmentAccess::Active,
    )
    .await?;
    confirmed.clock.bind_commit_clock(tx).await?;
    Ok(confirmed.clock)
}

pub(super) async fn confirm_identity(
    connection: &mut PgConnection,
    workspace: &Workspace,
    actor: Uuid,
    verified: VerifiedCentralToken,
    saved: &WorkspaceAssignment,
    write: bool,
    access: AssignmentAccess,
) -> Result<Confirmed, ApiError> {
    let subject = require_token(&verified, write)?;
    let profile: Option<(String, Option<String>, bool)> =
        sqlx::query_as("SELECT role,central_sub,enabled FROM users WHERE id=$1")
            .bind(actor)
            .fetch_optional(&mut *connection)
            .await
            .map_err(ApiError::internal)?;
    if profile != Some(("service_account".into(), Some(subject.to_string()), true)) {
        return Err(ApiError::forbidden());
    }
    project_access(&mut *connection, actor, workspace.project_id, write).await?;
    let group = catalog::project_source_group(&mut *connection, workspace.repository_id).await?;
    let (assignment, preparation, repository_ids) = if let AssignmentAccess::OwnedSession(session) = access {
        (
            owned_session_assignment(connection, workspace, actor, subject, Some(session)).await?,
            None,
            Default::default(),
        )
    } else {
        let (assignment, preparation, _, repository_ids) =
            tracker::read_assignment(&group.space, workspace, saved.task_id, subject, access)
                .await?;
        (assignment, preparation, repository_ids)
    };
    assignment.require_same(saved)?;
    let clock = GitDeadline::identity(&verified);
    clock.require()?;
    Ok(Confirmed {
        assignment,
        clock,
        source_group: group.id,
        repository_ids,
        preparation,
    })
}

pub(crate) async fn pipeline_clock(
    connection: &mut PgConnection,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<Option<GitDeadline>, ApiError> {
    let row:Option<(Uuid,Uuid,Uuid,Uuid,Value,Value)>=sqlx::query_as("SELECT o.id,o.workspace_id,o.actor_id,o.owner_subject,o.request,o.execution_plan FROM development_workspace_operations o JOIN pipelines p ON p.id=o.pipeline_id JOIN stages s ON s.pipeline_id=p.id JOIN jobs j ON j.stage_id=s.id JOIN execution_attempts a ON a.job_id=j.id WHERE p.id=$1 AND a.id=$2 AND o.execution_plan ? 'developerAuthority'")
        .bind(pipeline).bind(attempt).fetch_optional(&mut *connection).await.map_err(ApiError::internal)?;
    let Some((operation, workspace, actor, subject, request, plan)) = row else {
        return Ok(None);
    };
    let workspace = store::workspace(&mut *connection, workspace)
        .await
        .map_err(super::error)?;
    let action: WorkspaceAction =
        serde_json::from_value(request).map_err(|_| ApiError::forbidden())?;
    let secrets = crate::config::secrets_config_from_env().map_err(|_| {
        ApiError::service_unavailable("workspace_machine_credential_storage_unavailable")
    })?;
    let proof = verify(
        &mut *connection,
        &workspace,
        operation,
        actor,
        subject,
        &action,
        &plan,
        &secrets,
    )
    .await?;
    Ok(Some(proof.clock))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pipeline_creation_requires_the_current_scoped_operation() {
        let operation = Uuid::new_v4();
        let workspace = Uuid::new_v4();
        let variables = json!({
            "development_workspace_operation_id": operation,
            "development_workspace_id": workspace,
        });
        let clock =
            GitDeadline::native(std::time::Instant::now() + std::time::Duration::from_secs(30))
                .unwrap();
        assert!(creation_for(&variables).is_none());
        with_creation(Uuid::new_v4(), clock, async {
            assert!(creation_for(&variables).is_none());
        })
        .await;
        with_creation(operation, clock, async {
            let creation = creation_for(&variables).unwrap();
            assert_eq!(creation.operation, operation);
            assert_eq!(creation.workspace, Some(workspace));
        })
        .await;
    }

    fn checkpoint_assignment(repository: Uuid, workspace: Uuid) -> WorkspaceAssignment {
        WorkspaceAssignment {
            task_id: Uuid::new_v4(),
            assignment_id: Uuid::new_v4(),
            execution_id: Uuid::new_v4(),
            agent_id: Uuid::new_v4(),
            version: 7,
            machine_subject: Uuid::new_v4(),
            requirement_revision: 9,
            stage: "Development".into(),
            role: cicd_domain::sdlc_workspace::WorkspaceRole::Developer,
            source: json!({"repository_id":repository,"development_workspace_id":workspace,
                "candidate_ref":"refs/heads/sdlc/task"}),
        }
    }

    #[test]
    fn checkpoint_preparation_keeps_actual_source_and_requires_exact_closed_task_custody() {
        use cicd_domain::development_workspace::{
            LocalPreparation, LocalRepository, SelectedSource,
        };
        let workspace = Uuid::new_v4();
        let repository = Uuid::new_v4();
        let assignment = checkpoint_assignment(repository, workspace);
        let preparation = super::super::assignment::WorkspacePreparation {
            commit: Some("a".repeat(40)),
        };
        let action = WorkspaceAction::Prepare {
            sources: vec![SelectedSource {
                key: "app".into(),
                repository_id: repository,
                commit: "b".repeat(40),
            }],
            local: LocalPreparation {
                machine_id: Uuid::new_v4(),
                profile_hash: "c".repeat(64),
                tools: vec![],
                repositories: vec![LocalRepository {
                    key: "app".into(),
                    commit: "b".repeat(40),
                    dirty: false,
                }],
            },
        };
        action.validate().unwrap();
        assert_eq!(
            checkpoint_source(&assignment, &preparation, &action)
                .unwrap()
                .unwrap()
                .commit,
            "b".repeat(40)
        );
        let previous = Uuid::new_v4();
        let proof = json!({"unresolved":false,
            "current":{"id":Uuid::new_v4(),"workspace_id":workspace,"task_id":assignment.task_id,
                "ended_at":null,"machine_assignment":assignment},
            "previous":{"id":previous,"workspace_id":workspace,"task_id":assignment.task_id,
                "ended_at":"2026-11-17T00:00:00Z"},
            "begin":{"id":previous,"workspace_id":workspace,"request":{"action":"begin_session","task":assignment.task_id},
                "state":"succeeded","result":{"state":"succeeded","sessionId":previous}},
            "close":{"id":Uuid::new_v4(),"workspace_id":workspace,"request":{"action":"recover_session","session_id":previous},
                "state":"succeeded","result":{"state":"succeeded","sessionId":previous}}});
        require_checkpoint_session(&proof, workspace, &assignment).unwrap();
        let mut ordinary = action.clone();
        if let WorkspaceAction::Prepare { sources, local } = &mut ordinary {
            sources[0].commit = "a".repeat(40);
            local.repositories[0].commit = "a".repeat(40);
        }
        assert!(
            checkpoint_source(&assignment, &preparation, &ordinary)
                .unwrap()
                .is_none()
        );
        for (pointer, value) in [
            ("/unresolved", json!(true)),
            ("/previous/task_id", json!(Uuid::new_v4())),
            ("/previous/ended_at", Value::Null),
            ("/begin/state", json!("unknown")),
            ("/begin/request/task", json!(Uuid::new_v4())),
            ("/close/state", json!("unknown")),
            ("/close/request/session_id", json!(Uuid::new_v4())),
            (
                "/current/machine_assignment/assignment_id",
                json!(Uuid::new_v4()),
            ),
            ("/current/machine_assignment/version", json!(8)),
        ] {
            let mut invalid = proof.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(
                require_checkpoint_session(&invalid, workspace, &assignment).is_err(),
                "accepted {pointer}"
            );
        }
        for (pointer, value) in [
            ("/sources/0/repository_id", json!(Uuid::new_v4())),
            ("/local/repositories/0/dirty", json!(true)),
            ("/local/repositories/0/commit", json!("d".repeat(40))),
        ] {
            let mut raw = serde_json::to_value(&action).unwrap();
            *raw.pointer_mut(pointer).unwrap() = value;
            let invalid = serde_json::from_value(raw).unwrap();
            assert!(
                checkpoint_source(&assignment, &preparation, &invalid).is_err(),
                "accepted {pointer}"
            );
        }
    }

    #[tokio::test]
    async fn checkpoint_preparation_requires_published_candidate_and_real_starting_ancestry() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let repo = root.join("checkpoint.git");
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("--git-dir")
                .arg(&repo)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                ])
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        run(&["init", "--bare"]);
        let tree = run(&["mktree"]);
        let base = run(&["commit-tree", &tree, "-m", "base"]);
        let checkpoint = run(&["commit-tree", &tree, "-p", &base, "-m", "checkpoint"]);
        let next = run(&["commit-tree", &tree, "-p", &checkpoint, "-m", "next"]);
        let foreign = run(&["commit-tree", &tree, "-m", "foreign"]);
        let branch = "refs/heads/sdlc/task";
        run(&["update-ref", branch, &checkpoint]);
        confirm_candidate_commit(root, "checkpoint", &base, branch, &checkpoint)
            .await
            .unwrap();
        assert!(
            confirm_candidate_commit(root, "checkpoint", &base, branch, &next)
                .await
                .is_err()
        );
        run(&["update-ref", branch, &foreign]);
        assert!(
            confirm_candidate_commit(root, "checkpoint", &base, branch, &foreign)
                .await
                .is_err()
        );
        run(&["update-ref", branch, &next]);
        confirm_candidate_commit(root, "checkpoint", &checkpoint, branch, &next)
            .await
            .unwrap();
        assert!(
            confirm_candidate_commit(root, "checkpoint", &foreign, branch, &next)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "requires owned CICD_TEST_DATABASE_URL PostgreSQL 17 fixture"]
    async fn checkpoint_preparation_after_profile_adoption_reads_closed_custody_not_latest_operation()
     {
        use cicd_domain::development_workspace::{
            LocalPreparation, LocalRepository, SelectedSource,
        };
        use sqlx::{Connection, postgres::PgConnectOptions};
        use std::str::FromStr;
        let options = PgConnectOptions::from_str(
            &std::env::var("CICD_TEST_DATABASE_URL")
                .expect("explicit owned PostgreSQL fixture required"),
        )
        .unwrap();
        assert!(
            options
                .get_database()
                .is_some_and(|name| name.starts_with("forge_test_")),
            "refuse a working database"
        );
        let mut connection = PgConnection::connect_with(&options).await.unwrap();
        sqlx::raw_sql("CREATE TEMP TABLE development_workspace_sessions(id uuid,workspace_id uuid,task_id uuid,
            machine_assignment jsonb,started_at timestamptz,ended_at timestamptz);
            CREATE TEMP TABLE development_workspace_operations(id uuid,workspace_id uuid,request jsonb,
            state text,result jsonb,created_at timestamptz);")
            .execute(&mut connection).await.unwrap();
        let workspace = Uuid::new_v4();
        let repository = Uuid::new_v4();
        let previous = Uuid::new_v4();
        let current = Uuid::new_v4();
        let operation = Uuid::new_v4();
        let assignment = checkpoint_assignment(repository, workspace);
        let preparation = super::super::assignment::WorkspacePreparation {
            commit: Some("a".repeat(40)),
        };
        let action = WorkspaceAction::Prepare {
            sources: vec![SelectedSource {
                key: "app".into(),
                repository_id: repository,
                commit: "b".repeat(40),
            }],
            local: LocalPreparation {
                machine_id: Uuid::new_v4(),
                profile_hash: "c".repeat(64),
                tools: vec![],
                repositories: vec![LocalRepository {
                    key: "app".into(),
                    commit: "b".repeat(40),
                    dirty: false,
                }],
            },
        };
        sqlx::query("INSERT INTO development_workspace_sessions VALUES($1,$2,$3,NULL,now()-interval '4 minutes',now()-interval '3 minutes'),
            ($4,$2,$3,$5,now()-interval '1 minute',NULL)")
            .bind(previous).bind(workspace).bind(assignment.task_id).bind(current)
            .bind(serde_json::to_value(&assignment).unwrap()).execute(&mut connection).await.unwrap();
        for (id, request, result, minutes, state) in [
            (
                previous,
                json!({"action":"begin_session","task":assignment.task_id}),
                json!({"state":"succeeded","sessionId":previous}),
                4,
                "succeeded",
            ),
            (
                Uuid::new_v4(),
                json!({"action":"recover_session","session_id":previous}),
                json!({"state":"succeeded","sessionId":previous}),
                3,
                "succeeded",
            ),
            (
                Uuid::new_v4(),
                json!({"action":"adopt_profile","catalog_target_id":Uuid::new_v4()}),
                json!({"state":"succeeded","profileHash":"c".repeat(64)}),
                2,
                "succeeded",
            ),
            (
                operation,
                serde_json::to_value(&action).unwrap(),
                Value::Null,
                0,
                "running",
            ),
        ] {
            sqlx::query("INSERT INTO development_workspace_operations VALUES($1,$2,$3,$4,$5,now()-$6::bigint*interval '1 minute')")
                .bind(id).bind(workspace).bind(request).bind(state).bind(result).bind(i64::from(minutes))
                .execute(&mut connection).await.unwrap();
        }
        for _ in 0..2 {
            require_preparation_source(
                &mut connection,
                workspace,
                &assignment,
                &preparation,
                operation,
                &action,
            )
            .await
            .unwrap();
        }
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM development_workspace_operations")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(count, 4);
        let unknown = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO development_workspace_operations VALUES($1,$2,'{}','unknown',NULL,now())",
        )
        .bind(unknown)
        .bind(workspace)
        .execute(&mut connection)
        .await
        .unwrap();
        assert!(
            require_preparation_source(
                &mut connection,
                workspace,
                &assignment,
                &preparation,
                operation,
                &action
            )
            .await
            .is_err()
        );
        sqlx::query("DELETE FROM development_workspace_operations WHERE id=$1")
            .bind(unknown)
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query("UPDATE development_workspace_sessions SET task_id=$2 WHERE id=$1")
            .bind(previous)
            .bind(Uuid::new_v4())
            .execute(&mut connection)
            .await
            .unwrap();
        assert!(
            require_preparation_source(
                &mut connection,
                workspace,
                &assignment,
                &preparation,
                operation,
                &action
            )
            .await
            .is_err()
        );
        sqlx::query("UPDATE development_workspace_sessions SET task_id=$2 WHERE id=$1")
            .bind(previous)
            .bind(assignment.task_id)
            .execute(&mut connection)
            .await
            .unwrap();
        let mut stale = assignment.clone();
        stale.version += 1;
        assert!(
            require_preparation_source(
                &mut connection,
                workspace,
                &stale,
                &preparation,
                operation,
                &action
            )
            .await
            .is_err()
        );
        require_preparation_source(
            &mut connection,
            workspace,
            &assignment,
            &preparation,
            operation,
            &action,
        )
        .await
        .unwrap();
    }

    #[test]
    fn machine_pipeline_rejects_publication_and_only_admits_frozen_deploy_only_check() {
        let source = Uuid::new_v4();
        let check = WorkspaceAction::Check {
            recipe: "release".into(),
            source_commit: "a".repeat(40),
            source_pipeline_id: Some(source),
        };
        let plan =
            json!({"pipeline":{"jobs":{"release":{"helm_deploy":{"source_pipeline_id":source}}}}});
        assert!(require_pipeline(&check, &plan, &json!({})).is_ok());
        let developer = WorkspaceAction::Check {
            recipe: "release".into(),
            source_commit: "a".repeat(40),
            source_pipeline_id: None,
        };
        assert!(require_pipeline(&developer, &plan, &json!({})).is_err());
        for jobs in [
            json!({"publish":{"image_publish":{}}}),
            json!({"release":{"helm_deploy":{"source_pipeline_id":Uuid::new_v4()}}}),
            json!({"release":{"helm_deploy":{"source_pipeline_id":source}},"commands":{"commands":["false"]}}),
        ] {
            assert!(
                require_pipeline(&check, &json!({"pipeline":{"jobs":jobs}}), &json!({})).is_err()
            );
        }
        assert!(
            require_pipeline(
                &developer,
                &json!({"pipeline":{"jobs":{"unit":{"commands":["test"]}}}}),
                &json!({})
            )
            .is_ok()
        );
    }

    #[test]
    fn developer_publication_requires_the_selected_explicit_profile_and_frozen_shape() {
        let action = WorkspaceAction::Check {
            recipe: "publish".into(),
            source_commit: "a".repeat(40),
            source_pipeline_id: None,
        };
        let profile = json!({"checks":[{"key":"publish","kind":"build","executor":"forge-build","requiresRuntime":false}]});
        let plan = json!({"pipeline":{"version":1,"jobs":{"publish":{"image_publish":{
            "context":".","dockerfile":"Dockerfile","repository":"registry.example.test/team/application",
            "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"}}}}});
        assert!(require_pipeline(&action, &plan, &profile).is_ok());
        assert!(require_pipeline(&action, &plan, &json!({})).is_err());
        let mut ordinary = profile.clone();
        ordinary["checks"][0]["executor"] = json!("forge");
        assert!(require_pipeline(&action, &plan, &ordinary).is_err());
        let mut shell = plan.clone();
        shell["pipeline"]["jobs"]["publish"] = json!({"commands":["false"]});
        assert!(require_pipeline(&action, &shell, &profile).is_err());
        let mut mixed = plan.clone();
        mixed["pipeline"]["jobs"]["deploy"] = json!({"helm_deploy":{}});
        assert!(require_pipeline(&action, &mixed, &profile).is_err());
    }

    #[test]
    fn environment_list_uses_existing_project_read_access() {
        let project = Uuid::new_v4();
        let path = format!("/api/v1/projects/{project}/environments");
        assert!(matches!(target("GET", &path), Some(Target::Project(id)) if id == project));
        assert!(!handles("POST", &path));
        assert!(!handles("GET", "/api/v1/projects/invalid/environments"));
    }

    #[test]
    fn pr_routes_select_native_identity_for_review_and_assigned_merge() {
        let repository = Uuid::new_v4();
        assert!(handles(
            "GET",
            &format!("/api/v1/catalog/repositories/{repository}")
        ));
        let root = format!("/api/v1/catalog/repositories/{repository}/pulls");
        for method in ["GET", "POST"] {
            assert!(handles(method, &root));
        }
        for suffix in ["review-context", "patch", "comments", "checks", "tasks"] {
            assert!(handles("GET", &format!("{root}/1/{suffix}")));
        }
        assert!(handles("GET", "/api/v1/task-pulls"));
        assert!(handles("POST", &format!("{root}/1/comments")));
        assert!(matches!(
            target("POST", &format!("{root}/1/comments")),
            Some(Target::RepositoryComment(_))
        ));
        assert!(matches!(target("POST", &root), Some(Target::Repository(_))));
        assert!(handles("POST", &format!("{root}/1/action")));
        assert!(handles("POST", "/api/v1/repos/own/pulls/1/action"));
        for suffix in ["merge", "tasks"] {
            assert!(!handles("POST", &format!("{root}/1/{suffix}")));
        }
        for path in ["/api/v1/pipelines", "/api/v1/repos/own/pulls/0/action"] {
            assert!(!handles("POST", path));
        }
    }

    #[tokio::test]
    #[ignore = "requires owned CICD_TEST_DATABASE_URL PostgreSQL 17 fixture"]
    async fn long_credential_database_clock_preserves_original_authority_and_pool_defaults() {
        use sqlx::postgres::PgConnectOptions;
        use std::{str::FromStr, time::Duration};

        async fn settings(connection: &mut PgConnection) -> (String, i64, i64, i32) {
            sqlx::query_as(
                "SELECT COALESCE(current_setting('forge.request_valid_until',true),''),
                 s.setting::bigint,t.setting::bigint,pg_backend_pid()
                 FROM pg_settings s CROSS JOIN pg_settings t
                 WHERE s.name='statement_timeout' AND t.name='transaction_timeout'",
            )
            .fetch_one(connection)
            .await
            .unwrap()
        }

        let url = std::env::var("CICD_TEST_DATABASE_URL")
            .expect("explicit owned PostgreSQL fixture required");
        let options = PgConnectOptions::from_str(&url).unwrap();
        assert!(
            options
                .get_database()
                .is_some_and(|name| name.starts_with("forge_test_")),
            "refuse a working database"
        );
        let operation = Uuid::new_v4();
        let long = GitDeadline::native(
            std::time::Instant::now() + Duration::from_secs(365 * 24 * 60 * 60),
        )
        .unwrap();
        let original_until = long
            .valid_until()
            .unwrap()
            .unwrap()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let pool = crate::request_database::pool_options()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy_with(
                options
                    .clone()
                    .options([("statement_timeout", "0"), ("transaction_timeout", "0")]),
            );
        // The lazy pool opens its first connection inside the real creation clock:
        // after_connect must accept a valid credential longer than the GUC range.
        let first = with_creation(operation, long, async {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        })
        .await;
        assert_eq!(first.0, original_until);
        assert_eq!(
            (first.1, first.2),
            (i64::from(i32::MAX), i64::from(i32::MAX))
        );
        // A second original clock is stamped by before_acquire on the same socket.
        let later =
            long.cap_until(time::OffsetDateTime::now_utc().unix_timestamp() + 40 * 24 * 60 * 60);
        let reused = with_creation(operation, later, async {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        })
        .await;
        assert_eq!(reused.3, first.3);
        assert_eq!(
            reused.0,
            later
                .valid_until()
                .unwrap()
                .unwrap()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap()
        );
        assert_ne!(
            reused.0, original_until,
            "reused connection must be restamped"
        );
        assert_eq!((reused.1, reused.2), (first.1, first.2));
        let reset = {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        };
        assert_eq!(reset, (String::new(), 0, 0, first.3));
        pool.close().await;

        let pool = crate::request_database::pool_options()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy_with(options.options([
                ("statement_timeout", "7000"),
                ("transaction_timeout", "9000"),
            ]));
        let stricter = with_creation(operation, long, async {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        })
        .await;
        assert_eq!(stricter.0, original_until);
        assert_eq!((stricter.1, stricter.2), (7000, 9000));
        let short =
            GitDeadline::native(std::time::Instant::now() + Duration::from_secs(5)).unwrap();
        let short_settings = with_creation(operation, short, async {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        })
        .await;
        assert_eq!(short_settings.3, stricter.3);
        assert_eq!(
            short_settings.0,
            short
                .valid_until()
                .unwrap()
                .unwrap()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap()
        );
        assert!(short_settings.1 > 0 && short_settings.1 <= 5000);
        assert_eq!(short_settings.1, short_settings.2);
        let reset = {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        };
        assert_eq!(reset, (String::new(), 7000, 9000, stricter.3));

        let expired = long.cap_until(time::OffsetDateTime::now_utc().unix_timestamp() - 1);
        assert!(expired.require().is_err());
        let refused = with_creation(operation, expired, pool.acquire()).await;
        assert!(
            refused.is_err(),
            "expired original proof must not acquire a connection"
        );
        // Failed finite checkout cannot poison a subsequent technical checkout.
        let reset = {
            let mut connection = pool.acquire().await.unwrap();
            settings(&mut connection).await
        };
        assert_eq!((reset.0, reset.1, reset.2), (String::new(), 7000, 9000));
        assert_eq!(
            long.valid_until()
                .unwrap()
                .unwrap()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            original_until
        );
        pool.close().await;
    }

    #[test]
    fn workspace_routes_do_not_open_registration_recovery_git_or_deployment() {
        let id = Uuid::new_v4();
        for (method, path) in [
            ("GET", format!("/api/v1/development-workspaces/{id}")),
            (
                "GET",
                format!("/api/v1/projects/{id}/development-workspace-profiles"),
            ),
            ("GET", format!("/api/v1/pipelines/{id}")),
            ("GET", format!("/api/v1/jobs/{id}/logs")),
            (
                "POST",
                format!("/api/v1/development-workspaces/{id}/operations"),
            ),
            (
                "GET",
                format!("/api/v1/projects/{id}/development-workspaces"),
            ),
            (
                "GET",
                format!(
                    "/api/v1/development-workspaces/{id}/operations/{}",
                    Uuid::new_v4()
                ),
            ),
        ] {
            assert!(handles(method, &path));
        }
        for (method, path) in [
            (
                "POST",
                format!("/api/v1/projects/{id}/development-workspaces"),
            ),
            (
                "POST",
                format!("/api/v1/development-workspaces/{id}/operations/{id}/reconcile"),
            ),
            ("POST", format!("/api/v1/projects/{id}/pipelines")),
            ("GET", "/api/v1/catalog/repositories".to_string()),
            ("PUT", format!("/api/v1/catalog/repositories/{id}")),
            (
                "GET",
                format!("/api/v1/development-workspaces/{id}/../{id}"),
            ),
        ] {
            assert!(!handles(method, &path));
        }
    }
}
