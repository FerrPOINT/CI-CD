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
        Some(pool) => sqlx::query_scalar("SELECT status FROM pipelines WHERE id = $1")
            .bind(pipeline_id)
            .fetch_one(pool)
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
        sqlx::query_scalar("SELECT variables FROM pipelines WHERE id = $1")
            .bind(pipeline_id)
            .fetch_optional(pool(&state)?)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
    Ok(Json(vars.unwrap_or_else(|| serde_json::json!({}))))
}

// ---- JUnit test reports (P1) ----

#[derive(Debug, Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub(crate) struct TestReport {
    pub(crate) id: Uuid,
    pub(crate) job_id: Uuid,
    pub(crate) suite_name: String,
    pub(crate) tests_total: i32,
    pub(crate) tests_passed: i32,
    pub(crate) tests_failed: i32,
    pub(crate) tests_skipped: i32,
    pub(crate) duration_ms: Option<i32>,
    pub(crate) created_at: DateTime<Utc>,
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/test-report", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=[TestReport])))]
pub(crate) async fn get_test_report(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<Vec<TestReport>> {
    let rows = sqlx::query_as::<_, TestReport>(
        "SELECT id, job_id, suite_name, tests_total, tests_passed, tests_failed, tests_skipped, duration_ms, created_at \
         FROM test_reports WHERE job_id = $1 ORDER BY suite_name",
    )
    .bind(job_id)
    .fetch_all(pool(&state)?)
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(rows))
}

/// Minimal JUnit XML parser: sums testsuite/testcase counts and failures.
#[utoipa::path(post, path="/api/v1/jobs/{job_id}/test-report", tag="jobs", params(("job_id"=Uuid, Path)), request_body=String, responses((status=200, body=[TestReport]), (status=413, description="test report body exceeds 10 MiB")))]
pub(crate) async fn upload_test_report(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Json(body): Json<String>,
) -> ApiResult<Vec<TestReport>> {
    // Delete previous reports for the job (idempotent re-upload).
    sqlx::query("DELETE FROM test_reports WHERE job_id = $1")
        .bind(job_id)
        .execute(pool(&state)?)
        .await
        .map_err(ApiError::internal)?;
    let mut reports = Vec::new();
    for suite in parse_junit(&body) {
        let row = sqlx::query_as::<_, TestReport>(
            "INSERT INTO test_reports (id, job_id, suite_name, tests_total, tests_passed, tests_failed, tests_skipped, duration_ms) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             RETURNING id, job_id, suite_name, tests_total, tests_passed, tests_failed, tests_skipped, duration_ms, created_at",
        )
        .bind(Uuid::new_v4())
        .bind(job_id)
        .bind(&suite.name)
        .bind(suite.total)
        .bind(suite.passed)
        .bind(suite.failed)
        .bind(suite.skipped)
        .bind(suite.duration_ms)
        .fetch_one(pool(&state)?)
        .await
        .map_err(ApiError::internal)?;
        reports.push(row);
    }
    Ok(Json(reports))
}

#[derive(Debug)]
struct JunitSuite {
    name: String,
    total: i32,
    passed: i32,
    failed: i32,
    skipped: i32,
    duration_ms: Option<i32>,
}

/// Extracts `<testsuite ...>` attributes and counts `<testcase>` children with
/// failure/skipped children. String-scanning keeps the parser allocation-light
/// and dependency-free.
fn parse_junit(xml: &str) -> Vec<JunitSuite> {
    let mut out = Vec::new();
    // Iterate over each <testsuite ...> ... </testsuite> block by scanning
    // opening tags and slicing to the matching close.
    let mut search_from = 0usize;
    let mut suite_idx = 0;
    while let Some(open_rel) = xml[search_from..]
        .find("<testsuite ")
        .or_else(|| xml[search_from..].find("<testsuite>"))
    {
        let open_at = search_from + open_rel;
        let attrs_start = open_at
            + if xml[open_at..].starts_with("<testsuite ") {
                "<testsuite ".len()
            } else {
                "<testsuite>".len()
            };
        let attrs_end = xml[attrs_start..]
            .find('>')
            .map(|e| attrs_start + e)
            .unwrap_or(xml.len());
        let attrs = &xml[attrs_start..attrs_end];
        let body_start = (attrs_end + 1).min(xml.len());
        let close_at = xml[body_start..]
            .find("</testsuite>")
            .map(|e| body_start + e)
            .unwrap_or(xml.len());
        let body = &xml[body_start..close_at];
        suite_idx += 1;

        let get_int = |key: &str| -> Option<i32> {
            let pat = format!("{key}=\"");
            let start = attrs.find(&pat)? + pat.len();
            let rest = &attrs[start..];
            let end = rest.find('"')?;
            rest[..end].parse().ok()
        };
        let get_float = |key: &str| -> Option<f64> {
            let pat = format!("{key}=\"");
            let start = attrs.find(&pat)? + pat.len();
            let rest = &attrs[start..];
            let end = rest.find('"')?;
            rest[..end].parse().ok()
        };
        let name = {
            let pat = "name=\"";
            attrs.find(pat).and_then(|p| {
                let rest = &attrs[p + pat.len()..];
                rest.find('"').map(|e| rest[..e].to_string())
            })
        }
        .unwrap_or_else(|| format!("suite-{suite_idx}"));

        let total_cases = body.matches("<testcase").count() as i32;
        let failed = (body.matches("<failure").count() + body.matches("<error").count()) as i32;
        let skipped = body.matches("<skipped").count() as i32;
        let total = get_int("tests").unwrap_or(total_cases);
        out.push(JunitSuite {
            name,
            total,
            passed: (total - failed - skipped).max(0),
            failed,
            skipped,
            duration_ms: get_float("time").map(|s| (s * 1000.0) as i32),
        });
        search_from = (close_at + "</testsuite>".len()).min(xml.len());
    }
    out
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
    use crate::space_admission::view_repository_predicate;
    let (limit, offset) = PageParams { limit: page.limit, offset: page.offset }.bounded();
    let view = pdlc_shared::view_selection::ViewSelectionQuery {
        view_spaces: page.view_spaces,
        view_projects: page.view_projects,
    }.checked().map_err(|error| ApiError::bad_request(error.to_string()))?;
    let pool = pool(&state)?;
    let catalog = if view.spaces.is_some() || view.projects.is_some() {
        let Extension(identity) = identity.ok_or_else(ApiError::forbidden)?;
        let repository_ids = if view.projects.as_ref().is_some_and(|projects| !projects.is_empty()) {
            Some(sqlx::query_scalar("SELECT repository_id FROM projects WHERE id=$1 AND repository_id IS NOT NULL")
                .bind(project_id).fetch_all(pool).await.map_err(ApiError::internal)?)
        } else { None };
        Some(crate::workspace_spaces::view_catalog(pool, &identity, view, repository_ids).await?)
    } else {
        None
    };
    let admitted = catalog.as_ref().map_or((None, None), |read| read.view_bindings());
    let groups = catalog.as_ref().map(|read| read.groups.as_slice());
    let predicate = view_repository_predicate(5, 6);
    let pipelines = sqlx::query_as::<_, Pipeline>(&format!(
        "SELECT x.id,x.project_id,x.git_ref,x.status,x.created_at,x.started_at,x.finished_at
         FROM pipelines x JOIN projects p ON p.id=x.project_id
         LEFT JOIN repository_catalog r ON r.id=p.repository_id
         WHERE x.project_id=$1 AND ($4::uuid[] IS NULL OR r.group_id=ANY($4)) AND {predicate}
         ORDER BY x.created_at DESC,x.id DESC LIMIT $2 OFFSET $3"
    ))
        .bind(project_id).bind(limit).bind(offset).bind(groups)
        .bind(admitted.0).bind(admitted.1)
        .fetch_all(pool).await.map_err(ApiError::internal)?;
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
    fn parse_junit_extracts_suite_names_and_counts() {
        let xml = r#"<?xml version="1.0"?>
<testsuites>
  <testsuite name="unit::core" tests="4" time="0.845">
    <testcase name="a"/><testcase name="b"/>
    <testcase name="c"><failure message="x"/></testcase>
    <testcase name="d"><skipped/></testcase>
  </testsuite>
  <testsuite name="integration::api" tests="2" time="1.9">
    <testcase name="e"/><testcase name="f"><error message="y"/></testcase>
  </testsuite>
</testsuites>"#;
        let suites = parse_junit(xml);
        assert_eq!(suites.len(), 2, "expected 2 suites, got {suites:?}");
        assert_eq!(suites[0].name, "unit::core");
        assert_eq!(suites[0].total, 4);
        assert_eq!(suites[0].failed, 1);
        assert_eq!(suites[0].skipped, 1);
        assert_eq!(suites[0].passed, 2);
        assert_eq!(suites[0].duration_ms, Some(845));
        assert_eq!(suites[1].name, "integration::api");
        assert_eq!(suites[1].failed, 1);
        assert_eq!(suites[1].duration_ms, Some(1900));
    }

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
