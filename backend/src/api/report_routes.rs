//! HTTP entry points for project summaries and job test reports.

pub(crate) mod architecture;

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
};
use cicd_app::test_reports::parse_junit;
use cicd_infra::reports::{self, Report, TestReport, TestReportPage};
use uuid::Uuid;

use super::{ApiError, ApiResult, AppState, dto::ResourceListParams, pool};

#[utoipa::path(get, path = "/api/v1/projects/{project_id}/reports/summary", tag = "reports", params(("project_id" = Uuid, Path)), responses((status = 200, body = Report)))]
pub(crate) async fn project_report(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<Uuid>,
) -> ApiResult<Report> {
    reports::project_summary(pool(&state)?, project_id)
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/test-report", tag="jobs", params(("job_id"=Uuid, Path), ResourceListParams), responses((status=200, body=TestReportPage), (status=400)))]
pub(crate) async fn get_test_report(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Query(page): Query<ResourceListParams>,
) -> ApiResult<TestReportPage> {
    let (limit, offset, search) = page.bounds()?;
    reports::job_reports(pool(&state)?, job_id, limit, offset, search)
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

/// Minimal JUnit XML parser: sums testsuite/testcase counts and failures.
#[utoipa::path(post, path="/api/v1/jobs/{job_id}/test-report", tag="jobs", params(("job_id"=Uuid, Path)), request_body=String, responses((status=200, body=[TestReport]), (status=413, description="test report body exceeds 10 MiB")))]
pub(crate) async fn upload_test_report(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Json(body): Json<String>,
) -> ApiResult<Vec<TestReport>> {
    let pool = pool(&state)?;
    let suites = parse_junit(&body);
    reports::replace_job_reports(pool, job_id, suites)
        .await
        .map(Json)
        .map_err(ApiError::internal)
}
