//! Human-managed project environments over existing identity and Forge execution.

mod assignment;
mod base_delivery;
mod catalog;
mod checks;
pub(crate) mod machine;
pub(crate) mod machine_git;
mod native;
pub(crate) mod repository_workspace;
pub(crate) mod tracker;
pub mod worker;
use crate::space_admission::RepositoryWrite;
use crate::{
    api::{ApiError, AppState},
    request_identity::VerifiedRequestIdentity,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
pub(crate) use catalog::delivery_environment;
pub use catalog::{SourceRepository, TargetChoice};
use cicd_domain::development_workspace::WorkspaceAction;
use cicd_infra::development_workspace::{self as store, Operation, Session, Workspace};
use pdlc_shared::space_access::{ProjectRef, SpaceRef, SpaceState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Serialize, utoipa::ToSchema)]
pub struct DevelopmentWorkspacePage {
    pub items: Vec<Workspace>,
    pub total: i64,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct DevelopmentWorkspaceDetail {
    pub workspace: Workspace,
    pub session: Option<Session>,
    pub latest_operation: Option<Operation>,
    pub current_session_checks: Option<checks::CurrentSessionChecks>,
    pub actor_id: Uuid,
    pub busy: bool,
    pub actions: Vec<ActionAvailability>,
    pub ci_images: Vec<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ActionAvailability {
    pub action: String,
    pub allowed: bool,
    pub reason: Option<String>,
}
#[derive(Serialize, utoipa::ToSchema)]
pub struct DevelopmentWorkspaceTargets {
    pub items: Vec<TargetChoice>,
    pub can_register: bool,
    pub denied_reason: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
struct WorkspaceTrackerProject {
    project: ProjectRef,
    key: String,
    name: String,
    archived: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
struct WorkspaceTrackerProjectPage {
    items: Vec<WorkspaceTrackerProject>,
    total: u64,
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterWorkspace {
    pub id: Uuid,
    pub operation_id: Uuid,
    pub catalog_target_id: Uuid,
    pub tracker_project: ProjectRef,
    pub name: String,
    pub create: bool,
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OperationRequest {
    pub operation_id: Uuid,
    pub expected_version: i64,
    pub command: WorkspaceAction,
}

#[derive(Default, Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}
impl Page {
    fn bounds(&self) -> Result<(i64, i64), ApiError> {
        let (limit, offset) = (self.limit.unwrap_or(50), self.offset.unwrap_or(0));
        if !(1..=100).contains(&limit) || offset < 0 {
            return Err(ApiError::bad_request("invalid_page"));
        }
        Ok((limit, offset))
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceProjectPage {
    limit: Option<i64>,
    offset: Option<i64>,
    view_projects: Option<String>,
}

impl WorkspaceProjectPage {
    fn scope(self) -> Result<(i64, i64, Option<Vec<ProjectRef>>), ApiError> {
        let (limit, offset) = Page {
            limit: self.limit,
            offset: self.offset,
        }
        .bounds()?;
        let view = crate::workspace_spaces::parse_view_selection(None, self.view_projects)?;
        Ok((limit, offset, view.projects))
    }
}

pub(crate) fn error(error: store::Error) -> ApiError {
    match error {
        store::Error::Conflict(message) => ApiError::conflict(message),
        store::Error::NotFound => ApiError::not_found(),
        store::Error::Database(error)
            if error
                .as_database_error()
                .is_some_and(|error| error.code().as_deref() == Some("23505")) =>
        {
            ApiError::conflict("workspace_concurrent_operation")
        }
        store::Error::Database(error) => ApiError::internal(error),
    }
}

fn pool(state: &AppState) -> Result<&sqlx::PgPool, ApiError> {
    state.pool.as_ref().ok_or_else(ApiError::unavailable)
}

pub(crate) fn principal_access(
    identity: &VerifiedRequestIdentity,
    write: bool,
) -> Result<(), ApiError> {
    if (identity.claims.service_account_name.is_some() || identity.claims.role == "service_account")
        && !machine::principal(identity)
    {
        return Err(ApiError::forbidden());
    }
    identity
        .require_scope(if write { "ci-cd:write" } else { "ci-cd:read" })
        .map_err(ApiError::from)
}

async fn require_maintainer(
    pool: &sqlx::PgPool,
    actor: Uuid,
    role: &str,
    configuration: Uuid,
) -> Result<(), ApiError> {
    if cicd_app::Role::parse(role).is_some_and(|role| role >= cicd_app::Role::Maintainer)
        || cicd_infra::project_access::project_membership_role(pool, actor, configuration)
            .await
            .map_err(ApiError::internal)?
            .is_some_and(|role| role >= cicd_app::Role::Maintainer)
    {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

#[allow(clippy::too_many_arguments)]
async fn enqueue(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace: &Workspace,
    id: Uuid,
    actor: Uuid,
    owner: Uuid,
    version: i64,
    action: &WorkspaceAction,
    machine_authority: Option<Value>,
) -> Result<Operation, ApiError> {
    let request = serde_json::to_value(action)
        .map_err(|_| ApiError::bad_request("invalid_workspace_command"))?;
    let hash =
        store::request_hash(&serde_json::json!({"action":request,"expected_version":version}))
            .map_err(error)?;
    if let Some(original) = store::original(tx, workspace.id, id, actor, owner, &hash)
        .await
        .map_err(error)?
    {
        return Ok(original);
    }
    // Adoption is an atomic metadata effect, using the current locked selection.
    let current = if matches!(action, WorkspaceAction::AdoptProfile { .. }) {
        Some(
            sqlx::query_as::<_, Workspace>(
                "SELECT * FROM development_workspaces WHERE id=$1 FOR UPDATE",
            )
            .bind(workspace.id)
            .fetch_one(&mut **tx)
            .await
            .map_err(ApiError::internal)?,
        )
    } else {
        None
    };
    let workspace = current.as_ref().unwrap_or(workspace);
    if machine_authority.is_some()
        && matches!(action, WorkspaceAction::BeginSession { .. })
        && workspace.profile.get("requiredDeveloperChecks").is_none()
    {
        return Err(ApiError::conflict(
            "workspace_required_developer_checks_missing",
        ));
    }
    let mut plan = catalog::operation_plan(state, tx, workspace, action).await?;
    if let WorkspaceAction::AdoptProfile { .. } = action {
        let space = workspace_space(&mut **tx, workspace.repository_id).await?;
        tracker::require_project(
            &space,
            ProjectRef {
                tracker_instance_id: workspace.tracker_instance_id,
                project_id: workspace.tracker_project_id,
            },
        )
        .await?;
        // The exact original native observation seals the physical descriptor;
        // a mutable catalog file alone cannot replace that identity.
        let observed: Option<String> = sqlx::query_scalar::<_, Option<String>>(
            "SELECT execution_plan->>'runtimeHash' FROM development_workspace_operations
            WHERE id=$1 AND workspace_id=$2 AND state='succeeded' AND result=$3
            AND request->>'action' IN ('register','create','observe','start','stop')",
        )
        .bind(
            workspace.observation["operationId"]
                .as_str()
                .and_then(|id| id.parse::<Uuid>().ok()),
        )
        .bind(workspace.id)
        .bind(&workspace.observation)
        .fetch_optional(&mut **tx)
        .await
        .map_err(ApiError::internal)?
        .flatten();
        if observed.as_deref() != plan["profileAdoption"]["runtimeHash"].as_str()
            || observed.is_none()
        {
            return Err(ApiError::conflict(
                "workspace_original_runtime_identity_unconfirmed",
            ));
        }
    }
    if machine_authority.is_some()
        && let WorkspaceAction::Prepare { sources, .. } = action
    {
        let configured: Vec<catalog::SourceRepository> =
            serde_json::from_value(plan["repositories"].take())
                .map_err(|_| ApiError::conflict("workspace_profile_invalid"))?;
        let group = catalog::project_source_group(&mut **tx, workspace.repository_id).await?;
        let repositories = tracker::project_repositories(
            &group.space,
            ProjectRef {
                tracker_instance_id: workspace.tracker_instance_id,
                project_id: workspace.tracker_project_id,
            },
        )
        .await?;
        let bindings = catalog::project_sources(
            &mut **tx,
            &group,
            &repositories,
            &workspace.profile,
            &configured,
        )
        .await?;
        catalog::require_source_bindings(&bindings, sources)?;
        plan["repositories"] = serde_json::to_value(bindings)
            .map_err(|_| ApiError::conflict("workspace_profile_invalid"))?;
    }
    if machine_authority.is_some() {
        machine::require_pipeline(action, &plan, &workspace.profile)?;
    }
    catalog::bind_execution_environment(tx, workspace, &mut plan).await?;
    if let Some(authority) = machine_authority {
        // Keep the stored protocol key so original operation replay remains readable.
        plan["developerAuthority"] = authority;
    }
    store::enqueue(tx, workspace.id, id, actor, owner, version, action, &plan)
        .await
        .map_err(error)
}

async fn configuration_repository(state: &AppState, project: Uuid) -> Result<Uuid, ApiError> {
    cicd_infra::projects::repository_id(pool(state)?, project)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v1/projects/{project_id}/development-workspaces",
            get(list).post(register),
        )
        .route(
            "/api/v1/projects/{project_id}/development-workspace-profiles",
            get(profiles),
        )
        .route(
            "/api/v1/projects/{project_id}/development-workspace-tracker-projects",
            get(registration_projects),
        )
        .route("/api/v1/development-workspaces/{workspace_id}", get(detail))
        .route(
            "/api/v1/development-workspaces/{workspace_id}/operations",
            get(operations).post(submit),
        )
        .route(
            "/api/v1/development-workspaces/{workspace_id}/operations/{operation_id}",
            get(operation),
        )
        .route(
            "/api/v1/development-workspaces/{workspace_id}/operations/{operation_id}/reconcile",
            post(reconcile),
        )
        .layer(axum::extract::DefaultBodyLimit::max(32 * 1024))
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
                response.headers_mut().insert(
                    "cache-control",
                    axum::http::HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}

#[utoipa::path(get,path="/api/v1/projects/{project_id}/development-workspaces",params(("project_id"=Uuid,Path),WorkspaceProjectPage),responses((status=200,body=DevelopmentWorkspacePage)),tag="development-workspaces")]
pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Path(project): Path<Uuid>,
    Query(page): Query<WorkspaceProjectPage>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
) -> Result<Json<DevelopmentWorkspacePage>, ApiError> {
    principal_access(&identity, false)?;
    let (limit, offset, selected) = page.scope()?;
    let selected = selected.map(|projects| {
        projects
            .into_iter()
            .map(|item| (item.tracker_instance_id, item.project_id))
            .collect::<Vec<_>>()
    });
    let (items, total) = store::list(pool(&state)?, project, selected.as_deref(), limit, offset)
        .await
        .map_err(error)?;
    Ok(Json(DevelopmentWorkspacePage { items, total }))
}

#[utoipa::path(get,path="/api/v1/projects/{project_id}/development-workspace-profiles",params(("project_id"=Uuid,Path)),responses((status=200,body=DevelopmentWorkspaceTargets)),tag="development-workspaces")]
pub(crate) async fn profiles(
    State(state): State<Arc<AppState>>,
    Path(project): Path<Uuid>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
) -> Result<Json<DevelopmentWorkspaceTargets>, ApiError> {
    principal_access(&identity, false)?;
    let can_register =
        !machine::principal(&identity) && can_maintain(pool(&state)?, &identity, project).await?;
    let repository = configuration_repository(&state, project).await?;
    let mut items = catalog::choices(&state, repository, project)?;
    items.extend(repository_workspace::choices(&state, project).await?);
    if machine::principal(&identity) && !items.is_empty() {
        let pool = pool(&state)?;
        let group = catalog::project_source_group(pool, repository).await?;
        let mut registered = Vec::new();
        for mut item in items {
            let projects: Vec<(Uuid, Uuid)> = sqlx::query_as(
                "SELECT DISTINCT tracker_instance_id,tracker_project_id FROM development_workspaces
                 WHERE project_id=$1 AND catalog_target_id=$2 AND retired_at IS NULL",
            )
            .bind(project)
            .bind(item.id)
            .fetch_all(pool)
            .await
            .map_err(ApiError::internal)?;
            match projects.as_slice() {
                [] => continue,
                [(tracker_instance_id, project_id)] => {
                    let repositories = tracker::project_repositories(
                        &group.space,
                        ProjectRef {
                            tracker_instance_id: *tracker_instance_id,
                            project_id: *project_id,
                        },
                    )
                    .await?;
                    item.repositories = catalog::project_sources(
                        pool,
                        &group,
                        &repositories,
                        &item.profile,
                        &item.repositories,
                    )
                    .await?;
                    registered.push(item);
                }
                _ => return Err(ApiError::conflict("workspace_target_project_ambiguous")),
            }
        }
        items = registered;
    }
    Ok(Json(DevelopmentWorkspaceTargets {
        items,
        can_register,
        denied_reason: (!can_register)
            .then(|| "Требуются права сопровождающего проекта".to_owned()),
    }))
}

#[utoipa::path(get,path="/api/v1/projects/{project_id}/development-workspace-tracker-projects",params(("project_id"=Uuid,Path),WorkspaceProjectPage),responses((status=200,body=WorkspaceTrackerProjectPage)),tag="development-workspaces")]
pub(crate) async fn registration_projects(
    State(state): State<Arc<AppState>>,
    Path(project): Path<Uuid>,
    Query(page): Query<WorkspaceProjectPage>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    principal_access(&identity, false)?;
    if machine::principal(&identity) || !can_maintain(pool(&state)?, &identity, project).await? {
        return Err(ApiError::forbidden());
    }
    let (limit, offset, selected) = page.scope()?;
    let offset = u32::try_from(offset).map_err(|_| ApiError::bad_request("invalid_page"))?;
    let repository = configuration_repository(&state, project).await?;
    let space = workspace_space(pool(&state)?, repository).await?;
    let proof = identity
        .confirm_spaces(
            crate::space_admission::client().await?,
            std::slice::from_ref(&space),
        )
        .await?;
    let admission = proof.admission().map_err(ApiError::from)?;
    let actor = proof.read_delegation().map_err(ApiError::from)?;
    if !admission
        .spaces
        .iter()
        .any(|item| item.space == space && item.state == SpaceState::Active)
        || !admission.can_read_space(
            &actor.identity,
            &space,
            time::OffsetDateTime::now_utc().unix_timestamp(),
            actor.validity.valid_until,
        )
    {
        return Err(ApiError::forbidden());
    }
    let result = tracker::registration_projects(
        space,
        selected,
        actor,
        admission.policy_revision,
        limit as u32,
        offset,
    )
    .await?;
    let page = WorkspaceTrackerProjectPage {
        items: result
            .projects
            .into_iter()
            .map(|item| WorkspaceTrackerProject {
                project: item.links.project,
                key: item.key,
                name: item.name,
                archived: item.lifecycle.archived,
            })
            .collect(),
        total: result.total,
    };
    crate::space_admission::read_response(proof, Json(page).into_response())
}

#[derive(Deserialize, utoipa::IntoParams)]
pub(crate) struct WorkspaceRead {
    wait_for_session: Option<Uuid>,
}

#[utoipa::path(get,path="/api/v1/development-workspaces/{workspace_id}",params(("workspace_id"=Uuid,Path),WorkspaceRead),responses((status=200,body=DevelopmentWorkspaceDetail)),tag="development-workspaces")]
pub(crate) async fn detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<WorkspaceRead>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
) -> Result<Json<DevelopmentWorkspaceDetail>, ApiError> {
    principal_access(&identity, false)?;
    if let Some(session_id) = query.wait_for_session {
        let mut changes = crate::dispatch_signal::subscribe_workspace_operations();
        while store::session(pool(&state)?, id)
            .await
            .map_err(error)?
            .is_some_and(|session| session.id == session_id)
        {
            crate::dispatch_signal::workspace_changed(&mut changes, id, None).await?;
        }
        identity.original_deadline()?;
    }
    let latest_operation = sqlx::query_as("SELECT * FROM development_workspace_operations WHERE workspace_id=$1 ORDER BY created_at DESC,id DESC LIMIT 1")
        .bind(id).fetch_optional(pool(&state)?).await.map_err(ApiError::internal)?;
    let workspace = store::workspace(pool(&state)?, id).await.map_err(error)?;
    let session = store::session(pool(&state)?, id).await.map_err(error)?;
    let maintainer = can_maintain(pool(&state)?, &identity, workspace.project_id).await?;
    let storage: String =
        sqlx::query_scalar("SELECT storage_name FROM repository_catalog WHERE id=$1")
            .bind(workspace.repository_id)
            .fetch_one(pool(&state)?)
            .await
            .map_err(ApiError::internal)?;
    let writable = crate::repository_catalog::repository_scope_allows(
        pool(&state)?,
        &storage,
        identity.claims.sub,
        cicd_app::Role::parse(&identity.claims.role).unwrap_or(cicd_app::Role::Viewer),
        cicd_app::Role::Developer,
        Some(workspace.project_id),
    )
    .await?;
    let mut tx = pool(&state)?.begin().await.map_err(ApiError::internal)?;
    let jobs = store::workspace_busy(&mut tx, id).await.map_err(error)?;
    tx.commit().await.map_err(ApiError::internal)?;
    let busy = latest_operation
        .as_ref()
        .is_some_and(|operation: &Operation| {
            matches!(operation.state.as_str(), "queued" | "running" | "unknown")
        });
    let mut actions = action_availability(
        &workspace,
        session.as_ref(),
        identity.claims.sub,
        writable,
        maintainer,
        busy,
        jobs,
    );
    if machine::principal(&identity) {
        for action in &mut actions {
            if !matches!(
                action.action.as_str(),
                "begin_session" | "end_session" | "prepare" | "check"
            ) {
                action.allowed = false;
                action.reason = Some("Действие не входит в полномочия Developer".into());
            }
        }
    }
    let occupied = busy || jobs || session.is_some();
    let current_session_checks =
        checks::read(&state, &workspace, session.as_ref(), &identity).await?;
    let ci_images = if repository_workspace::repository_profile(&workspace.profile) {
        repository_workspace::ci_images(pool(&state)?, workspace.project_id).await?
    } else {
        Vec::new()
    };
    identity.original_deadline()?;
    Ok(Json(DevelopmentWorkspaceDetail {
        workspace,
        session,
        latest_operation,
        current_session_checks,
        actor_id: identity.claims.sub,
        busy: occupied,
        actions,
        ci_images,
    }))
}

pub(crate) async fn workspace_space<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    repository: Uuid,
) -> Result<SpaceRef, crate::space_admission::CatalogError> {
    Ok(catalog::project_source_group(executor, repository)
        .await?
        .space)
}

#[utoipa::path(post,path="/api/v1/projects/{project_id}/development-workspaces",params(("project_id"=Uuid,Path)),request_body=RegisterWorkspace,responses((status=200,body=Operation)),tag="development-workspaces")]
pub(crate) async fn register(
    State(state): State<Arc<AppState>>,
    Path(project): Path<Uuid>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    permit: Option<Extension<RepositoryWrite>>,
    Json(input): Json<RegisterWorkspace>,
) -> Result<Json<Operation>, ApiError> {
    principal_access(&identity, true)?;
    if input.id.is_nil()
        || input.operation_id.is_nil()
        || input.catalog_target_id.is_nil()
        || !input.tracker_project.valid()
        || input.name.trim() != input.name
        || input.name.is_empty()
        || input.name.len() > 128
        || input.name.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request("invalid_workspace_registration"));
    }
    let repository = configuration_repository(&state, project).await?;
    let mut tx = crate::repository_catalog::catalog_write_lease(&state, repository).await?;
    if let Some(permit) = &permit {
        permit.lock_project(&mut tx, project).await?;
    }
    let origin = crate::pipeline_authority::require_creation(false)?;
    let owner = origin
        .map(|origin| origin.subject())
        .unwrap_or(identity.claims.sub);
    if let Some(origin) = origin {
        origin.bind(&mut tx).await?;
    }
    let existing: Option<Workspace> =
        sqlx::query_as("SELECT * FROM development_workspaces WHERE id=$1 FOR UPDATE")
            .bind(input.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
    if let Some(existing) = existing {
        if existing.project_id != project
            || existing.name != input.name
            || existing.catalog_target_id != input.catalog_target_id
            || existing.tracker_instance_id != input.tracker_project.tracker_instance_id
            || existing.tracker_project_id != input.tracker_project.project_id
        {
            return Err(ApiError::conflict("workspace_registration_conflict"));
        }
    } else {
        let choice = catalog::target(&state, input.catalog_target_id)?;
        if choice.repository_id != repository
            || choice.configuration_id.is_some_and(|id| id != project)
            || (choice.kind == "template") != input.create
        {
            return Err(ApiError::conflict("workspace_target_binding_mismatch"));
        }
        let environment_owner: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM development_workspaces WHERE environment_id=$1")
                .bind(choice.environment_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(ApiError::internal)?;
        if environment_owner.is_some() {
            return Err(ApiError::conflict("workspace_environment_already_owned"));
        }
        let space = workspace_space(&mut *tx, repository).await?;
        let repositories =
            tracker::project_repositories(&space, input.tracker_project.clone()).await?;
        if !repositories.contains(&repository)
            || choice
                .repositories
                .iter()
                .any(|source| !repositories.contains(&source.repository_id))
        {
            return Err(ApiError::conflict(
                "workspace_target_project_repository_mismatch",
            ));
        }
        let environment_matches = sqlx::query(
            "UPDATE environments SET purpose='workspace_target' WHERE id=$1 AND project_id=$2",
        )
        .bind(choice.environment_id)
        .bind(project)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
        if environment_matches.rows_affected() != 1 {
            return Err(ApiError::conflict(
                "workspace_execution_environment_binding_mismatch",
            ));
        }
        let target = if input.create {
            Uuid::now_v7()
        } else {
            choice.id
        };
        let catalog_hash = store::request_hash(
            &serde_json::to_value(&choice)
                .map_err(|_| ApiError::conflict("invalid_workspace_catalog"))?,
        )
        .map_err(error)?;
        let recipes_hash = catalog::accepted_recipes_hash(&state, &choice)?;
        sqlx::query("INSERT INTO development_workspaces(id,project_id,repository_id,name,profile_id,target_id,catalog_target_id,profile_hash,profile,created_by,tracker_instance_id,tracker_project_id,environment_id,catalog_hash,public_origin,environment_hash,recipes_hash) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)")
            .bind(input.id).bind(project).bind(repository).bind(&input.name).bind(choice.profile_id).bind(target)
            .bind(choice.id).bind(choice.profile_hash).bind(choice.profile).bind(identity.claims.sub)
            .bind(input.tracker_project.tracker_instance_id).bind(input.tracker_project.project_id)
            .bind(choice.environment_id).bind(catalog_hash).bind(choice.public_origin).bind(choice.environment_hash).bind(recipes_hash)
            .execute(&mut *tx).await.map_err(ApiError::internal)?;
    }
    let action = if input.create {
        WorkspaceAction::Create {}
    } else {
        WorkspaceAction::Register {}
    };
    let workspace: Workspace = sqlx::query_as("SELECT * FROM development_workspaces WHERE id=$1")
        .bind(input.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    crate::execution::project_membership::enroll_default_agents(
        &state.config.sdlc_workspace,
        &mut tx,
        project,
        repository,
        Some(&identity),
    )
    .await?;
    let operation = enqueue(
        &state,
        &mut tx,
        &workspace,
        input.operation_id,
        identity.claims.sub,
        owner,
        1,
        &action,
        None,
    )
    .await?;
    if let Some(permit) = &permit {
        permit.require()?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(operation))
}

#[utoipa::path(post,path="/api/v1/development-workspaces/{workspace_id}/operations",params(("workspace_id"=Uuid,Path)),request_body=OperationRequest,responses((status=200,body=Operation)),tag="development-workspaces")]
pub(crate) async fn submit(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    permit: Option<Extension<RepositoryWrite>>,
    Json(input): Json<OperationRequest>,
) -> Result<Json<Operation>, ApiError> {
    principal_access(&identity, true)?;
    if input.operation_id.is_nil()
        || input.expected_version < 1
        || matches!(
            input.command,
            WorkspaceAction::Register {} | WorkspaceAction::Create {}
        )
    {
        return Err(ApiError::bad_request("invalid_workspace_operation"));
    }
    let workspace = store::workspace(pool(&state)?, id).await.map_err(error)?;
    if matches!(
        input.command,
        WorkspaceAction::RecoverSession { .. }
            | WorkspaceAction::AdoptProfile { .. }
            | WorkspaceAction::Close {}
            | WorkspaceAction::ConvertToStand {}
    ) {
        if machine::principal(&identity) {
            return Err(ApiError::forbidden());
        }
        require_maintainer(
            pool(&state)?,
            identity.claims.sub,
            &identity.claims.role,
            workspace.project_id,
        )
        .await?;
    }
    let machine_principal = machine::principal(&identity);
    let origin = if machine_principal {
        None
    } else {
        crate::pipeline_authority::require_creation(false)?
    };
    let owner = if machine_principal {
        identity
            .central
            .as_ref()
            .ok_or_else(ApiError::forbidden)?
            .context
            .user_id
            .parse()
            .map_err(|_| ApiError::forbidden())?
    } else {
        origin
            .map(|origin| origin.subject())
            .unwrap_or(identity.claims.sub)
    };
    let machine_authority = if machine_principal {
        let request = serde_json::to_value(&input.command)
            .map_err(|_| ApiError::bad_request("invalid_workspace_command"))?;
        let hash = store::request_hash(
            &json!({"action":request,"expected_version":input.expected_version}),
        )
        .map_err(error)?;
        let mut replay = pool(&state)?.begin().await.map_err(ApiError::internal)?;
        let original = store::original(
            &mut replay,
            workspace.id,
            input.operation_id,
            identity.claims.sub,
            owner,
            &hash,
        )
        .await
        .map_err(error)?;
        replay.commit().await.map_err(ApiError::internal)?;
        if let Some(original) = original {
            return Ok(Json(original));
        }
        Some(
            machine::seal(
                &state,
                &workspace,
                input.operation_id,
                &identity,
                &input.command,
            )
            .await?,
        )
    } else {
        None
    };
    let mut tx =
        crate::repository_catalog::catalog_write_lease(&state, workspace.repository_id).await?;
    if let Some(permit) = &permit {
        permit.lock_project(&mut tx, workspace.project_id).await?;
    }
    if machine_principal {
        crate::git_host::GitDeadline::identity(
            identity.central.as_ref().ok_or_else(ApiError::forbidden)?,
        )
        .bind_commit_clock(&mut tx)
        .await?;
    }
    if let Some(origin) = origin {
        origin.bind(&mut tx).await?;
    }
    let operation = enqueue(
        &state,
        &mut tx,
        &workspace,
        input.operation_id,
        identity.claims.sub,
        owner,
        input.expected_version,
        &input.command,
        machine_authority,
    )
    .await?;
    if let Some(permit) = &permit {
        permit.require()?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(operation))
}

#[derive(Deserialize, utoipa::IntoParams)]
pub(crate) struct OperationRead {
    #[serde(default)]
    wait_for_terminal: bool,
}

#[utoipa::path(get,path="/api/v1/development-workspaces/{workspace_id}/operations/{operation_id}",params(("workspace_id"=Uuid,Path),("operation_id"=Uuid,Path),OperationRead),responses((status=200,body=Operation)),tag="development-workspaces")]
pub(crate) async fn operation(
    State(state): State<Arc<AppState>>,
    Path((id, operation)): Path<(Uuid, Uuid)>,
    Query(query): Query<OperationRead>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
) -> Result<Json<Operation>, ApiError> {
    principal_access(&identity, false)?;
    let pool = pool(&state)?;
    let mut changes = query
        .wait_for_terminal
        .then(crate::dispatch_signal::subscribe_workspace_operations);
    loop {
        let saved = store::operation(pool, id, operation).await.map_err(error)?;
        let Some(changes) = changes
            .as_mut()
            .filter(|_| matches!(saved.state.as_str(), "queued" | "running"))
        else {
            identity.original_deadline()?;
            return Ok(Json(saved));
        };
        crate::dispatch_signal::workspace_changed(changes, id, Some(operation)).await?;
    }
}

#[utoipa::path(get,path="/api/v1/development-workspaces/{workspace_id}/operations",params(("workspace_id"=Uuid,Path),Page),responses((status=200,body=Vec<Operation>)),tag="development-workspaces")]
pub(crate) async fn operations(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
) -> Result<Json<Vec<Operation>>, ApiError> {
    principal_access(&identity, false)?;
    let (limit, offset) = page.bounds()?;
    sqlx::query_as("SELECT * FROM development_workspace_operations WHERE workspace_id=$1 ORDER BY created_at DESC,id DESC LIMIT $2 OFFSET $3")
        .bind(id).bind(limit).bind(offset).fetch_all(pool(&state)?).await.map(Json).map_err(ApiError::internal)
}

#[utoipa::path(post,path="/api/v1/development-workspaces/{workspace_id}/operations/{operation_id}/reconcile",params(("workspace_id"=Uuid,Path),("operation_id"=Uuid,Path)),responses((status=200,body=Operation)),tag="development-workspaces")]
pub(crate) async fn reconcile(
    State(state): State<Arc<AppState>>,
    Path((id, operation)): Path<(Uuid, Uuid)>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    permit: Option<Extension<RepositoryWrite>>,
) -> Result<Json<Operation>, ApiError> {
    principal_access(&identity, true)?;
    let workspace = store::workspace(pool(&state)?, id).await.map_err(error)?;
    let mut tx =
        crate::repository_catalog::catalog_write_lease(&state, workspace.repository_id).await?;
    if let Some(permit) = &permit {
        permit.lock_project(&mut tx, workspace.project_id).await?;
    }
    let origin = crate::pipeline_authority::require_creation(false)?;
    if let Some(origin) = origin {
        origin.bind(&mut tx).await?;
    }
    sqlx::query("SELECT id FROM development_workspaces WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let row: Operation = sqlx::query_as(
        "SELECT * FROM development_workspace_operations WHERE workspace_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(operation)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    if row.state == "unknown" {
        sqlx::query("UPDATE development_workspace_operations SET state='queued',reconcile_only=true,worker_id=NULL,recovery_actor_id=$2,recovery_owner_subject=$3,recovery_requested_at=clock_timestamp() WHERE id=$1")
            .bind(operation).bind(identity.claims.sub).bind(origin.map(|origin|origin.subject()).unwrap_or(identity.claims.sub))
            .execute(&mut *tx).await.map_err(ApiError::internal)?;
    }
    if let Some(permit) = &permit {
        permit.require()?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    store::operation(pool(&state)?, id, operation)
        .await
        .map(Json)
        .map_err(error)
}

async fn can_maintain(
    pool: &sqlx::PgPool,
    identity: &VerifiedRequestIdentity,
    project: Uuid,
) -> Result<bool, ApiError> {
    Ok(cicd_app::Role::parse(&identity.claims.role)
        .is_some_and(|role| role >= cicd_app::Role::Maintainer)
        || cicd_infra::project_access::project_membership_role(pool, identity.claims.sub, project)
            .await
            .map_err(ApiError::internal)?
            .is_some_and(|role| role >= cicd_app::Role::Maintainer))
}
fn action_availability(
    workspace: &Workspace,
    session: Option<&Session>,
    actor: Uuid,
    writable: bool,
    maintainer: bool,
    busy: bool,
    jobs: bool,
) -> Vec<ActionAvailability> {
    [
        "observe",
        "start",
        "stop",
        "close",
        "convert_to_stand",
        "begin_session",
        "end_session",
        "prepare",
        "check",
        "build",
        "recover_session",
        "reconcile",
    ]
    .into_iter()
    .map(|action| {
        let reason = if workspace.retired_at.is_some() {
            Some("Рабочее окружение закрыто")
        } else if repository_workspace::repository_profile(&workspace.profile)
            && matches!(
                action,
                "observe" | "start" | "stop" | "convert_to_stand" | "build"
            )
        {
            Some("Рабочая копия исходников не запускает сервисы")
        } else if matches!(
            action,
            "recover_session" | "reconcile" | "close" | "convert_to_stand"
        ) && !maintainer
        {
            Some("Требуются права сопровождающего проекта")
        } else if !writable {
            Some("Доступно только чтение")
        } else if busy && action != "reconcile" {
            Some("Сначала завершите или восстановите текущую операцию")
        } else if jobs
            && matches!(
                action,
                "start"
                    | "stop"
                    | "begin_session"
                    | "end_session"
                    | "recover_session"
                    | "close"
                    | "convert_to_stand"
            )
        {
            Some("Проверка, сборка или доставка ещё удерживает окружение")
        } else if matches!(action, "stop" | "close" | "convert_to_stand") && session.is_some() {
            Some("Сначала закончите рабочую сессию")
        } else if action == "close"
            && (workspace.runtime != "stopped"
                || workspace.desired_runtime != "stopped"
                || workspace.observed_at.is_none())
        {
            Some("Сначала подтвердите остановку окружения")
        } else if action == "convert_to_stand"
            && (workspace.runtime != "running"
                || workspace.desired_runtime != "running"
                || workspace.observed_at.is_none())
        {
            Some("Сначала подтвердите работу окружения")
        } else if action == "begin_session" && session.is_some() {
            Some("В окружении уже есть рабочая сессия")
        } else if !matches!(action, "observe" | "reconcile" | "recover_session")
            && session.is_some_and(|session| session.actor_id != actor)
        {
            Some("Окружение занято другим исполнителем")
        } else if matches!(action, "prepare" | "check" | "build" | "end_session")
            && session.is_none()
        {
            Some("Сначала начните рабочую сессию")
        } else if matches!(action, "check" | "build") && workspace.preparation != "prepared" {
            Some("Сначала подготовьте исходники и инструменты")
        } else if action == "prepare"
            && workspace
                .local_preparation
                .as_object()
                .is_none_or(|value| value.is_empty())
        {
            Some("Подготовьте локальные исходники командой cicd-cli dev-workspace prepare")
        } else if action == "recover_session" && session.is_none() {
            Some("Активной сессии нет")
        } else {
            None
        };
        ActionAvailability {
            action: action.to_owned(),
            allowed: reason.is_none(),
            reason: reason.map(str::to_owned),
        }
    })
    .collect()
}
