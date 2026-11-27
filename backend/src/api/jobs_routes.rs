//! HTTP entry points for job commands, attempts and logs.

use super::{ApiError, ApiResult, AppState, pool};
use crate::execution::{job_control, job_logs};
use axum::Json;
use axum::extract::{Path, State};
use axum::response::sse::{Event, Sse};
use cicd_domain::JobStatus;
use cicd_infra::job_logs::{JobAttempt, JobLog, JobLogPage};
use cicd_infra::pipelines::Job;
use futures_util::{Stream, TryStreamExt};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

impl From<job_control::JobControlError> for ApiError {
    fn from(error: job_control::JobControlError) -> Self {
        use job_control::JobControlError;

        match error {
            JobControlError::NotFound => Self::not_found(),
            JobControlError::Unavailable => Self::unavailable(),
            JobControlError::InvalidStatus(message) => Self::bad_request(message),
            JobControlError::Conflict(message) => Self::conflict(message),
            JobControlError::Transition(source) => Self::conflict(source.to_string()),
            JobControlError::Storage(source) => Self::internal(source),
            JobControlError::Authority(source) => source.into(),
        }
    }
}

impl From<job_logs::LogError> for ApiError {
    fn from(error: job_logs::LogError) -> Self {
        match error {
            job_logs::LogError::AttemptNotFound => Self::not_found(),
            job_logs::LogError::InvalidQuery(message) => Self::bad_request(message),
            job_logs::LogError::Storage(source) => Self::internal(source),
        }
    }
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/status", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=Job), (status=404), (status=409, description="transition or execution custody conflict")))]
pub(crate) async fn change_job_status(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Json(input): Json<ChangeStatus>,
) -> ApiResult<Job> {
    let job = job_control::change_status(
        pool(&state)?,
        state.running_jobs.as_ref(),
        job_id,
        input.status,
    )
    .await?;
    Ok(Json(job))
}

#[utoipa::path(post, path="/api/v1/pipelines/{pipeline_id}/cancel", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200, body=CanceledPipelineResult), (status=404), (status=409)))]
pub(crate) async fn cancel_pipeline(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
) -> ApiResult<CanceledPipelineResult> {
    job_control::cancel_pipeline(pool(&state)?, state.running_jobs.as_ref(), pipeline_id).await?;
    Ok(Json(CanceledPipelineResult {
        canceled: pipeline_id,
    }))
}

#[utoipa::path(post, path="/api/v1/pipelines/{pipeline_id}/retry", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200, body=RetriedPipelineResult), (status=404), (status=409)))]
pub(crate) async fn retry_pipeline(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
) -> ApiResult<RetriedPipelineResult> {
    job_control::retry_pipeline(pool(&state)?, state.running_jobs.as_ref(), pipeline_id).await?;
    Ok(Json(RetriedPipelineResult {
        retried: pipeline_id,
    }))
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/retry", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=Job), (status=404), (status=409)))]
pub(crate) async fn retry_job(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<Job> {
    let job = job_control::retry_job(pool(&state)?, state.running_jobs.as_ref(), job_id).await?;
    Ok(Json(job))
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/start", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=ManualJobStartResult), (status=404), (status=409, description="job is not a waiting manual job")))]
/// Starts a command job declared with `manual: true` in the current Forge recipe.
pub(crate) async fn start_manual_job(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<ManualJobStartResult> {
    job_control::start_manual(state.pool.as_ref(), job_id).await?;
    Ok(Json(ManualJobStartResult { started: true }))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/logs/stream", tag="jobs", params(("job_id"=Uuid, Path), ("after"=Option<i32>, Query)), responses((status=200, description="text/event-stream of job log lines")))]
/// SSE live log stream: emits existing lines, then polls for new ones.
pub(crate) async fn job_log_stream(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    axum::extract::Query(params): axum::extract::Query<StreamParams>,
) -> Result<Sse<impl Stream<Item = Result<Event, std::io::Error>>>, ApiError> {
    let stream =
        job_logs::stream(pool(&state)?.clone(), job_id, params.after.unwrap_or(-1)).await?;
    Ok(Sse::new(
        stream
            .map_ok(|event| match event {
                job_logs::LogEvent::Line { sequence, message } => {
                    Event::default().id(sequence.to_string()).data(message)
                }
                job_logs::LogEvent::Done(status) => Event::default().event("done").data(status),
            })
            .map_err(|error| {
                tracing::warn!(%error, "job log stream query failed");
                std::io::Error::other("job log stream unavailable")
            }),
    ))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/attempts", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=[JobAttempt]), (status=404)))]
pub(crate) async fn list_job_attempts(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<Vec<JobAttempt>> {
    Ok(Json(job_logs::list_attempts(pool(&state)?, job_id).await?))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs", tag="jobs", params(("job_id"=Uuid, Path), ("attempt_id"=Uuid, Path)), responses((status=200, body=[JobLog]), (status=404)))]
pub(crate) async fn list_attempt_logs(
    State(state): State<Arc<AppState>>,
    Path((job_id, attempt_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Vec<JobLog>> {
    Ok(Json(
        job_logs::list(pool(&state)?, job_id, Some(attempt_id)).await?,
    ))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page", tag="jobs", params(("job_id"=Uuid, Path), ("attempt_id"=Uuid, Path), LogPageParams), responses((status=200, body=JobLogPage), (status=400), (status=404)))]
/// Bounded page of logs for a concrete attempt. Preserves the legacy array endpoint.
pub(crate) async fn list_attempt_logs_page(
    State(state): State<Arc<AppState>>,
    Path((job_id, attempt_id)): Path<(Uuid, Uuid)>,
    axum::extract::Query(params): axum::extract::Query<LogPageParams>,
) -> ApiResult<JobLogPage> {
    Ok(Json(
        job_logs::page(pool(&state)?, job_id, Some(attempt_id), params.into()).await?,
    ))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/logs", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=[JobLog])))]
pub(crate) async fn list_logs(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<Vec<JobLog>> {
    Ok(Json(job_logs::list(pool(&state)?, job_id, None).await?))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/logs/page", tag="jobs", params(("job_id"=Uuid, Path), LogPageParams), responses((status=200, body=JobLogPage), (status=400), (status=404)))]
/// Bounded page of logs for the active or latest attempt.
pub(crate) async fn list_logs_page(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    axum::extract::Query(params): axum::extract::Query<LogPageParams>,
) -> ApiResult<JobLogPage> {
    Ok(Json(
        job_logs::page(pool(&state)?, job_id, None, params.into()).await?,
    ))
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/logs", tag="jobs", request_body=AppendLog, params(("job_id"=Uuid, Path)), responses((status=200, body=JobLog), (status=413, description="log append body exceeds 1 MiB")))]
pub(crate) async fn append_log(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Json(input): Json<AppendLog>,
) -> ApiResult<JobLog> {
    let message = input.message.trim();
    if message.is_empty() {
        return Err(ApiError::bad_request("message is required"));
    }
    Ok(Json(
        job_logs::append(pool(&state)?, job_id, message).await?,
    ))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct CanceledPipelineResult {
    #[schema(value_type = String, format = Uuid)]
    canceled: Uuid,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct RetriedPipelineResult {
    #[schema(value_type = String, format = Uuid)]
    retried: Uuid,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ManualJobStartResult {
    started: bool,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub(crate) struct ChangeStatus {
    status: JobStatus,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub(crate) struct AppendLog {
    message: String,
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub(crate) struct StreamParams {
    pub(crate) after: Option<i32>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub(crate) struct LogPageParams {
    /// Return log rows with sequence greater than this value.
    pub(crate) after: Option<i32>,
    /// Tail-window cursor: return the newest rows with sequence less than
    /// this value (descending fetch, returned in ascending order).
    pub(crate) before: Option<i32>,
    /// Page size. Default and maximum are 200 rows.
    pub(crate) limit: Option<i64>,
    /// Optional case-insensitive substring filter for message text.
    pub(crate) q: Option<String>,
}

impl From<LogPageParams> for job_logs::PageOptions {
    fn from(params: LogPageParams) -> Self {
        Self {
            after: params.after,
            before: params.before,
            limit: params.limit,
            q: params.q,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        central_auth::InvalidApplicationPolicy, git_host::DeadlineError,
        pipeline_authority::AuthorityError,
    };
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
        routing::post,
    };
    use job_control::JobControlError;
    use sqlx::PgPool;
    use std::collections::HashMap;
    use tower::ServiceExt;

    #[test]
    fn job_control_errors_keep_http_status_and_message() {
        for (error, status, message) in [
            (
                JobControlError::NotFound,
                StatusCode::NOT_FOUND,
                "resource not found",
            ),
            (
                JobControlError::Conflict("pipeline execution is busy"),
                StatusCode::CONFLICT,
                "pipeline execution is busy",
            ),
            (
                JobControlError::Transition(cicd_domain::TransitionError::TerminalStatus),
                StatusCode::CONFLICT,
                "terminal status cannot change",
            ),
            (
                JobControlError::Authority(AuthorityError::Forbidden),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                JobControlError::Authority(AuthorityError::Deadline(DeadlineError::Expired)),
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            ),
            (
                JobControlError::Authority(AuthorityError::Policy(InvalidApplicationPolicy)),
                StatusCode::SERVICE_UNAVAILABLE,
                "Invalid application access requirement",
            ),
            (
                JobControlError::Storage(sqlx::Error::RowNotFound),
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
            ),
        ] {
            let response = ApiError::from(error);
            assert_eq!(response.status, status);
            assert_eq!(response.message, message);
        }
    }

    #[tokio::test]
    async fn append_log_checks_message_before_opening_storage() {
        let config = crate::config::RuntimeConfig::test_default();
        let app = Router::new()
            .route("/api/v1/jobs/{job_id}/logs", post(append_log))
            .with_state(Arc::new(AppState {
                pool: None,
                namespace_admission_pool: None,
                auth_secret: None,
                git: config.git.to_git_config(),
                config,
                running_jobs: None,
                rate_limiter: Arc::new(crate::rate_limit::RateLimiter::default()),
            }));
        let path = format!("/api/v1/jobs/{}/logs", Uuid::new_v4());
        for (body, status) in [
            (r#"{"message":"  "}"#, StatusCode::BAD_REQUEST),
            (r#"{"message":"started"}"#, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::post(path.as_str())
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
        }
    }

    #[tokio::test]
    async fn status_command_checks_embedded_reservation_before_storage() {
        let config = crate::config::RuntimeConfig::test_default();
        let pool = PgPool::connect_lazy("postgres://test@localhost/test").unwrap();
        pool.close().await;
        let job = Uuid::new_v4();
        let running = Arc::new(tokio::sync::Mutex::new(HashMap::from([(
            job,
            crate::runner::ExecutionReservation::Preparing,
        )])));
        let router = Router::new()
            .route("/api/v1/jobs/{job_id}/status", post(change_job_status))
            .with_state(Arc::new(AppState {
                pool: Some(pool),
                namespace_admission_pool: None,
                auth_secret: None,
                git: config.git.to_git_config(),
                config,
                running_jobs: Some(running),
                rate_limiter: Arc::new(crate::rate_limit::RateLimiter::default()),
            }));
        for (job, status) in [
            (job, StatusCode::CONFLICT),
            (Uuid::new_v4(), StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::post(format!("/api/v1/jobs/{job}/status"))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"status":"canceled"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
        }
    }
}
