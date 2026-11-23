//! AuthN/AuthZ middleware + project/repository scope checks (ADR-0012).

use super::dto::Project;
use super::{ApiError, AppState, REQUEST_ID, pool};
use axum::extract::ConnectInfo;
use axum::extract::State;
use axum::http::Extensions;
use axum::http::Method;
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use uuid::Uuid;

/// AUTHZ_CONTRACT current mode: when CICD_AUTH_SECRET is configured, every
/// /api/v1 route except the public allowlist requires a valid Bearer JWT/PAT
/// and project-scoped resources require `project_memberships`. Without the
/// secret the API stays in trusted-network mode (open), matching CURRENT_STATE.
pub(crate) async fn request_id_mw(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| uuid::Uuid::parse_str(v).ok())
        .unwrap_or_else(uuid::Uuid::new_v4);
    REQUEST_ID
        .scope(
            id,
            pdlc_telemetry::run_with_request_id(req, next, id.to_string()),
        )
        .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RateLimitRule {
    pub(crate) class: &'static str,
    pub(crate) limit: u32,
    pub(crate) window_secs: u64,
}

pub(crate) async fn rate_limit_mw(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, ApiError> {
    if let Some(rule) = rate_limit_rule(req.method(), req.uri().path()) {
        state.rate_limiter.prune(rule.window_secs);
        let client = rate_limit_client(req.extensions());
        let key = format!("{}:{}", rule.class, client);
        if !state.rate_limiter.allow(&key, rule.limit, rule.window_secs) {
            return Err(ApiError::too_many_requests());
        }
    }
    Ok(next.run(req).await)
}

pub(crate) fn rate_limit_rule(method: &Method, path: &str) -> Option<RateLimitRule> {
    if matches!(
        path,
        "/health" | "/api/v1/health" | "/api/v1/readiness" | "/api/v1/openapi.json" | "/metrics"
    ) {
        return None;
    }
    if path == "/api/v1/auth/login" {
        return Some(RateLimitRule {
            class: "auth-login",
            limit: 30,
            window_secs: 60,
        });
    }
    if path == "/api/v1/auth/refresh" {
        return Some(RateLimitRule {
            class: "auth-refresh",
            limit: 120,
            window_secs: 60,
        });
    }
    if path == "/api/v1/auth/logout" {
        return Some(RateLimitRule {
            class: "auth-logout",
            limit: 120,
            window_secs: 60,
        });
    }
    if matches!(
        path,
        "/api/v1/internal/git-push"
            | "/api/v1/internal/development-workspace-git-check"
    ) {
        return Some(RateLimitRule {
            class: "internal-git-push",
            limit: 120,
            window_secs: 60,
        });
    }
    if path.starts_with("/api/v1/runner/") {
        return Some(RateLimitRule {
            class: "runner-protocol",
            limit: 1200,
            window_secs: 60,
        });
    }
    if path.starts_with("/git/") {
        return Some(RateLimitRule {
            class: if method == Method::POST && path.ends_with("/git-receive-pack") {
                "git-push"
            } else {
                "git-read"
            },
            limit: 240,
            window_secs: 60,
        });
    }
    if method == Method::POST && path.starts_with("/api/v1/jobs/") && path.ends_with("/artifacts") {
        return Some(RateLimitRule {
            class: "artifact-upload",
            limit: 60,
            window_secs: 60,
        });
    }
    if path.starts_with("/api/") {
        return Some(RateLimitRule {
            class: if matches!(
                *method,
                Method::POST | Method::PUT | Method::PATCH | Method::DELETE
            ) {
                "api-write"
            } else {
                "api-read"
            },
            limit: if matches!(
                *method,
                Method::POST | Method::PUT | Method::PATCH | Method::DELETE
            ) {
                600
            } else {
                1200
            },
            window_secs: 60,
        });
    }
    None
}

pub(crate) fn rate_limit_client(extensions: &Extensions) -> String {
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub(crate) async fn require_auth(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, ApiError> {
    let path = req.uri().path();
    let method = req.method().as_str().to_string();
    match crate::authz::route_access(&method, path) {
        Some(
            crate::authz::RouteAccess::Public
            | crate::authz::RouteAccess::Runner
            | crate::authz::RouteAccess::System
            | crate::authz::RouteAccess::NamespaceOwner
            | crate::authz::RouteAccess::NamespaceReader
            | crate::authz::RouteAccess::Git { .. },
        ) => return Ok(next.run(req).await),
        Some(crate::authz::RouteAccess::User { .. }) => {}
        None if path.starts_with("/api/v1/") || path.starts_with("/git/") || path == "/metrics" => {
            return Err(ApiError::not_found());
        }
        None => return Ok(next.run(req).await),
    }
    let Some(auth_secret) = state.auth_secret.as_deref() else {
        return Err(ApiError::service_unavailable(
            "CI/CD authentication is not configured",
        ));
    };
    let pool = pool(&state)?;
    let bearer = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(pdlc_auth_core::bearer_from_header);
    let mut checked_central = None;
    if let Some(token) = bearer
        && !token.starts_with("cicd_")
        && let Some(verified) = crate::central_auth::try_verified_central(token).await?
    {
        let central = &verified.context;
        if crate::delegated_credentials::has_grant(central)
            || state
                .config
                .sdlc_workspace
                .delegated_subject
                .is_some_and(|id| id.to_string() == central.user_id)
        {
            if verified.subject_kind != pdlc_auth_core::service_bridge::VerifiedSubjectKind::Agent {
                return Err(ApiError::forbidden());
            }
            let identity = crate::delegated_credentials::Identity::verified(
                central,
                &state.config.sdlc_workspace,
            )?;
            identity.route(&method, req.uri().path())?;
            let mut req = req;
            req.extensions_mut().insert(identity);
            return Ok(next.run(req).await);
        }
        if verified.subject_kind == pdlc_auth_core::service_bridge::VerifiedSubjectKind::Agent
            && crate::development_workspaces::machine::handles(method.as_str(), req.uri().path())
        {
            let (mut parts, body) = req.into_parts();
            let path = parts.uri.path().to_owned();
            let decoded_repository =
                if crate::development_workspaces::machine::repository_path(&method, &path) {
                    use axum::extract::FromRequestParts;
                    let axum::extract::Path(mut params) = axum::extract::Path::<
                        std::collections::HashMap<String, String>,
                    >::from_request_parts(
                        &mut parts, &()
                    )
                    .await
                    .map_err(|_| ApiError::bad_request("invalid_repository_path"))?;
                    params.remove("repo")
                } else {
                    None
                };
            let identity = crate::development_workspaces::machine::authenticate(
                pool,
                verified,
                method.as_str(),
                &path,
                decoded_repository.as_deref(),
            )
            .await?;
            let authority = parts
                .extensions
                .get::<pdlc_auth_core::http_authority::RequestAuthority>()
                .ok_or_else(|| ApiError::service_unavailable("Request authority guard missing"))?;
            if let Some(deadline) = identity.original_deadline()? {
                authority.restrict_to(deadline);
            }
            parts.extensions.insert(identity.claims.clone());
            parts.extensions.insert(identity);
            return Ok(next
                .run(axum::extract::Request::from_parts(parts, body))
                .await);
        }
        checked_central = Some(VerifiedRequestIdentity {
            claims: central_identity(pool, &verified).await?,
            central: Some(verified),
            product_personal: None,
        });
    }
    let is_platform_token = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            pdlc_auth_core::bearer_from_header(value).is_some_and(pdlc_auth_core::is_personal_token)
        });
    let identity = match checked_central {
        Some(identity) => identity,
        None => verified_bearer_identity(pool, auth_secret, req.headers()).await?,
    };
    if let Some(deadline) = identity.original_deadline()? {
        let authority = req
            .extensions()
            .get::<pdlc_auth_core::http_authority::RequestAuthority>()
            .ok_or_else(|| ApiError::service_unavailable("Request authority guard missing"))?;
        authority.restrict_to(deadline);
    }
    let claims = identity.claims.clone();
    if is_platform_token
        && !crate::central_auth::personal_scope_allows(
            bearer.unwrap_or_default(),
            &claims.token_scopes,
            &method,
        )
    {
        return Err(ApiError::forbidden());
    }
    // Role::parse maps machine principals ("service_account") to the
    // developer class; token scopes still constrain every route.
    let role = crate::authz::Role::parse(&claims.role).ok_or_else(ApiError::unauthorized)?;
    let path = req.uri().path().to_string();
    let native_repository = if claims.role == "service_account" {
        native_repository_ref(&method, &path)
    } else {
        None
    };
    if claims.role == "service_account"
        && (path.starts_with("/api/v1/development-workspaces/")
            || path.contains("/development-workspaces")
            || path.contains("/development-workspace-profiles")
            || path.contains("/development-workspace-tracker-projects")
            || path.starts_with("/api/v1/git-groups/")
            || (path.starts_with("/api/v1/catalog/repositories") && native_repository.is_none())
            || path.starts_with("/api/v1/workspace-")
            || path.starts_with("/api/v1/delivery-configurations"))
    {
        return Err(ApiError::forbidden());
    }
    if matches!(claims.role.as_str(), "user" | "admin")
        && claims.service_account_name.is_none()
        && !crate::authz::human_allows(claims.role == "admin", &method, &path)
    {
        return Err(ApiError::forbidden());
    }
    let (mut parts, body) = req.into_parts();
    // Native repository metadata and sync retain their project/scopes boundary.
    // Human requests consume common admission through their existing adapters.
    let read_storage = if native_repository.is_some() {
        None
    } else {
        crate::space_admission::repository_request_storage(pool, &mut parts).await?
    };
    let write_route = parts
        .extensions
        .get::<axum::extract::MatchedPath>()
        .is_some_and(|route| {
            crate::space_admission::repository_write_route(&parts.method, route.as_str())
        });
    let mut write_permit = None;
    let read_proof = match read_storage.as_ref() {
        Some(storage) if crate::space_admission::active(pool).await? => {
            identity.require_scope(if write_route {
                "ci-cd:write"
            } else {
                "ci-cd:read"
            })?;
            let proof =
                crate::space_admission::repository(pool, storage, &identity, write_route).await?;
            if write_route {
                let (_, min_role) = crate::authz::required_role(&method, &path);
                write_permit = Some(crate::space_admission::RepositoryWrite::confirmed(
                    proof,
                    storage.clone(),
                    claims.sub,
                    min_role,
                ));
                None
            } else {
                Some(proof)
            }
        }
        _ => None,
    };
    if let Some(authority) = parts
        .extensions
        .get::<pdlc_auth_core::http_authority::RequestAuthority>()
    {
        if let Some(proof) = read_proof.as_ref() {
            authority.restrict_to(proof.monotonic_deadline());
        }
        if let Some(permit) = write_permit.as_ref() {
            authority.restrict_to(permit.proof().monotonic_deadline());
        }
    }
    let scope_ref = read_storage
        .as_ref()
        .map(|storage| ProjectScopeRef::Repository(storage.clone()))
        .or(native_repository)
        .or_else(|| project_scope_ref(&path));
    let scope_allowed = if read_proof.is_some() {
        // Confirmed common visibility replaces legacy read membership, not
        // credential assignment. An explicitly project-bound token stays bound.
        match claims.token_project_id {
            Some(project) => {
                repository_linked_to_project(
                    pool,
                    read_storage.as_deref().ok_or_else(ApiError::forbidden)?,
                    project,
                )
                .await?
            }
            None => true,
        }
    } else {
        project_scope_allows(&state, &claims, role, &method, &path, scope_ref).await?
    };
    let narrow_pull_scope = parts
        .extensions
        .get::<axum::extract::MatchedPath>()
        .and_then(|route| pull_token_scope(&method, route.as_str()));
    let allowed = (api_token_scope_allows(&claims, &method)
        || narrow_pull_scope.is_some_and(|scope| bearer_token_has_scope(&claims, scope)))
        && crate::authz::allows(role, &method, &path)
        && scope_allowed;
    if !allowed {
        if let Some(pool) = state.pool.as_ref() {
            let _ = crate::platform::audit_principal(
                pool,
                "auth.denied",
                "route",
                claims.sub,
                Some(&format!("{method} {path}")),
                claims.sub,
            )
            .await;
        }
        return Err(ApiError::forbidden());
    }
    if let Some(permit) = write_permit.as_ref() {
        parts.extensions.insert(permit.clone());
    }
    if read_proof.is_some() {
        parts
            .extensions
            .insert(crate::space_admission::RepositoryRead);
    }
    let mut pipeline_origin = crate::pipeline_authority::Origin::from_identity(&identity)?;
    if let Some(permit) = write_permit.as_ref() {
        pipeline_origin = pipeline_origin
            .map(|origin| origin.restrict(crate::git_host::GitDeadline::admission(permit.proof())));
    }
    let local_user = claims.sub;
    let central_authority = identity.central.clone();
    let product_authority = identity.product_personal.clone();
    parts.extensions.insert(claims);
    parts.extensions.insert(identity);
    let req = axum::extract::Request::from_parts(parts, body);
    let dispatch = crate::pipeline_authority::with_origin(pipeline_origin, async {
        let response = next.run(req).await;
        match (read_proof, write_permit) {
            (Some(proof), _) => crate::space_admission::read_response(proof, response),
            (_, Some(permit)) => permit.response(response),
            _ => Ok(response),
        }
    });
    if let Some(verified) = central_authority {
        return pdlc_auth_core::human_request::with_human_request(local_user, &verified, dispatch)
            .await
            .map_err(|_| ApiError::forbidden())?;
    }
    if let Some(source) = product_authority {
        let context = source.context();
        return pdlc_auth_core::human_request::with_application_owner_request(
            local_user,
            &context,
            source.owner(),
            dispatch,
        )
        .await
        .map_err(|_| ApiError::forbidden())?;
    }
    dispatch.await
}

// This exception reaches the existing project/token checks, never the wider catalog API.
fn native_repository_ref(method: &str, path: &str) -> Option<ProjectScopeRef> {
    let tail = path.strip_prefix("/api/v1/catalog/repositories/")?;
    let parts: Vec<_> = tail.split('/').collect();
    let repository = Uuid::parse_str(parts.first()?).ok()?;
    let allowed = match (method, &parts[1..]) {
        ("GET", []) => true,
        ("GET", ["pulls"]) => true,
        ("GET", ["pulls", number]) => number.parse::<u32>().is_ok_and(|n| n > 0),
        (
            "GET",
            [
                "pulls",
                number,
                "comments" | "review-context" | "patch" | "tasks" | "checks",
            ],
        )
        | ("POST", ["pulls", number, "comments"]) => number.parse::<u32>().is_ok_and(|n| n > 0),
        ("GET" | "PUT", ["sync"])
        | ("POST", ["sync", "check"])
        | ("GET" | "POST", ["sync", "runs"]) => true,
        ("GET", ["sync", "runs", run]) | ("GET", ["sync", "runs", run, "refs"]) => {
            Uuid::parse_str(run).is_ok()
        }
        _ => false,
    };
    allowed.then_some(ProjectScopeRef::CatalogRepository(repository))
}

#[cfg(test)]
mod native_repository_tests {
    use super::{ProjectScopeRef, native_repository_ref};

    #[test]
    fn metadata_is_one_repository_read_without_catalog_or_write_access() {
        let id = uuid::Uuid::new_v4();
        let path = format!("/api/v1/catalog/repositories/{id}");
        assert_eq!(
            native_repository_ref("GET", &path),
            Some(ProjectScopeRef::CatalogRepository(id))
        );
        assert_eq!(
            native_repository_ref("GET", &format!("{path}/sync")),
            Some(ProjectScopeRef::CatalogRepository(id))
        );
        for suffix in [
            "pulls",
            "pulls/1",
            "pulls/1/review-context",
            "pulls/1/patch",
            "pulls/1/comments",
            "pulls/1/checks",
            "pulls/1/tasks",
        ] {
            assert_eq!(
                native_repository_ref("GET", &format!("{path}/{suffix}")),
                Some(ProjectScopeRef::CatalogRepository(id))
            );
        }
        assert_eq!(
            native_repository_ref("POST", &format!("{path}/pulls/1/comments")),
            Some(ProjectScopeRef::CatalogRepository(id))
        );
        for (method, path) in [
            ("POST", path.clone()),
            ("PUT", path.clone()),
            ("DELETE", path.clone()),
            ("POST", format!("{path}/pulls")),
            ("POST", format!("{path}/pulls/1/merge")),
            ("POST", format!("{path}/pulls/1/close")),
            ("GET", format!("{path}/group")),
            ("GET", "/api/v1/catalog/repositories".into()),
            ("GET", "/api/v1/catalog/repositories/not-a-uuid".into()),
        ] {
            assert!(
                native_repository_ref(method, &path).is_none(),
                "{method} {path}"
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectScopeRef {
    Project(Uuid),
    Pipeline(Uuid),
    Job(Uuid),
    Artifact(Uuid),
    Secret(Uuid),
    Environment(Uuid),
    Deployment(Uuid),
    Schedule(Uuid),
    Webhook(Uuid),
    OutboxDelivery(Uuid),
    DevelopmentWorkspace(Uuid),
    Repository(String),
    CatalogRepository(Uuid),
}

async fn project_scope_allows(
    state: &AppState,
    claims: &cicd_app::auth::AccessClaims,
    global_role: crate::authz::Role,
    method: &str,
    path: &str,
    scope_ref: Option<ProjectScopeRef>,
) -> Result<bool, ApiError> {
    let Some(scope_ref) = scope_ref else {
        if claims.token_id.is_some() && claims.token_project_id.is_some() {
            return Ok(method == "GET"
                && matches!(
                    path,
                    "/api/v1/projects"
                        | "/api/v1/auth/principal"
                        | "/api/v1/repository-syncs"
                        | "/api/v1/task-pulls"
                ));
        }
        return Ok(true);
    };
    let Some(pool) = state.pool.as_ref() else {
        return Err(ApiError::unavailable());
    };
    let scope_ref = match scope_ref {
        ProjectScopeRef::CatalogRepository(id) => {
            ProjectScopeRef::Repository(crate::repository_catalog::storage_by_id(pool, id).await?)
        }
        other => other,
    };
    let scope_ref = match scope_ref {
        ProjectScopeRef::Repository(name) => {
            if claims.role == "service_account" {
                return match claims.token_project_id {
                    Some(project_id) => repository_linked_to_project(pool, &name, project_id).await,
                    None => Ok(false),
                };
            }
            let (_, min_role) = crate::authz::required_role(method, path);
            return repository_scope_allows(
                pool,
                &name,
                claims.sub,
                global_role,
                min_role,
                claims.token_project_id,
            )
            .await;
        }
        other => other,
    };
    let Some(project_id) = project_id_for_scope_ref(pool, scope_ref).await? else {
        return Ok(true);
    };
    if let Some(token_project_id) = claims.token_project_id {
        if project_id != token_project_id {
            return Ok(false);
        }
    }
    if claims.role == "service_account" {
        return Ok(claims.token_project_id == Some(project_id));
    }
    if global_role == crate::authz::Role::Admin {
        return Ok(true);
    }
    let (_, min_role) = crate::authz::required_role(method, path);
    let storage: Option<String> = sqlx::query_scalar(
        "SELECT r.storage_name FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?
    .flatten();
    if let Some(storage) = storage {
        if global_role >= min_role
            && crate::repository_catalog::shared_human_repository(
                pool,
                &storage,
                claims.token_project_id,
            )
            .await?
        {
            return Ok(true);
        }
    }
    let Some(project_role) = project_membership_role(pool, claims.sub, project_id).await? else {
        return Ok(false);
    };
    Ok(project_role >= min_role)
}

fn pull_token_scope(method: &str, route: &str) -> Option<&'static str> {
    match (method, route) {
        ("POST", "/api/v1/repos/{repo}/pulls") => Some("pull:create"),
        _ => None,
    }
}

#[cfg(test)]
#[test]
fn pull_token_scopes_allow_only_their_exact_write_routes() {
    let pulls = "/api/v1/repos/{repo}/pulls";
    assert_eq!(pull_token_scope("POST", pulls), Some("pull:create"));
    assert_eq!(
        pull_token_scope("POST", "/api/v1/repos/{repo}/pulls/{number}/action"),
        None
    );
}

pub(crate) fn api_token_scope_allows(claims: &cicd_app::auth::AccessClaims, method: &str) -> bool {
    let required_scope = if matches!(method, "GET" | "HEAD" | "OPTIONS") {
        "api:read"
    } else {
        "api:write"
    };
    bearer_token_has_scope(claims, required_scope)
}

pub(crate) fn bearer_token_has_scope(
    claims: &cicd_app::auth::AccessClaims,
    required_scope: &str,
) -> bool {
    // Only mapped human sessions are unscoped. Central PATs have no local id.
    if claims.token_id.is_none() && claims.token_scopes.is_empty() {
        return true;
    }
    let required_scope = if claims.token_id.is_none() {
        match required_scope {
            "api:read" | "git:read" => "ci-cd:read",
            "api:write" | "git:write" => "ci-cd:write",
            other => other,
        }
    } else {
        required_scope
    };
    claims
        .token_scopes
        .iter()
        .any(|scope| scope == required_scope)
}

pub(crate) fn project_scope_ref(path: &str) -> Option<ProjectScopeRef> {
    let mut segments = path.trim_start_matches('/').split('/');
    if segments.next()? != "api" || segments.next()? != "v1" {
        return None;
    }
    let resource = segments.next()?;
    match resource {
        "catalog" => {
            if segments.next()? != "repositories" {
                return None;
            }
            let id = segments.next()?.parse().ok()?;
            if segments.next()? != "sync" {
                return None;
            }
            Some(ProjectScopeRef::CatalogRepository(id))
        }
        "repos" | "repositories" => segments
            .next()
            .map(|name| ProjectScopeRef::Repository(name.to_string())),
        _ => {
            let id = segments.next().and_then(|raw| Uuid::parse_str(raw).ok())?;
            match resource {
                "projects" => Some(ProjectScopeRef::Project(id)),
                "pipelines" => Some(ProjectScopeRef::Pipeline(id)),
                "jobs" => Some(ProjectScopeRef::Job(id)),
                "artifacts" => Some(ProjectScopeRef::Artifact(id)),
                "secrets" => Some(ProjectScopeRef::Secret(id)),
                "environments" => Some(ProjectScopeRef::Environment(id)),
                "deployments" => Some(ProjectScopeRef::Deployment(id)),
                "schedules" => Some(ProjectScopeRef::Schedule(id)),
                "webhooks" => Some(ProjectScopeRef::Webhook(id)),
                "outbox-deliveries" => Some(ProjectScopeRef::OutboxDelivery(id)),
                "development-workspaces" => Some(ProjectScopeRef::DevelopmentWorkspace(id)),
                _ => None,
            }
        }
    }
}

/// Checks an already resolved storage identity; public names are resolved at ingress.
pub(crate) async fn repository_scope_allows(
    pool: &PgPool,
    storage: &str,
    user_id: Uuid,
    global_role: crate::authz::Role,
    min_role: crate::authz::Role,
    token_project_id: Option<Uuid>,
) -> Result<bool, ApiError> {
    if global_role >= min_role
        && crate::repository_catalog::shared_human_repository(pool, storage, token_project_id)
            .await?
    {
        return Ok(true);
    }
    if global_role == crate::authz::Role::Admin {
        return match token_project_id {
            Some(project_id) => repository_linked_to_project(pool, storage, project_id).await,
            None => Ok(true),
        };
    }
    let roles = sqlx::query_scalar::<_, String>(
        "SELECT m.role FROM projects p JOIN project_memberships m ON m.project_id=p.id JOIN repository_catalog r ON r.id=p.repository_id WHERE r.storage_name=$1 AND m.user_id=$2 AND ($3::uuid IS NULL OR p.id=$3)",
    )
    .bind(storage)
    .bind(user_id)
    .bind(token_project_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::internal)?;
    Ok(roles
        .iter()
        .filter_map(|role| crate::authz::Role::parse(role))
        .any(|role| role >= min_role))
}

pub(crate) async fn repository_linked_to_project(
    pool: &PgPool,
    repo: &str,
    project_id: Uuid,
) -> Result<bool, ApiError> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1 AND r.storage_name=$2)",
    )
    .bind(project_id)
    .bind(repo)
    .fetch_one(pool)
    .await
    .map_err(ApiError::internal)
}

pub(crate) async fn list_projects_for_claims(
    pool: &PgPool,
    claims: &cicd_app::auth::AccessClaims,
    role: crate::authz::Role,
    limit: i64,
    offset: i64,
) -> Result<Vec<Project>, ApiError> {
    if claims.role == "service_account" {
        let Some(project_id) = claims.token_project_id else {
            return Ok(Vec::new());
        };
        return sqlx::query_as::<_, Project>(
            "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at \
             FROM projects WHERE id = $3 ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(ApiError::internal);
    }
    match (role, claims.token_project_id) {
        (crate::authz::Role::Admin, Some(project_id)) => sqlx::query_as::<_, Project>(
            "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at \
                 FROM projects WHERE id = $3 ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(ApiError::internal),
        (crate::authz::Role::Admin, None) => sqlx::query_as::<_, Project>(
            "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at \
                 FROM projects ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
        .map_err(ApiError::internal),
        (_, Some(project_id)) => sqlx::query_as::<_, Project>(
            "SELECT p.id, p.name, p.repository_url, p.default_branch, p.max_running_jobs, p.created_at \
                 FROM projects p \
                 LEFT JOIN project_memberships m ON m.project_id = p.id AND m.user_id = $3 \
                 WHERE p.id = $4 AND (m.user_id = $3 OR EXISTS(SELECT 1 FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE r.id=p.repository_id)) \
                 ORDER BY p.created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(claims.sub)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(ApiError::internal),
        (_, None) => sqlx::query_as::<_, Project>(
            // Tenant visibility (AUTHORIZATION target, bounded step): active
            // tenant membership implies read access to that tenant's projects
            // alongside the user's direct project memberships.
            "SELECT DISTINCT p.id, p.name, p.repository_url, p.default_branch, p.max_running_jobs, p.created_at \
                 FROM projects p \
                 LEFT JOIN project_memberships m ON m.project_id = p.id AND m.user_id = $3 \
                 LEFT JOIN tenant_memberships tm ON tm.user_id = $3 AND tm.tenant_id = p.tenant_id \
                 LEFT JOIN tenants t ON t.id = p.tenant_id \
                 WHERE m.user_id = $3 \
                    OR (p.tenant_id IS NOT NULL AND tm.user_id = $3 AND t.status = 'active') \
                    OR EXISTS(SELECT 1 FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE r.id=p.repository_id) \
                 ORDER BY p.created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(claims.sub)
        .fetch_all(pool)
        .await
        .map_err(ApiError::internal),
    }
}

async fn project_id_for_scope_ref(
    pool: &PgPool,
    scope_ref: ProjectScopeRef,
) -> Result<Option<Uuid>, ApiError> {
    match scope_ref {
        ProjectScopeRef::Project(id) => Ok(Some(id)),
        ProjectScopeRef::Pipeline(id) => {
            sqlx::query_scalar("SELECT project_id FROM pipelines WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::internal)
        }
        ProjectScopeRef::Job(id) => sqlx::query_scalar(
            "SELECT p.project_id FROM jobs j \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             WHERE j.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal),
        ProjectScopeRef::Artifact(id) => sqlx::query_scalar(
            "SELECT p.project_id FROM artifacts a \
             JOIN jobs j ON j.id = a.job_id \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             WHERE a.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal),
        ProjectScopeRef::Secret(id) => {
            sqlx::query_scalar("SELECT project_id FROM project_secrets WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::internal)
        }
        ProjectScopeRef::Environment(id) => {
            sqlx::query_scalar("SELECT project_id FROM environments WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::internal)
        }
        ProjectScopeRef::Deployment(id) => sqlx::query_scalar(
            "SELECT e.project_id FROM deployments d \
             JOIN environments e ON e.id = d.environment_id \
             WHERE d.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal),
        ProjectScopeRef::Schedule(id) => {
            sqlx::query_scalar("SELECT project_id FROM schedules WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::internal)
        }
        ProjectScopeRef::Webhook(id) => {
            sqlx::query_scalar("SELECT project_id FROM webhooks WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::internal)
        }
        ProjectScopeRef::DevelopmentWorkspace(id) => sqlx::query_scalar(
            "SELECT project_id FROM development_workspaces WHERE id=$1",
        ).bind(id).fetch_optional(pool).await.map_err(ApiError::internal),
        ProjectScopeRef::OutboxDelivery(id) => sqlx::query_scalar(
            "SELECT COALESCE( \
                m.project_id, \
                CASE WHEN m.payload->>'project_id' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN (m.payload->>'project_id')::uuid END, \
                CASE WHEN e.payload->>'project_id' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN (e.payload->>'project_id')::uuid END, \
                p.project_id \
            ) \
             FROM outbox_messages m \
             JOIN domain_events e ON e.id = m.event_id \
             LEFT JOIN pipelines p ON p.id = e.aggregate_id AND e.aggregate_type = 'pipeline' \
             WHERE m.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal),
        ProjectScopeRef::Repository(_) | ProjectScopeRef::CatalogRepository(_) => Ok(None),
    }
}

pub(crate) async fn project_membership_role(
    pool: &PgPool,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<Option<crate::authz::Role>, ApiError> {
    let role = sqlx::query_scalar::<_, String>(
        "SELECT role FROM project_memberships WHERE user_id = $1 AND project_id = $2",
    )
    .bind(user_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?;
    Ok(role.and_then(|value| crate::authz::Role::parse(&value)))
}

/// JWT access tokens are bound to `sessions.id`; PATs (`cicd_...`) are
/// resolved against api_tokens and carry explicit token scopes/bindings.
async fn verified_bearer_identity(
    pool: &PgPool,
    auth_secret: &str,
    headers: &axum::http::HeaderMap,
) -> Result<VerifiedRequestIdentity, ApiError> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(ApiError::unauthorized)?;
    let token = value
        .strip_prefix("Bearer ")
        .ok_or_else(ApiError::unauthorized)?;
    verified_identity_for_bearer_token(pool, auth_secret, token).await
}

async fn central_identity(
    pool: &PgPool,
    verified: &pdlc_auth_core::service_bridge::VerifiedCentralToken,
) -> Result<cicd_app::auth::AccessClaims, ApiError> {
    let central = &verified.context;
    if crate::namespace::registered_machine(&central.user_id)
        || !verified.is_human()
        || crate::delegated_credentials::has_grant(central)
        || crate::delegated_credentials::configured_subject(&central.user_id)
    {
        return Err(ApiError::forbidden());
    }
    crate::central_auth::link_central_user(pool, verified).await
}

/// Preserve the authenticated origin in memory; central PATs have no local token ID.
#[derive(Clone)]
pub(crate) struct VerifiedRequestIdentity {
    pub(crate) claims: cicd_app::auth::AccessClaims,
    pub(crate) central: Option<pdlc_auth_core::service_bridge::VerifiedCentralToken>,
    pub(crate) product_personal: Option<cicd_app::product_token::ConfirmedPersonalToken>,
}
impl VerifiedRequestIdentity {
    pub(crate) fn original_deadline(&self) -> Result<Option<std::time::Instant>, ApiError> {
        if let Some(source) = &self.central {
            if !source.lifetime.is_current() {
                return Err(ApiError::forbidden());
            }
            return Ok(source.lifetime.monotonic_deadline());
        }
        if let Some(source) = &self.product_personal {
            if !source.is_current() {
                return Err(ApiError::forbidden());
            }
            return Ok(Some(source.owner().monotonic_deadline()));
        }
        Ok(None)
    }
    pub(crate) fn space_identity(
        &self,
    ) -> Result<pdlc_shared::space_access::CentralIdentity, ApiError> {
        self.original_deadline()?;
        if let Some(source) = &self.central {
            return Ok(pdlc_shared::space_access::CentralIdentity {
                issuer: source.issuer.clone(),
                subject: source.context.user_id.clone(),
            });
        }
        if let Some(source) = &self.product_personal {
            return Ok(pdlc_shared::space_access::CentralIdentity {
                issuer: source.owner().decision.issuer.clone(),
                subject: source.owner().decision.subject.clone(),
            });
        }
        Err(ApiError::forbidden())
    }
    pub(crate) async fn confirm_spaces(
        &self,
        client: &pdlc_auth_core::service_bridge::SpaceAdmissionClient,
        spaces: &[pdlc_shared::space_access::SpaceRef],
    ) -> Result<pdlc_auth_core::service_bridge::ConfirmedSpaceRead, ApiError> {
        self.original_deadline()?;
        let result = if let Some(source) = &self.central {
            client
                .confirm_many_read(&crate::central_auth::BRIDGE, source, spaces)
                .await
        } else if let Some(source) = &self.product_personal {
            client
                .confirm_owner_many_read(
                    &crate::central_auth::BRIDGE,
                    source.owner(),
                    "ci-cd",
                    spaces,
                )
                .await
        } else {
            return Err(ApiError::forbidden());
        };
        result.map_err(crate::space_admission::owner_error)
    }
    pub(crate) fn require_scope(&self, required: &str) -> Result<(), ApiError> {
        self.original_deadline()?;
        if let Some(source) = self.central.as_ref() {
            if !source.lifetime.is_current() {
                return Err(ApiError::unauthorized());
            }
            let required = if source.is_human() {
                match required {
                    "git:read" => "ci-cd:read",
                    "git:write" => "ci-cd:write",
                    other => other,
                }
            } else {
                required
            };
            if source.context.session_id.is_none() && !source.context.has_scope(required) {
                return Err(ApiError::forbidden());
            }
        } else {
            // HTTP space adapters ask for the application service scope. Product
            // PATs retain their independent, exact API/Git scope vocabulary.
            let required = if self.product_personal.is_some() {
                match required {
                    "ci-cd:read" => "api:read",
                    "ci-cd:write" => "api:write",
                    other => other,
                }
            } else {
                required
            };
            if !bearer_token_has_scope(&self.claims, required) {
                return Err(ApiError::forbidden());
            }
        }
        Ok(())
    }
}
pub(crate) async fn verified_identity_for_bearer_token(
    pool: &PgPool,
    auth_secret: &str,
    token: &str,
) -> Result<VerifiedRequestIdentity, ApiError> {
    if token.starts_with("cicd_") && crate::central_auth::application_policy_required()? {
        let source = crate::product_tokens::authenticate(pool, token).await?;
        return Ok(VerifiedRequestIdentity {
            claims: source.claims().clone(),
            central: None,
            product_personal: Some(source),
        });
    }
    if let Some(verified) = crate::central_auth::try_verified_central(token).await? {
        let claims = central_identity(pool, &verified).await?;
        return Ok(VerifiedRequestIdentity {
            claims,
            central: Some(verified),
            product_personal: None,
        });
    }
    let claims = local_identity_for_bearer_token(pool, auth_secret, token).await?;
    Ok(VerifiedRequestIdentity {
        claims,
        central: None,
        product_personal: None,
    })
}
pub(crate) async fn identity_for_bearer_token(
    pool: &PgPool,
    auth_secret: &str,
    token: &str,
) -> Result<cicd_app::auth::AccessClaims, ApiError> {
    Ok(verified_identity_for_bearer_token(pool, auth_secret, token)
        .await?
        .claims)
}
async fn local_identity_for_bearer_token(
    pool: &PgPool,
    auth_secret: &str,
    token: &str,
) -> Result<cicd_app::auth::AccessClaims, ApiError> {
    if crate::central_auth::application_policy_required()? && !token.starts_with("forge_sat_") {
        return Err(ApiError::forbidden());
    }
    if token.starts_with("forge_sat_") {
        let hash = cicd_app::auth::hash_token(token);
        let row = sqlx::query_as::<_, (Uuid, Uuid, String, Option<Uuid>, Vec<String>)>(
            "SELECT t.id, sa.id, sa.name, t.project_id, t.scopes \
             FROM api_tokens t JOIN service_accounts sa ON sa.id = t.service_account_id \
             WHERE t.token_hash = $1 AND t.principal_type = 'service_account' \
               AND sa.enabled AND t.revoked_at IS NULL \
               AND (t.expires_at IS NULL OR t.expires_at > now())",
        )
        .bind(&hash)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal)?;
        let (token_id, service_account_id, sa_name, token_project_id, token_scopes) =
            row.ok_or_else(ApiError::unauthorized)?;
        let _ = sqlx::query("UPDATE api_tokens SET last_used_at = now() WHERE id = $1")
            .bind(token_id)
            .execute(pool)
            .await;
        let now = chrono::Utc::now();
        Ok(cicd_app::auth::AccessClaims {
            sub: service_account_id,
            sid: None,
            token_id: Some(token_id),
            token_project_id,
            token_scopes,
            role: "service_account".to_string(),
            ver: 0,
            iat: now.timestamp(),
            exp: Some(now.timestamp() + 900),
            service_account_name: Some(sa_name),
        })
    } else if token.starts_with("cicd_") {
        let hash = cicd_app::auth::hash_token(token);
        let row = sqlx::query_as::<_, (Uuid, Uuid, String, Option<Uuid>, Vec<String>)>(
            "SELECT t.id, u.id, u.role, t.project_id, t.scopes \
             FROM api_tokens t JOIN users u ON u.id = t.user_id \
             WHERE t.token_hash = $1 AND u.enabled \
               AND t.revoked_at IS NULL \
               AND (t.expires_at IS NULL OR t.expires_at > now())",
        )
        .bind(&hash)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal)?;
        let (token_id, sub, role, token_project_id, token_scopes) =
            row.ok_or_else(ApiError::unauthorized)?;
        // Touch last_used_at best-effort.
        let _ = sqlx::query("UPDATE api_tokens SET last_used_at = now() WHERE id = $1")
            .bind(token_id)
            .execute(pool)
            .await;
        let now = chrono::Utc::now();
        Ok(cicd_app::auth::AccessClaims {
            sub,
            service_account_name: None,
            sid: None,
            token_id: Some(token_id),
            token_project_id,
            token_scopes,
            role,
            ver: 0,
            iat: now.timestamp(),
            exp: Some(now.timestamp() + 900),
        })
    } else {
        if std::env::var_os("CICD_AUTH__CENTRAL_JWKS_URI").is_some() {
            return Err(ApiError::unauthorized());
        }
        let mut claims = cicd_app::auth::verify_access_with_secret(token, auth_secret)
            .map_err(|_| ApiError::unauthorized())?;
        let session_id = claims.sid.ok_or_else(ApiError::unauthorized)?;
        let current = cicd_app::auth::access_session_user_with_version(
            pool,
            session_id,
            claims.sub,
            Some(claims.ver),
        )
        .await
        .map_err(|_| ApiError::unauthorized())?;
        claims.role = current.role;
        claims.ver = current.token_version;
        Ok(claims)
    }
}

#[cfg(test)]
mod token_scope_tests {
    use super::*;

    #[test]
    fn central_capabilities_do_not_replace_exact_local_pat_scopes() {
        let mut claims = cicd_app::auth::AccessClaims {
            sub: Uuid::new_v4(),
            sid: None,
            service_account_name: None,
            token_id: Some(Uuid::new_v4()),
            token_project_id: None,
            token_scopes: vec!["api:read".into()],
            role: "admin".into(),
            ver: 0,
            iat: 1,
            exp: Some(i64::MAX),
        };
        assert!(api_token_scope_allows(&claims, "GET"));
        assert!(!api_token_scope_allows(&claims, "POST"));
        assert!(!bearer_token_has_scope(&claims, "git:read"));
        claims.token_scopes = vec!["ci-cd:read".into()];
        assert!(!api_token_scope_allows(&claims, "GET"));
        claims.token_id = None;
        assert!(api_token_scope_allows(&claims, "GET"));
        assert!(bearer_token_has_scope(&claims, "git:read"));
        assert!(!bearer_token_has_scope(&claims, "git:write"));
        claims.token_scopes = vec!["ci-cd:write".into()];
        assert!(!api_token_scope_allows(&claims, "GET"));
        assert!(api_token_scope_allows(&claims, "POST"));
        assert!(bearer_token_has_scope(&claims, "git:write"));
        claims.token_scopes.clear();
        assert!(api_token_scope_allows(&claims, "GET"));
        assert!(api_token_scope_allows(&claims, "POST"));
        claims.token_id = Some(Uuid::new_v4());
        assert!(!api_token_scope_allows(&claims, "GET"));
        assert!(!api_token_scope_allows(&claims, "POST"));
    }
}
