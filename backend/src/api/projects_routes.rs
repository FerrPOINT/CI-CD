//! Projects + memberships vertical (ADR-0012).

use super::dto::{CreateProject, ProjectMembership, ProjectMembershipInput};
use super::pipelines_routes::valid_project_role;
use super::{ApiError, ApiResult, AppState, PageParams, pool};
use axum::Json;
use axum::extract::{Extension, Path, State};
use cicd_app::{Role, auth::AccessClaims};
use cicd_domain::repository_url::validate_repository_url;
use cicd_infra::projects::{Project, ProjectVisibility};
use serde::{Deserialize, Deserializer};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

#[utoipa::path(post, path="/api/v1/projects", tag="projects", request_body=CreateProject, responses((status=200, body=Project), (status=400, description="validation error")))]
pub(crate) async fn create_project(
    State(state): State<Arc<AppState>>,
    claims: Option<axum::Extension<cicd_app::auth::AccessClaims>>,
    Json(input): Json<CreateProject>,
) -> ApiResult<Project> {
    if input.name.trim().is_empty() || input.repository_url.trim().is_empty() {
        return Err(ApiError::bad_request(
            "name and repository_url are required",
        ));
    }
    validate_repository_url(&input.repository_url).map_err(ApiError::bad_request)?;
    let db = pool(&state)?;
    // Validate the tenant exists when the project targets one (AUTHORIZATION).
    if let Some(tenant_id) = input.tenant_id {
        let exists: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1 AND status = 'active'")
                .bind(tenant_id)
                .fetch_optional(db)
                .await
                .map_err(ApiError::internal)?;
        if exists.is_none() {
            return Err(ApiError::bad_request("unknown or suspended tenant"));
        }
    }
    let project = sqlx::query_as::<_, Project>(
        "INSERT INTO projects (id, name, repository_url, default_branch, tenant_id) VALUES ($1, $2, $3, $4, $5) RETURNING id, name, repository_url, default_branch, max_running_jobs, created_at"
    ).bind(Uuid::new_v4()).bind(input.name.trim()).bind(input.repository_url.trim()).bind(input.default_branch.unwrap_or_else(|| "main".into())).bind(input.tenant_id).fetch_one(db).await.map_err(ApiError::internal)?;
    if let Some(axum::Extension(claims)) = claims {
        if let Some(role) = default_project_role(&claims.role) {
            upsert_project_membership_record(db, project.id, claims.sub, role).await?;
        }
    }
    Ok(Json(project))
}

#[utoipa::path(get, path="/api/v1/projects", tag="projects", params(PageParams), responses((status=200, body=[Project])))]
pub(crate) async fn list_projects(
    State(state): State<Arc<AppState>>,
    claims: Option<axum::Extension<cicd_app::auth::AccessClaims>>,
    axum::extract::Query(page): axum::extract::Query<PageParams>,
) -> ApiResult<Vec<Project>> {
    let (limit, offset) = page.bounded();
    let db = pool(&state)?;
    let visibility = if state.auth_secret.is_some() {
        let claims = claims.ok_or_else(ApiError::unauthorized)?.0;
        let role = Role::parse(&claims.role).ok_or_else(ApiError::unauthorized)?;
        let Some(visibility) = project_visibility(&claims, role) else {
            return Ok(Json(Vec::new()));
        };
        visibility
    } else {
        ProjectVisibility::All
    };
    let projects = cicd_infra::projects::list_projects(db, visibility, limit, offset)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(projects))
}

fn project_visibility(claims: &AccessClaims, role: Role) -> Option<ProjectVisibility> {
    if claims.role == "service_account" {
        return claims.token_project_id.map(ProjectVisibility::Bound);
    }
    Some(match role {
        Role::Admin => claims.token_project_id.map_or(ProjectVisibility::All, ProjectVisibility::Bound),
        _ => ProjectVisibility::Member {
            user_id: claims.sub,
            project_id: claims.token_project_id,
        },
    })
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/memberships", tag="memberships", params(("project_id"=Uuid, Path)), responses((status=200, body=[ProjectMembership]), (status=404)))]
pub(crate) async fn list_project_memberships(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<Vec<ProjectMembership>> {
    let db = pool(&state)?;
    ensure_project_exists(db, project_id).await?;
    let rows = sqlx::query_as::<_, ProjectMembership>(
        "SELECT m.project_id, m.user_id, u.username, u.enabled AS user_enabled, \
                m.role, m.created_at, m.updated_at \
         FROM project_memberships m \
         JOIN users u ON u.id = m.user_id \
         WHERE m.project_id = $1 \
         ORDER BY m.role, u.username",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(rows))
}

#[utoipa::path(post, path="/api/v1/projects/{project_id}/memberships", tag="memberships", request_body=ProjectMembershipInput, params(("project_id"=Uuid, Path)), responses((status=200, body=ProjectMembership), (status=400), (status=404)))]
pub(crate) async fn upsert_project_membership(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    identity: Option<Extension<super::authz_mw::VerifiedRequestIdentity>>,
    Json(input): Json<ProjectMembershipInput>,
) -> ApiResult<ProjectMembership> {
    let role = input.role.trim();
    if !valid_project_role(role) {
        return Err(ApiError::bad_request(
            "role (maintainer, developer, viewer) is required",
        ));
    }
    let db = pool(&state)?;
    ensure_project_exists(db, project_id).await?;
    ensure_user_exists(db, input.user_id).await?;
    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    let owner = central_machine_membership_owner(
        &mut tx,
        identity.as_ref().map(|v| &v.0),
        input.user_id,
        true,
    )
    .await?;
    let membership =
        upsert_project_membership_record(&mut *tx, project_id, input.user_id, role).await?;
    let audit_actor = match owner {
        Some((actor, _)) => format!("{actor}:{}:{}", membership.user_id, membership.role),
        None => format!("{}:{}", membership.user_id, membership.role),
    };
    let identity_refs: Vec<_> = owner
        .map(|v| v.0)
        .into_iter()
        .chain([membership.user_id])
        .map(|id| serde_json::json!({"kind":"local_user_id","alias":id}))
        .collect();
    crate::platform::audit_with_refs(
        &mut *tx,
        "project_membership.upserted",
        "project",
        project_id,
        Some(&audit_actor),
        Some(serde_json::json!(identity_refs)),
    )
    .await?;
    if let Some((_, clock)) = owner {
        clock.bind_commit_clock(&mut tx).await?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(membership))
}

#[utoipa::path(delete, path="/api/v1/projects/{project_id}/memberships/{user_id}", tag="memberships", params(("project_id"=Uuid, Path), ("user_id"=Uuid, Path)), responses((status=200), (status=404), (status=409)))]
pub(crate) async fn delete_project_membership(
    State(state): State<Arc<AppState>>,
    Path((project_id, user_id)): Path<(Uuid, Uuid)>,
    identity: Option<Extension<super::authz_mw::VerifiedRequestIdentity>>,
) -> ApiResult<serde_json::Value> {
    let db = pool(&state)?;
    ensure_project_exists(db, project_id).await?;
    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    let owner =
        central_machine_membership_owner(&mut tx, identity.as_ref().map(|v| &v.0), user_id, false)
            .await?;
    let Some(role) = sqlx::query_scalar::<_, String>(
        "SELECT role FROM project_memberships WHERE project_id = $1 AND user_id = $2",
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    else {
        return Err(ApiError::not_found());
    };
    if role == "maintainer" {
        let maintainer_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM project_memberships WHERE project_id = $1 AND role = 'maintainer'",
        )
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
        if maintainer_count <= 1 {
            return Err(ApiError::conflict(
                "project must keep at least one maintainer",
            ));
        }
    }
    sqlx::query("DELETE FROM project_memberships WHERE project_id = $1 AND user_id = $2")
        .bind(project_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let audit_actor = match owner {
        Some((actor, _)) => format!("{actor}:{user_id}"),
        None => user_id.to_string(),
    };
    let identity_refs: Vec<_> = owner
        .map(|v| v.0)
        .into_iter()
        .chain([user_id])
        .map(|id| serde_json::json!({"kind":"local_user_id","alias":id}))
        .collect();
    crate::platform::audit_with_refs(
        &mut *tx,
        "project_membership.deleted",
        "project",
        project_id,
        Some(&audit_actor),
        Some(serde_json::json!(identity_refs)),
    )
    .await?;
    if let Some((_, clock)) = owner {
        clock.bind_commit_clock(&mut tx).await?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(
        serde_json::json!({"deleted": user_id, "project_id": project_id}),
    ))
}

/// Human project authority may enroll an already authenticated central machine.
/// Central human grants remain owned by Auth, not this local membership API.
async fn central_machine_membership_owner(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    identity: Option<&super::authz_mw::VerifiedRequestIdentity>,
    target: Uuid,
    grant: bool,
) -> Result<Option<(Uuid, crate::git_host::GitDeadline)>, ApiError> {
    if std::env::var_os("CICD_AUTH__CENTRAL_JWKS_URI").is_none() {
        return Ok(None);
    }
    let identity = identity.ok_or_else(ApiError::forbidden)?;
    let central = identity.central.as_ref().ok_or_else(ApiError::forbidden)?;
    if identity.product_personal.is_some()
        || identity.claims.service_account_name.is_some()
        || identity.claims.role == "service_account"
        || !central.is_human()
        || identity.claims.sub == target
    {
        return Err(ApiError::forbidden());
    }
    identity.require_scope("ci-cd:write")?;
    let (kind, enabled, subject): (String, bool, Option<String>) =
        sqlx::query_as("SELECT role,enabled,central_sub FROM users WHERE id=$1 FOR SHARE")
            .bind(target)
            .fetch_optional(&mut **tx)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::not_found_named("user"))?;
    let subject = subject.as_deref().and_then(|value| {
        Uuid::parse_str(value)
            .ok()
            .filter(|id| !id.is_nil() && id.to_string() == value)
    });
    if kind != "service_account"
        || (grant && !enabled)
        || subject.is_none()
        || subject.is_some_and(|id| id.to_string() == central.context.user_id)
    {
        return Err(ApiError::forbidden());
    }
    let clock = crate::git_host::GitDeadline::native(
        identity
            .original_deadline()?
            .ok_or_else(ApiError::forbidden)?,
    )?;
    Ok(Some((identity.claims.sub, clock)))
}

async fn ensure_project_exists(db: &PgPool, project_id: Uuid) -> Result<(), ApiError> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE id = $1)")
        .bind(project_id)
        .fetch_one(db)
        .await
        .map_err(ApiError::internal)?;
    if exists {
        Ok(())
    } else {
        Err(ApiError::not_found())
    }
}

async fn ensure_user_exists(db: &PgPool, user_id: Uuid) -> Result<(), ApiError> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1)")
        .bind(user_id)
        .fetch_one(db)
        .await
        .map_err(ApiError::internal)?;
    if exists {
        Ok(())
    } else {
        Err(ApiError::not_found_named("user"))
    }
}

async fn upsert_project_membership_record<'e, E>(
    db: E,
    project_id: Uuid,
    user_id: Uuid,
    role: &str,
) -> Result<ProjectMembership, ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query_as::<_, ProjectMembership>(
        "WITH upsert AS ( \
             INSERT INTO project_memberships (project_id, user_id, role) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (project_id, user_id) DO UPDATE \
                 SET role = EXCLUDED.role, updated_at = now() \
             RETURNING project_id, user_id, role, created_at, updated_at \
         ) \
         SELECT upsert.project_id, upsert.user_id, u.username, u.enabled AS user_enabled, \
                upsert.role, upsert.created_at, upsert.updated_at \
         FROM upsert JOIN users u ON u.id = upsert.user_id",
    )
    .bind(project_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(db)
    .await
    .map_err(ApiError::internal)
}

fn default_agent_subjects(
    raw: Option<&str>,
    required: bool,
) -> Result<std::collections::BTreeMap<Uuid, String>, ApiError> {
    use serde::de::{MapAccess, Visitor};
    struct Subjects;
    impl<'de> Visitor<'de> for Subjects {
        type Value = std::collections::BTreeMap<Uuid, String>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("unique canonical subjects mapped to catalog professions")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
            let mut result = Self::Value::new();
            while let Some((subject, role)) = input.next_entry::<String, String>()? {
                let id = subject
                    .parse::<Uuid>()
                    .ok()
                    .filter(|id| !id.is_nil() && id.to_string() == subject);
                let valid_role = role.len() >= 2
                    && role.len() <= 32
                    && role.as_bytes()[0].is_ascii_lowercase()
                    && role
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                let id = id.filter(|_| valid_role).ok_or_else(|| {
                    <A::Error as serde::de::Error>::custom("invalid catalog subject or profession")
                })?;
                if result.insert(id, role).is_some() {
                    return Err(<A::Error as serde::de::Error>::custom(
                        "duplicate catalog subject",
                    ));
                }
            }
            Ok(result)
        }
    }
    let Some(raw) = raw else {
        return if required {
            Err(ApiError::service_unavailable(
                "default_agent_projection_required",
            ))
        } else {
            Ok(std::collections::BTreeMap::new())
        };
    };
    let mut input = serde_json::Deserializer::from_str(raw);
    let result = serde::Deserializer::deserialize_map(&mut input, Subjects)
        .map_err(|_| ApiError::service_unavailable("invalid_default_agent_projection"))?;
    input
        .end()
        .map_err(|_| ApiError::service_unavailable("invalid_default_agent_projection"))?;
    if result.is_empty() {
        return Err(ApiError::service_unavailable(
            "default_agent_projection_required",
        ));
    }
    Ok(result)
}

fn default_agent_project_role(profession: &str) -> &'static str {
    match profession {
        "developer" | "devops" => "developer",
        _ => "viewer",
    }
}

/// Base publishes installed catalog identities; this project owner grants only
/// the existing project membership, atomically with its real repository binding.
pub(crate) async fn enroll_default_agents(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    repository: Uuid,
    identity: Option<&super::authz_mw::VerifiedRequestIdentity>,
) -> Result<(), ApiError> {
    let raw = std::env::var("CICD_DEFAULT_AGENT_SUBJECTS_JSON")
        .map(Some)
        .or_else(|error| match error {
            std::env::VarError::NotPresent => Ok(None),
            _ => Err(ApiError::service_unavailable(
                "invalid_default_agent_projection",
            )),
        })?;
    let subjects = default_agent_subjects(
        raw.as_deref(),
        state.config.sdlc_workspace.tracker_read_url.is_some()
            || state.config.sdlc_workspace.operation_subject.is_some(),
    )?;
    if subjects.is_empty() {
        return Ok(());
    }
    let identity = identity.ok_or_else(ApiError::forbidden)?;
    if identity.claims.role == "service_account" || identity.claims.service_account_name.is_some() {
        return Err(ApiError::forbidden());
    }
    identity.require_scope("ci-cd:write")?;
    let human: Option<(bool, String, String)> = sqlx::query_as("SELECT u.enabled,u.role,coalesce((SELECT m.role FROM project_memberships m WHERE m.project_id=$2 AND m.user_id=u.id FOR SHARE),'') FROM users u WHERE u.id=$1 FOR SHARE OF u")
        .bind(identity.claims.sub).bind(project)
        .fetch_optional(&mut **tx).await.map_err(ApiError::internal)?;
    if !human.is_some_and(|(enabled, kind, role)| {
        enabled
            && kind != "service_account"
            && (role == "maintainer"
                || matches!(identity.claims.role.as_str(), "admin" | "maintainer"))
    }) {
        return Err(ApiError::forbidden());
    }
    let binding: Option<Uuid> = sqlx::query_scalar("SELECT p.id FROM projects p JOIN repository_catalog r ON r.id=p.repository_id JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE p.id=$1 AND r.id=$2 AND r.ready AND c.state='active' FOR UPDATE OF p FOR SHARE OF r,c")
        .bind(project).bind(repository).fetch_optional(&mut **tx).await.map_err(ApiError::internal)?;
    binding.ok_or_else(|| ApiError::conflict("default_agent_project_binding_required"))?;
    for (subject, profession) in subjects {
        let user: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE central_sub=$1 AND role='service_account' AND enabled FOR SHARE")
            .bind(subject.to_string()).fetch_optional(&mut **tx).await.map_err(ApiError::internal)?;
        let user = user
            .ok_or_else(|| ApiError::service_unavailable("default_agent_principal_unconfirmed"))?;
        let role = default_agent_project_role(&profession);
        let changed = sqlx::query("INSERT INTO project_memberships(project_id,user_id,role) VALUES($1,$2,$3) ON CONFLICT(project_id,user_id) DO UPDATE SET role=EXCLUDED.role,updated_at=now() WHERE project_memberships.role='viewer' AND EXCLUDED.role='developer'")
            .bind(project).bind(user).bind(role).execute(&mut **tx).await.map_err(ApiError::internal)?;
        if changed.rows_affected() != 0 {
            crate::platform::audit_with_refs(
                &mut **tx,
                "project_membership.upserted",
                "project",
                project,
                Some(&format!("{}:{user}:{role}", identity.claims.sub)),
                Some(serde_json::json!([{"kind":"local_user_id","alias":user}])),
            )
            .await?;
        }
    }
    let clock = match identity.central.as_ref() {
        Some(central) => crate::git_host::GitDeadline::identity(central),
        None => crate::git_host::GitDeadline::native(
            identity
                .original_deadline()?
                .ok_or_else(ApiError::forbidden)?,
        )?,
    };
    clock.bind_commit_clock(tx).await
}

pub(crate) fn default_project_role(global_role: &str) -> Option<&'static str> {
    match crate::authz::Role::parse(global_role)? {
        crate::authz::Role::Admin | crate::authz::Role::Maintainer => Some("maintainer"),
        crate::authz::Role::Developer => Some("developer"),
        crate::authz::Role::Viewer => None,
    }
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}", tag="projects", params(("project_id"=Uuid, Path)), responses((status=200, body=Project), (status=404)))]
pub(crate) async fn get_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<Project> {
    let project = sqlx::query_as::<_, Project>(
        "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(pool(&state)?)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(project))
}

fn deserialize_present_nullable_i32<'de, D>(
    deserializer: D,
) -> Result<Option<Option<i32>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<i32>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, Default, utoipa::ToSchema)]
pub(crate) struct UpdateProject {
    pub(crate) name: Option<String>,
    pub(crate) repository_url: Option<String>,
    pub(crate) default_branch: Option<String>,
    /// K4.3 dispatch fairness: max concurrently active-leased jobs for this
    /// project (>=1). Omit to keep; null clears the limit.
    #[serde(default, deserialize_with = "deserialize_present_nullable_i32")]
    pub(crate) max_running_jobs: Option<Option<i32>>,
}

#[utoipa::path(patch, path="/api/v1/projects/{project_id}", tag="projects", request_body=UpdateProject, params(("project_id"=Uuid, Path)), responses((status=200, body=Project), (status=404)))]
pub(crate) async fn update_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    Json(input): Json<UpdateProject>,
) -> ApiResult<Project> {
    if let (None, None, None, None) = (
        &input.name,
        &input.repository_url,
        &input.default_branch,
        &input.max_running_jobs,
    ) {
        return Err(ApiError::bad_request(
            "at least one of name, repository_url, default_branch, max_running_jobs is required",
        ));
    }
    if let Some(cap) = input.max_running_jobs.flatten()
        && !(1..=4096).contains(&cap)
    {
        return Err(ApiError::bad_request(
            "max_running_jobs must be between 1 and 4096",
        ));
    }
    for field in [&input.name, &input.repository_url, &input.default_branch]
        .into_iter()
        .flatten()
    {
        if field.trim().is_empty() {
            return Err(ApiError::bad_request("fields cannot be empty"));
        }
    }
    if let Some(url) = &input.repository_url {
        validate_repository_url(url).map_err(ApiError::bad_request)?;
    }
    let project = sqlx::query_as::<_, Project>(
        "UPDATE projects SET name = COALESCE($2, name), repository_url = COALESCE($3, repository_url), default_branch = COALESCE($4, default_branch), max_running_jobs = CASE WHEN $5 THEN $6 ELSE max_running_jobs END WHERE id = $1 RETURNING id, name, repository_url, default_branch, max_running_jobs, created_at",
    )
    .bind(project_id)
    .bind(input.name.as_deref().map(str::trim))
    .bind(input.repository_url.as_deref().map(str::trim))
    .bind(input.default_branch.as_deref().map(str::trim))
    .bind(input.max_running_jobs.is_some())
    .bind(input.max_running_jobs.flatten())
    .fetch_optional(pool(&state)?)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(project))
}

#[utoipa::path(delete, path="/api/v1/projects/{project_id}", tag="projects", params(("project_id"=Uuid, Path)), responses((status=200), (status=404), (status=409, description="Resource retained by immutable SDLC workspace history")))]
pub(crate) async fn delete_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let deleted = sqlx::query_scalar::<_, Uuid>("DELETE FROM projects WHERE id = $1 RETURNING id")
        .bind(project_id)
        .fetch_optional(pool(&state)?)
        .await
        .map_err(ApiError::resource_delete)?
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(serde_json::json!({"deleted": deleted})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
        routing::{patch, post},
    };
    use tower::ServiceExt;

    #[test]
    fn project_list_respects_credential_binding_and_principal_kind() {
        let user_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();
        let mut claims: AccessClaims = serde_json::from_value(serde_json::json!({
            "sub": user_id, "role": "service_account", "iat": 0
        }))
        .unwrap();
        assert_eq!(project_visibility(&claims, Role::Developer), None);
        claims.token_project_id = Some(project_id);
        assert_eq!(
            project_visibility(&claims, Role::Developer),
            Some(ProjectVisibility::Bound(project_id))
        );
        claims.role = "developer".into();
        assert_eq!(
            project_visibility(&claims, Role::Developer),
            Some(ProjectVisibility::Member {
                user_id,
                project_id: Some(project_id)
            })
        );
        claims.role = "admin".into();
        assert_eq!(
            project_visibility(&claims, Role::Admin),
            Some(ProjectVisibility::Bound(project_id))
        );
        claims.token_project_id = None;
        assert_eq!(
            project_visibility(&claims, Role::Admin),
            Some(ProjectVisibility::All)
        );
    }

    #[test]
    fn default_agent_projection_requires_installed_subjects_and_rejects_invalid_map() {
        assert!(default_agent_subjects(None, false).unwrap().is_empty());
        assert!(default_agent_subjects(None, true).is_err());
        let subject = Uuid::new_v4();
        for raw in [
            "{}".to_owned(),
            "[]".to_owned(),
            format!(r#"{{"{subject}":"reviewer","{subject}":"developer"}}"#),
            format!(r#"{{"{}":"reviewer"}}"#, Uuid::nil()),
            format!(r#"{{"{}":"reviewer"}}"#, subject.simple()),
            format!(r#"{{"{subject}":"Reviewer"}}"#),
            format!(r#"{{"{subject}":""}}"#),
        ] {
            assert!(default_agent_subjects(Some(&raw), true).is_err(), "{raw}");
        }
    }

    #[test]
    fn default_agent_projection_uses_stage_write_policy_without_fixed_catalog_size() {
        let subject = Uuid::new_v4();
        let map =
            default_agent_subjects(Some(&format!(r#"{{"{subject}":"release_auditor"}}"#)), true)
                .unwrap();
        assert_eq!(map.get(&subject).unwrap(), "release_auditor");
        for role in [
            "project_manager",
            "analyst",
            "architect",
            "reviewer",
            "tester",
            "release_auditor",
        ] {
            assert_eq!(default_agent_project_role(role), "viewer");
        }
        for role in ["developer", "devops"] {
            assert_eq!(default_agent_project_role(role), "developer");
        }
    }

    fn project_router() -> Router {
        let config = crate::config::RuntimeConfig::from_env_source(|_| None, false).unwrap();
        Router::new()
            .route("/projects", post(create_project))
            .route("/projects/{project_id}", patch(update_project))
            .with_state(Arc::new(AppState {
                pool: None,
                namespace_admission_pool: None,
                auth_secret: None,
                git: config.git.to_git_config(),
                config,
                running_jobs: None,
                rate_limiter: Arc::new(crate::rate_limit::RateLimiter::default()),
            }))
    }

    #[tokio::test]
    async fn repository_url_invalid_create_and_patch_are_rejected_before_persistence() {
        for url in [
            "not-a-repository-url",
            "file:///tmp/repo.git",
            "https://",
            "git@example.test:",
            "ssh://-bad/team/repo.git",
            "git@-bad:team/repo.git",
            "ssh://-bad@example.test/team/repo.git",
            "-bad@example.test:team/repo.git",
            "ssh://%2Dbad@example.test/team/repo.git",
            "ssh://%2dbad@example.test/team/repo.git",
        ] {
            for method in ["POST", "PATCH"] {
                let path = if method == "POST" {
                    "/projects"
                } else {
                    "/projects/00000000-0000-0000-0000-000000000001"
                };
                let response = project_router()
                    .oneshot(
                        Request::builder()
                            .method(method)
                            .uri(path)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({"name": "Test", "repository_url": url})
                                    .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{method} {url}");
            }
        }
    }
    #[tokio::test]
    async fn repository_url_valid_create_patch_and_omitted_patch_reach_persistence() {
        for (method, body) in [
            (
                "POST",
                serde_json::json!({"name": "Test", "repository_url": "https://example.test/team/repo.git"}),
            ),
            (
                "PATCH",
                serde_json::json!({"repository_url": "git@example.test:team/repo.git"}),
            ),
            ("PATCH", serde_json::json!({"name": "Renamed"})),
        ] {
            let path = if method == "POST" {
                "/projects"
            } else {
                "/projects/00000000-0000-0000-0000-000000000001"
            };
            let response = project_router()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        }
    }
}
