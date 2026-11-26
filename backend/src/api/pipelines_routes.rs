//! HTTP routes for pipelines and related reads.

use cicd_infra::pipelines::{self, Pipeline, PipelineDetail};
use super::{
    ApiError, ApiResult, AppState, IDEMPOTENCY_KEY_HEADER, PageParams, pool,
};
use crate::execution::pipeline_trigger::{PIPELINE_TRIGGER_SOURCE_API, create_pipeline_bound};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::{Extension, Json};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Pipeline trigger request, with optional task admission and delegated credentials.
#[derive(Deserialize, utoipa::ToSchema)]
pub(crate) struct TaskTriggerPipeline {
    git_ref: Option<String>,
    /// Optional run variables; exposed to every job as CICD_VAR_<KEY>.
    #[serde(default)]
    variables: Option<BTreeMap<String, String>>,
    #[serde(default)]
    task_intent: Option<cicd_domain::sdlc_workspace::TaskWorkspaceIntent>,
    #[serde(default)]
    credential_context: Option<crate::delegated_credentials::TaskCredentialContext>,
}

#[utoipa::path(
    post,
    path="/api/v1/projects/{project_id}/pipelines",
    tag="pipelines",
    request_body=TaskTriggerPipeline,
    params(
        ("project_id"=Uuid, Path),
        ("Idempotency-Key" = Option<Uuid>, Header, description = "Optional UUID idempotency key for retry-safe pipeline trigger")
    ),
    responses((status=200, body=PipelineDetail), (status=400), (status=404), (status=409))
)]
pub(crate) async fn trigger_pipeline(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    headers: HeaderMap,
    claims: Option<Extension<cicd_app::auth::AccessClaims>>,
    child: Option<Extension<crate::delegated_credentials::Identity>>,
    Json(input): Json<TaskTriggerPipeline>,
) -> Result<(HeaderMap, Json<PipelineDetail>), ApiError> {
    let idempotency_key = pipeline_idempotency_key(&headers)?;
    let pool = pool(&state)?;
    let TaskTriggerPipeline {
        git_ref,
        variables,
        task_intent,
        credential_context,
    } = input;
    let variables = variables.unwrap_or_default();
    let submission = match task_intent {
        Some(intent) => {
            if idempotency_key.is_none() {
                return Err(ApiError::bad_request(
                    "Task trigger требует original Idempotency-Key",
                ));
            }
            Some(match (child, claims, credential_context) {
                (Some(Extension(identity)), None, Some(context)) => {
                    context.bind_trigger(
                        idempotency_key.as_deref().ok_or_else(ApiError::forbidden)?,
                        git_ref.as_deref(),
                        &variables,
                    )?;
                    crate::execution::task_pipeline::admit_delegated(
                        pool,
                        &state.config,
                        &identity,
                        project_id,
                        intent,
                        context,
                    )
                    .await?
                }
                (None, Some(Extension(claims)), None) => {
                    crate::execution::task_pipeline::admit(
                        pool,
                        &state.config,
                        &claims,
                        project_id,
                        intent,
                    )
                    .await?
                }
                _ => return Err(ApiError::forbidden()),
            })
        }
        None => {
            if child.is_some() || credential_context.is_some() {
                return Err(ApiError::forbidden());
            }
            None
        }
    };
    let git_ref = git_ref.unwrap_or_else(|| "main".into());
    let outcome = create_pipeline_bound(
        pool,
        project_id,
        git_ref,
        json!(variables),
        PIPELINE_TRIGGER_SOURCE_API,
        idempotency_key.as_deref(),
        &state.config.git.root,
        submission.as_ref(),
        None,
        None,
    )
    .await?;
    let mut response_headers = HeaderMap::new();
    if outcome.replayed {
        response_headers.insert("idempotency-replayed", HeaderValue::from_static("true"));
    }
    pipelines::fetch_detail(pool, outcome.pipeline.id)
        .await
        .map_err(ApiError::pipeline_read)
        .map(Json)
        .map(|body| (response_headers, body))
}

fn pipeline_idempotency_key(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(value) = headers.get(IDEMPOTENCY_KEY_HEADER) else {
        return Ok(None);
    };
    let raw = value
        .to_str()
        .map_err(|_| ApiError::bad_request("idempotency key must be a UUID"))?
        .trim();
    if raw.is_empty() {
        return Err(ApiError::bad_request("idempotency key must be a UUID"));
    }
    Uuid::parse_str(raw)
        .map(|uuid| Some(uuid.to_string()))
        .map_err(|_| ApiError::bad_request("idempotency key must be a UUID"))
}

#[cfg(test)]
mod task_trigger_tests {
    use super::*;
    use crate::execution::pipeline_trigger::{pipeline_trigger_fingerprint, task_trigger_fingerprint};

    #[test]
    fn ordinary_trigger_and_fingerprint_remain_exact() {
        let input: TaskTriggerPipeline = serde_json::from_value(serde_json::json!({
            "git_ref":"main","variables":{"CHECK":"yes"}
        }))
        .unwrap();
        assert!(input.task_intent.is_none());
        assert_eq!(input.git_ref.as_deref(), Some("main"));
        let vars = serde_json::json!({"CHECK":"yes"});
        assert_eq!(
            task_trigger_fingerprint("main", &vars, None),
            pipeline_trigger_fingerprint("main", &vars)
        );
        assert!(
            serde_json::from_value::<TaskTriggerPipeline>(serde_json::json!({
                "task_intent":{"role":"unknown"}
            }))
            .is_err()
        );
    }

    #[test]
    fn trigger_input_decodes_optional_fields_and_rejects_wrong_types() {
        for value in [json!({}), json!({"git_ref":null,"variables":null})] {
            let input = serde_json::from_value::<TaskTriggerPipeline>(value).unwrap();
            assert!(input.git_ref.is_none());
            assert!(input.variables.is_none());
        }
        let input = serde_json::from_value::<TaskTriggerPipeline>(json!({
            "git_ref":"refs/heads/ветка", "variables":{"TEXT":"значение"}, "task_intent":null
        })).unwrap();
        assert_eq!(input.git_ref.as_deref(), Some("refs/heads/ветка"));
        assert_eq!(input.variables.unwrap().get("TEXT").map(String::as_str), Some("значение"));
        for value in [json!({"git_ref":42}), json!({"variables":{"CHECK":42}})] {
            assert!(serde_json::from_value::<TaskTriggerPipeline>(value).is_err());
        }
    }

    #[test]
    fn trigger_schema_has_one_object_shape_with_optional_fields() {
        #[derive(utoipa::OpenApi)]
        #[openapi(components(schemas(TaskTriggerPipeline)))]
        struct Contract;
        let document = serde_json::to_value(<Contract as utoipa::OpenApi>::openapi()).unwrap();
        let schemas = &document["components"]["schemas"];
        let typed = &schemas["TaskTriggerPipeline"];
        assert_eq!(typed["type"], "object");
        assert!(typed.get("allOf").is_none());
        assert!(typed.get("required").is_none());
        let properties = typed["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 4);
        for field in ["git_ref", "variables", "task_intent", "credential_context"] {
            assert!(properties.contains_key(field), "missing {field}");
        }
    }

    #[test]
    fn typed_intent_is_not_an_ignored_legacy_extra() {
        for value in [
            serde_json::json!("private"),
            serde_json::json!([]),
            serde_json::json!({}),
        ] {
            assert!(
                serde_json::from_value::<TaskTriggerPipeline>(serde_json::json!({
                    "git_ref":"main","task_intent":value
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn task_fingerprint_binds_subject_and_original_intent_without_changing_legacy() {
        use cicd_domain::sdlc_workspace::*;
        let task = Uuid::new_v4();
        let intent = TaskWorkspaceIntent {
            operation_key: "prepare:original".into(),
            repository_id: Uuid::new_v4(),
            source_commit: "a".repeat(40),
            role: WorkspaceRole::Developer,
            agent_id: Uuid::new_v4(),
            tracker_lease_id: Uuid::new_v4(),
            holder_subject: "scheduler".into(),
            expected_lease_version: 1,
            binding: WorkspaceTaskBinding {
                tracker_instance_id: Uuid::new_v4().to_string(),
                tracker_project_id: Uuid::new_v4(),
                task_id: task,
                root_task_id: task,
                assignment_id: Uuid::new_v4(),
                execution_id: Uuid::new_v4(),
                routing_snapshot_id: Uuid::new_v4(),
                requirement_revision: 1,
                fencing_token: 1,
                assignment_hash: "b".repeat(64),
                workflow_task_ref: "SDLC-1".into(),
            },
        };
        intent.validate().unwrap();
        let vars = serde_json::json!({});
        let subject = Uuid::new_v4();
        let original =
            task_trigger_fingerprint(&intent.source_commit, &vars, Some((subject, &intent)));
        assert_eq!(
            original,
            task_trigger_fingerprint(&intent.source_commit, &vars, Some((subject, &intent)))
        );
        assert_ne!(
            original,
            task_trigger_fingerprint(&intent.source_commit, &vars, None)
        );
        assert_ne!(
            original,
            task_trigger_fingerprint(
                &intent.source_commit,
                &vars,
                Some((Uuid::new_v4(), &intent))
            )
        );
        let mut changed = intent.clone();
        changed.binding.assignment_id = Uuid::new_v4();
        assert_ne!(
            original,
            task_trigger_fingerprint(&intent.source_commit, &vars, Some((subject, &changed)))
        );
        changed = intent.clone();
        changed.operation_key = "different".into();
        assert_ne!(
            original,
            task_trigger_fingerprint(&intent.source_commit, &vars, Some((subject, &changed)))
        );
    }
}

// ---- Releases (P1 git-server parity) ----

#[derive(Debug, Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub(crate) struct Release {
    pub(crate) id: Uuid,
    pub(crate) repository_name: String,
    pub(crate) tag_name: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) prerelease: bool,
    pub(crate) created_by: Option<String>,
    pub(crate) created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateRelease {
    pub(crate) tag_name: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) prerelease: bool,
}

#[utoipa::path(get, path="/api/v1/repos/{repo}/releases", tag="releases", params(("repo"=String, Path)), responses((status=200, body=[Release])))]
pub(crate) async fn list_releases(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(repo): axum::extract::Path<String>,
) -> ApiResult<Vec<Release>> {
    let rows = sqlx::query_as::<_, Release>(
        "SELECT id, repository_name, tag_name, name, description, prerelease, created_by, created_at \
         FROM releases WHERE repository_name = $1 ORDER BY created_at DESC",
    )
    .bind(repo)
    .fetch_all(pool(&state)?)
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(rows))
}

#[utoipa::path(post, path="/api/v1/repos/{repo}/releases", tag="releases", params(("repo"=String, Path)), request_body=CreateRelease, responses((status=200, body=Release)))]
pub(crate) async fn create_release(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(repo): axum::extract::Path<String>,
    claims: Option<axum::Extension<cicd_app::auth::AccessClaims>>,
    Json(input): Json<CreateRelease>,
) -> ApiResult<Release> {
    let refs = claims
        .as_ref()
        .map(|c| serde_json::json!([{"kind":"local_principal_id","alias":c.0.sub}]))
        .unwrap_or_else(|| serde_json::json!([]));
    let created_by = claims.map(|c| c.0.sub.to_string());
    if input.tag_name.trim().is_empty() || input.name.trim().is_empty() {
        return Err(ApiError::bad_request("tag_name and name are required"));
    }
    let row = sqlx::query_as::<_, Release>(
        "INSERT INTO releases (id, repository_name, tag_name, name, description, prerelease, created_by,identity_refs) \
         VALUES ($1, $2, $3, $4, $5, $6, $7,$8) \
         ON CONFLICT (repository_name, tag_name) DO UPDATE SET \
           name = EXCLUDED.name, description = EXCLUDED.description, prerelease = EXCLUDED.prerelease \
         RETURNING id, repository_name, tag_name, name, description, prerelease, created_by, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(repo.trim())
    .bind(input.tag_name.trim())
    .bind(input.name.trim())
    .bind(input.description)
    .bind(input.prerelease)
    .bind(created_by)
    .bind(refs)
    .fetch_one(pool(&state)?)
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(row))
}

#[utoipa::path(get, path="/api/v1/repos/{repo}/releases/{tag}", tag="releases", params(("repo"=String, Path), ("tag"=String, Path)), responses((status=200, body=Release), (status=404)))]
pub(crate) async fn get_release(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((repo, tag)): axum::extract::Path<(String, String)>,
) -> ApiResult<Release> {
    let row = sqlx::query_as::<_, Release>(
        "SELECT id, repository_name, tag_name, name, description, prerelease, created_by, created_at \
         FROM releases WHERE repository_name = $1 AND tag_name = $2",
    )
    .bind(repo)
    .bind(tag)
    .fetch_optional(pool(&state)?)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(row))
}

#[utoipa::path(delete, path="/api/v1/repos/{repo}/releases/{tag}", tag="releases", params(("repo"=String, Path), ("tag"=String, Path)), responses((status=200), (status=404)))]
pub(crate) async fn delete_release(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((repo, tag)): axum::extract::Path<(String, String)>,
) -> ApiResult<serde_json::Value> {
    let deleted = sqlx::query_scalar::<_, Uuid>(
        "DELETE FROM releases WHERE repository_name = $1 AND tag_name = $2 RETURNING id",
    )
    .bind(repo)
    .bind(tag)
    .fetch_optional(pool(&state)?)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(serde_json::json!({ "deleted": deleted.to_string() })))
}

// ---- Pipeline badge (P1, public read-only) ----

#[utoipa::path(get, path="/api/v1/pipelines/{pipeline_id}/badge.svg", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200, description="SVG badge")))]
pub(crate) async fn pipeline_badge(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
) -> axum::response::Response {
    let status: String = match state.pool.as_ref() {
        Some(pool) => pipelines::pipeline_status(pool, pipeline_id)
            .await
            .unwrap_or_else(|_| "unknown".into()),
        None => "unknown".into(),
    };
    let (label, color) = match status.as_str() {
        "success" => ("passing", "#2ea44f"),
        "failed" => ("failed", "#d73a4a"),
        "running" | "queued" => ("running", "#dfb317"),
        "canceled" => ("canceled", "#959da5"),
        _ => ("unknown", "#959da5"),
    };
    let width = 60 + label.len() * 7;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"20\">\
<linearGradient id=\"s\" x2=\"0\" y2=\"100%\"><stop offset=\"0\" stop-color=\"#bbb\" stop-opacity=\".1\"/><stop offset=\"1\" stop-opacity=\".1\"/></linearGradient>\
<clipPath id=\"r\"><rect width=\"{width}\" height=\"20\" rx=\"3\" fill=\"#fff\"/></clipPath>\
<g clip-path=\"url(#r)\"><rect width=\"46\" height=\"20\" fill=\"#555\"/><rect x=\"46\" width=\"{rw}\" height=\"20\" fill=\"{color}\"/><rect width=\"{width}\" height=\"20\" fill=\"url(#s)\"/></g>\
<g fill=\"#fff\" text-anchor=\"middle\" font-family=\"Verdana,sans-serif\" font-size=\"11\">\
<text x=\"23\" y=\"15\">build</text><text x=\"{tx}\" y=\"15\">{label}</text></g></svg>",
        width = width,
        rw = width - 46,
        tx = 46 + (width - 46) / 2,
        color = color,
        label = label,
    );
    axum::response::Response::builder()
        .status(200)
        .header("content-type", "image/svg+xml")
        .header("cache-control", "no-cache")
        .body(axum::body::Body::from(svg))
        .unwrap()
}

// ---- Pipeline variables (P1) ----

#[utoipa::path(get, path="/api/v1/pipelines/{pipeline_id}/variables", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200)))]
pub(crate) async fn pipeline_variables(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let vars: Option<serde_json::Value> =
        pipelines::pipeline_variables(pool(&state)?, pipeline_id)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
    Ok(Json(vars.unwrap_or_else(|| serde_json::json!({}))))
}

pub(crate) fn valid_project_role(role: &str) -> bool {
    crate::authz::Role::parse(role).is_some_and(crate::authz::Role::is_project_role)
}

#[derive(Deserialize, utoipa::IntoParams)]
pub(crate) struct PipelinePage {
    limit: Option<i64>,
    offset: Option<i64>,
    view_spaces: Option<String>,
    view_projects: Option<String>,
}

#[utoipa::path(get, path="/api/v1/projects/{project_id}/pipelines", tag="pipelines",
    params(("project_id"=Uuid, Path), PipelinePage),
    responses((status=200, body=[Pipeline]), (status=400), (status=403), (status=503)))]
pub(crate) async fn list_pipelines(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
    identity: Option<Extension<super::authz_mw::VerifiedRequestIdentity>>,
    axum::extract::Query(page): axum::extract::Query<PipelinePage>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let (limit, offset) = PageParams {
        limit: page.limit,
        offset: page.offset,
    }
    .bounded();
    let view = pdlc_shared::view_selection::ViewSelectionQuery {
        view_spaces: page.view_spaces,
        view_projects: page.view_projects,
    }
    .checked()
    .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let pool = pool(&state)?;
    let catalog = if view.spaces.is_some() || view.projects.is_some() {
        let Extension(identity) = identity.ok_or_else(ApiError::forbidden)?;
        let repository_ids = if view.projects.as_ref().is_some_and(|projects| !projects.is_empty()) {
            let repository = cicd_infra::projects::repository_id(pool, project_id)
                .await
                .map_err(ApiError::internal)?;
            Some(repository.into_iter().collect())
        } else {
            None
        };
        Some(crate::workspace_spaces::view_catalog(pool, &identity, view, repository_ids).await?)
    } else {
        None
    };
    let admitted = catalog.as_ref().map_or((None, None), |read| read.view_bindings());
    let groups = catalog.as_ref().map(|read| read.groups.as_slice());
    let pipelines = pipelines::list_for_project(pool, project_id, limit, offset, groups, admitted)
        .await
        .map_err(ApiError::internal)?;
    let response = Json(pipelines).into_response();
    match catalog {
        Some(catalog) => catalog.response(response),
        None => Ok(response),
    }
}

#[utoipa::path(get, path="/api/v1/pipelines/{pipeline_id}", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200, body=PipelineDetail), (status=404)))]
pub(crate) async fn get_pipeline(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
    child: Option<Extension<crate::delegated_credentials::Identity>>,
    claims: Option<Extension<cicd_app::auth::AccessClaims>>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if let Some(Extension(identity)) = child {
        if claims.is_some() {
            return Err(ApiError::forbidden());
        }
        let detail =
            super::sdlc_workspace::task_pipeline::read_detail::read(&state, &identity, pipeline_id)
                .await?;
        let mut response = detail.into_response();
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        );
        return Ok(response);
    }
    pipelines::fetch_detail(pool(&state)?, pipeline_id)
        .await
        .map_err(ApiError::pipeline_read)
        .map(Json)
        .map(IntoResponse::into_response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::projects_routes::default_project_role;

    #[test]
    fn project_membership_roles_exclude_instance_admin() {
        assert!(valid_project_role("maintainer"));
        assert!(valid_project_role("developer"));
        assert!(valid_project_role("viewer"));
        assert!(!valid_project_role("admin"));
        assert_eq!(default_project_role("admin"), Some("maintainer"));
        assert_eq!(default_project_role("developer"), Some("developer"));
        assert_eq!(default_project_role("viewer"), None);
    }
}
