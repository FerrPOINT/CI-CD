//! Projects + memberships vertical (ADR-0012).

use super::dto::ProjectMembershipInput;
use super::{ApiError, ApiResult, AppState, PageParams, pool};
use crate::execution::{
    project_membership::{self, MembershipError},
    projects::{self, CreateProject, ProjectError, UpdateProject},
};
use axum::Json;
use axum::extract::{Extension, Path, State};
use cicd_app::auth::AccessClaims;
use cicd_infra::projects::{Project, memberships::ProjectMembership};
use std::sync::Arc;
use uuid::Uuid;

impl From<ProjectError> for ApiError {
    fn from(error: ProjectError) -> Self {
        match error {
            ProjectError::Invalid(message) => Self::bad_request(message),
            ProjectError::Unavailable => Self::unavailable(),
            ProjectError::Unauthorized => Self::unauthorized(),
            ProjectError::NotFound => Self::not_found(),
            ProjectError::Database(error) => Self::internal(error),
            ProjectError::Delete(error) => Self::resource_delete(error),
        }
    }
}

impl From<MembershipError> for ApiError {
    fn from(error: MembershipError) -> Self {
        match error {
            MembershipError::InvalidRole => Self::bad_request(error.to_string()),
            MembershipError::NotFound => Self::not_found(),
            MembershipError::UserNotFound => Self::not_found_named("user"),
            MembershipError::LastMaintainer | MembershipError::AgentBindingRequired => {
                Self::conflict(error.to_string())
            }
            MembershipError::Forbidden => Self::forbidden(),
            MembershipError::Unavailable => Self::unavailable(),
            MembershipError::ProjectionRequired
            | MembershipError::InvalidProjection
            | MembershipError::AgentUnconfirmed => Self::service_unavailable(error.to_string()),
            MembershipError::Storage(source) => Self::internal(source),
            MembershipError::Identity(source) => source.into(),
            MembershipError::Deadline(source) => source.into(),
        }
    }
}

#[utoipa::path(post, path="/api/v1/projects", tag="projects", request_body=CreateProject, responses((status=200, body=Project), (status=400, description="validation error")))]
pub(crate) async fn create_project(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<AccessClaims>>,
    Json(input): Json<CreateProject>,
) -> ApiResult<Project> {
    let project = projects::create(
        state.pool.as_ref(),
        claims.as_ref().map(|claims| &claims.0),
        input,
    )
    .await?;
    Ok(Json(project))
}

#[utoipa::path(get, path="/api/v1/projects", tag="projects", params(PageParams), responses((status=200, body=[Project])))]
pub(crate) async fn list_projects(
    State(state): State<Arc<AppState>>,
    claims: Option<Extension<AccessClaims>>,
    axum::extract::Query(page): axum::extract::Query<PageParams>,
) -> ApiResult<Vec<Project>> {
    let (limit, offset) = page.bounded();
    let projects = projects::list(
        state.pool.as_ref(),
        state.auth_secret.is_some(),
        claims.as_ref().map(|claims| &claims.0),
        limit,
        offset,
    )
    .await?;
    Ok(Json(projects))
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/memberships", tag="memberships", params(("project_id"=Uuid, Path)), responses((status=200, body=[ProjectMembership]), (status=404)))]
pub(crate) async fn list_project_memberships(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<Vec<ProjectMembership>> {
    let rows = project_membership::list(pool(&state)?, project_id).await?;
    Ok(Json(rows))
}

#[utoipa::path(post, path="/api/v1/projects/{project_id}/memberships", tag="memberships", request_body=ProjectMembershipInput, params(("project_id"=Uuid, Path)), responses((status=200, body=ProjectMembership), (status=400), (status=404), (status=409, description="Project must keep at least one maintainer")))]
pub(crate) async fn upsert_project_membership(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    identity: Option<Extension<crate::request_identity::VerifiedRequestIdentity>>,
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
    identity: Option<Extension<crate::request_identity::VerifiedRequestIdentity>>,
) -> ApiResult<serde_json::Value> {
    project_membership::revoke(
        pool(&state)?,
        project_id,
        user_id,
        identity.as_ref().map(|identity| &identity.0),
    )
    .await?;
    Ok(Json(
        serde_json::json!({"deleted": user_id, "project_id": project_id}),
    ))
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}", tag="projects", params(("project_id"=Uuid, Path)), responses((status=200, body=Project), (status=404)))]
pub(crate) async fn get_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<Project> {
    let project = projects::get(state.pool.as_ref(), project_id).await?;
    Ok(Json(project))
}

#[utoipa::path(patch, path="/api/v1/projects/{project_id}", tag="projects", request_body=UpdateProject, params(("project_id"=Uuid, Path)), responses((status=200, body=Project), (status=404)))]
pub(crate) async fn update_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    Json(input): Json<UpdateProject>,
) -> ApiResult<Project> {
    let project = projects::update(state.pool.as_ref(), project_id, input).await?;
    Ok(Json(project))
}

#[utoipa::path(delete, path="/api/v1/projects/{project_id}", tag="projects", params(("project_id"=Uuid, Path)), responses((status=200), (status=404), (status=409, description="Resource retained by immutable SDLC workspace history")))]
pub(crate) async fn delete_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let deleted = projects::delete(state.pool.as_ref(), project_id).await?;
    Ok(Json(serde_json::json!({"deleted": deleted})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
        routing::{get, post},
    };
    use tower::ServiceExt;

    fn project_router() -> Router {
        let config = crate::config::RuntimeConfig::from_env_source(|_| None, false).unwrap();
        Router::new()
            .route("/projects", get(list_projects).post(create_project))
            .route(
                "/projects/{project_id}",
                get(get_project)
                    .patch(update_project)
                    .delete(delete_project),
            )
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
    async fn project_reads_and_deletion_preserve_the_unavailable_error_envelope() {
        let project = "/projects/00000000-0000-0000-0000-000000000001";
        for (method, path) in [("GET", "/projects"), ("GET", project), ("DELETE", project)] {
            let response = project_router()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["code"], "unavailable");
            assert_eq!(body["error"]["message"], "database is unavailable");
        }
    }

    #[tokio::test]
    async fn membership_grant_validates_role_before_persistence() {
        for (role, status) in [
            ("admin", StatusCode::BAD_REQUEST),
            ("user", StatusCode::BAD_REQUEST),
            (" service_account ", StatusCode::BAD_REQUEST),
            (" ", StatusCode::BAD_REQUEST),
            ("maintainer", StatusCode::SERVICE_UNAVAILABLE),
            (" developer ", StatusCode::SERVICE_UNAVAILABLE),
            ("viewer", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let response = project_router()
                .oneshot(
                    Request::post(format!("/projects/{}/memberships", Uuid::new_v4()))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"user_id": Uuid::new_v4(), "role": role})
                                .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{role}");
            let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let (code, message) = if status == StatusCode::BAD_REQUEST {
                (
                    "invalid_request",
                    "role (maintainer, developer, viewer) is required",
                )
            } else {
                ("unavailable", "database is unavailable")
            };
            assert_eq!(body["error"]["code"], code, "{role}");
            assert_eq!(body["error"]["message"], message, "{role}");
        }
    }

    #[test]
    fn membership_operational_errors_keep_their_http_contract() {
        for (error, status, message) in [
            (MembershipError::UserNotFound, StatusCode::NOT_FOUND, "user"),
            (
                MembershipError::LastMaintainer,
                StatusCode::CONFLICT,
                "project must keep at least one maintainer",
            ),
            (
                MembershipError::AgentBindingRequired,
                StatusCode::CONFLICT,
                "default_agent_project_binding_required",
            ),
            (
                MembershipError::AgentUnconfirmed,
                StatusCode::SERVICE_UNAVAILABLE,
                "default_agent_principal_unconfirmed",
            ),
            (
                MembershipError::Deadline(crate::git_host::DeadlineError::Expired),
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            ),
            (
                MembershipError::Deadline(crate::git_host::DeadlineError::InvalidTimestamp),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
        ] {
            let mapped = ApiError::from(error);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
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
