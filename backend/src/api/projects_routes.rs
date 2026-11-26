//! Projects + memberships vertical (ADR-0012).

use super::dto::{CreateProject, ProjectMembershipInput};
use super::{ApiError, ApiResult, AppState, PageParams, pool};
use crate::execution::project_membership;
use axum::Json;
use axum::extract::{Extension, Path, State};
use cicd_app::{Role, auth::AccessClaims};
use cicd_domain::repository_url::validate_repository_url;
use cicd_infra::projects::{Project, ProjectVisibility, memberships::ProjectMembership};
use serde::{Deserialize, Deserializer};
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
        project_membership::grant_creator(db, project.id, claims.sub, &claims.role).await?;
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
    let rows = project_membership::list(pool(&state)?, project_id).await?;
    Ok(Json(rows))
}

#[utoipa::path(post, path="/api/v1/projects/{project_id}/memberships", tag="memberships", request_body=ProjectMembershipInput, params(("project_id"=Uuid, Path)), responses((status=200, body=ProjectMembership), (status=400), (status=404)))]
pub(crate) async fn upsert_project_membership(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    identity: Option<Extension<super::authz_mw::VerifiedRequestIdentity>>,
    Json(input): Json<ProjectMembershipInput>,
) -> ApiResult<ProjectMembership> {
    let membership = project_membership::grant(
        state.pool.as_ref(),
        project_id,
        input.user_id,
        &input.role,
        identity.as_ref().map(|identity| &identity.0),
    )
    .await?;
    Ok(Json(membership))
}

#[utoipa::path(delete, path="/api/v1/projects/{project_id}/memberships/{user_id}", tag="memberships", params(("project_id"=Uuid, Path), ("user_id"=Uuid, Path)), responses((status=200), (status=404), (status=409)))]
pub(crate) async fn delete_project_membership(
    State(state): State<Arc<AppState>>,
    Path((project_id, user_id)): Path<(Uuid, Uuid)>,
    identity: Option<Extension<super::authz_mw::VerifiedRequestIdentity>>,
) -> ApiResult<serde_json::Value> {
    project_membership::revoke(
        pool(&state)?,
        project_id,
        user_id,
        identity.as_ref().map(|identity| &identity.0),
    )
    .await?;
    Ok(Json(serde_json::json!({"deleted": user_id, "project_id": project_id})))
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

    fn project_router() -> Router {
        let config = crate::config::RuntimeConfig::from_env_source(|_| None, false).unwrap();
        Router::new()
            .route("/projects", post(create_project))
            .route("/projects/{project_id}", patch(update_project))
            .route(
                "/projects/{project_id}/memberships",
                post(upsert_project_membership),
            )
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
    async fn membership_grant_validates_role_before_persistence() {
        for (role, status) in [
            ("admin", StatusCode::BAD_REQUEST),
            (" developer ", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let response = project_router()
                .oneshot(
                    Request::post(format!("/projects/{}/memberships", Uuid::new_v4()))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"user_id": Uuid::new_v4(), "role": role}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{role}");
        }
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
