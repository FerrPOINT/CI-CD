use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration as StdDuration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use subtle::ConstantTimeEq;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    api::{ApiError, AppState, pool},
    body_limits,
};

#[path = "runner_protocol_termination.rs"]
mod termination;

const PROTOCOL_VERSION: i32 = 1;
const HEARTBEAT_INTERVAL_SECONDS: i32 = 15;
const POLL_WAIT_MAX_SECONDS: i32 = 30;
const ACK_DEADLINE_SECONDS: i64 = 30;
const LEASE_TTL_SECONDS: i64 = 120;
const RENEW_AFTER_SECONDS: i64 = 40;
const CREDENTIAL_TTL_DAYS: i64 = 30;
const CURRENT_EXECUTOR_KIND: &str = "shell";
const MAX_TAGS: usize = 64;
const MAX_NAME_LEN: usize = 128;
const MAX_DIAGNOSTIC_LEN: usize = 4096;
const MAX_LOG_LINES: usize = 100;
const MAX_LOG_MESSAGE_LEN: usize = 8192;
const MAX_SECRET_NAMES: usize = 64;
const SECRET_BUNDLE_TTL_SECONDS: i64 = 300;
const CLAIM_SERIALIZATION_ATTEMPTS: usize = 8;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/runner/register", post(register_runner_protocol))
        .route("/api/v1/runner/heartbeat", post(runner_protocol_heartbeat))
        .route("/api/v1/runner/work:poll", post(poll_runner_work))
        .route(
            "/api/v1/runner/leases/{lease_id}/ack",
            post(ack_runner_lease),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/renew",
            post(renew_runner_lease),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/control",
            get(poll_runner_lease_control),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/secrets:resolve",
            post(resolve_runner_lease_secrets),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/artifacts",
            post(upload_runner_lease_artifact)
                .layer(DefaultBodyLimit::max(body_limits::ARTIFACT_UPLOAD_BYTES)),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/artifact-sessions:begin",
            post(begin_artifact_upload_session),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks",
            post(append_artifact_upload_chunk)
                .layer(DefaultBodyLimit::max(body_limits::ARTIFACT_CHUNK_BYTES)),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/complete",
            post(complete_artifact_upload_session),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/abort",
            post(abort_artifact_upload_session),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/logs",
            post(append_runner_lease_logs)
                .layer(DefaultBodyLimit::max(body_limits::RUNNER_LOG_APPEND_BYTES)),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/complete",
            post(complete_runner_lease),
        )
        .route(
            "/api/v1/runner/leases/{lease_id}/receipt",
            get(read_runner_lease_receipt),
        )
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerRegisterRequest {
    protocol_version: i32,
    registration_token: String,
    name: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default = "default_capabilities")]
    /// Возможности runner; pipelineVariables=true требуется для заданий с переменными.
    capabilities: serde_json::Value,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerRegisterResponse {
    protocol_version: i32,
    runner_id: Uuid,
    credential: String,
    #[serde(with = "time::serde::rfc3339")]
    credential_expires_at: OffsetDateTime,
    heartbeat_interval_seconds: i32,
    poll_wait_max_seconds: i32,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerHeartbeatRequest {
    protocol_version: i32,
    status: String,
    #[serde(default)]
    draining: bool,
    capacity: RunnerCapacity,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default = "default_capabilities")]
    /// Возможности runner; pipelineVariables=true требуется для заданий с переменными.
    capabilities: serde_json::Value,
    #[serde(default)]
    active_lease_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerCapacity {
    total_slots: i32,
    busy_slots: i32,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerPollRequest {
    protocol_version: i32,
    capacity: RunnerPollCapacity,
    #[serde(default)]
    #[schema(minimum = 0, maximum = 30)]
    wait_seconds: i32,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    capability_digest: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerPollCapacity {
    free_slots: i32,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLeaseOffer {
    protocol_version: i32,
    lease_id: Uuid,
    lease_token: String,
    fencing_token: i64,
    #[serde(with = "time::serde::rfc3339")]
    ack_deadline: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    lease_expires_at: OffsetDateTime,
    attempt: RunnerAttemptSpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_sha256: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerAttemptSpec {
    id: Uuid,
    number: i32,
    pipeline_id: Uuid,
    job_id: Uuid,
    job_key: String,
    git_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_sha: Option<String>,
    executor: String,
    image: String,
    commands: Vec<String>,
    /// Нормализованные переменные pipeline CICD_VAR_<KEY>, без служебных полей и секретов.
    environment: BTreeMap<String, String>,
    secrets: Vec<String>,
    timeout_seconds: i32,
    workspace: RunnerWorkspace,
    artifacts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_publish: Option<cicd_domain::image_publish::ImagePublishSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    helm_deploy: Option<cicd_domain::helm_deploy::DeploymentOffer>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerWorkspace {
    checkout: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkout_url: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLeaseControlRequest {
    protocol_version: i32,
    lease_token: String,
    fencing_token: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLeaseControlResponse {
    protocol_version: i32,
    #[serde(with = "time::serde::rfc3339")]
    lease_expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    renew_after: OffsetDateTime,
    cancel_requested: bool,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerSecretResolveRequest {
    protocol_version: i32,
    lease_token: String,
    fencing_token: i64,
    secret_names: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerSecretResolveResponse {
    protocol_version: i32,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    items: Vec<RunnerSecretItem>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerSecretItem {
    name: String,
    injection: String,
    value: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLogAppendRequest {
    protocol_version: i32,
    lease_token: String,
    fencing_token: i64,
    attempt_id: Uuid,
    lines: Vec<RunnerLogLine>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLogLine {
    #[serde(default = "default_log_stream")]
    stream: String,
    message: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLogAppendResponse {
    protocol_version: i32,
    accepted: usize,
    next_after: Option<i32>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerCompleteRequest {
    #[serde(default)]
    deployment_observation: Option<cicd_domain::helm_deploy::DeploymentObservation>,
    #[serde(default)]
    termination_proof: Option<termination::KubernetesTerminationProof>,
    protocol_version: i32,
    lease_token: String,
    fencing_token: i64,
    attempt_id: Uuid,
    outcome: String,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(with = "time::serde::rfc3339")]
    finished_at: OffsetDateTime,
    #[serde(default)]
    diagnostic: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerCompleteResponse {
    protocol_version: i32,
    accepted: bool,
    terminal_status: String,
}

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunnerLeaseReceipt {
    protocol_version: i32,
    lease_id: Uuid,
    attempt_id: Uuid,
    fencing_token: i64,
    lease_status: String,
    terminal_status: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    completed_at: Option<OffsetDateTime>,
    terminal_acknowledged: bool,
}

#[derive(Debug, FromRow)]
struct AuthenticatedRunner {
    id: Uuid,
    name: String,
    tags: Vec<String>,
    status: String,
    draining: bool,
    capabilities: serde_json::Value,
}

#[derive(Debug, FromRow)]
struct ClaimedWork {
    lease_id: Uuid,
    job_id: Uuid,
    stage_id: Uuid,
    attempt_id: Uuid,
    attempt_no: i32,
    pipeline_id: Uuid,
    pipeline_variables: Option<serde_json::Value>,
    job_name: String,
    image: String,
    command: String,
    timeout_seconds: i32,
    git_ref: String,
    commit_sha: Option<String>,
    repository_url: String,
    catalog_kind: Option<String>,
    catalog_external_url: Option<String>,
    catalog_slug: Option<String>,
    catalog_group_slug: Option<String>,
    required_secrets: Vec<String>,
    artifact_paths: Vec<String>,
    generation: i64,
    lease_expires_at: OffsetDateTime,
    ack_deadline: OffsetDateTime,
    plan_sha256: Option<String>,
}

#[derive(Debug, FromRow)]
struct LeaseControlRow {
    lease_expires_at: OffsetDateTime,
    renew_after: OffsetDateTime,
    cancel_requested: bool,
}

#[derive(Debug, FromRow)]
struct LeaseStateRow {
    lease_status: String,
    expired: bool,
    ack_expired: bool,
}

#[derive(Debug, FromRow)]
struct CompleteLeaseRow {
    job_id: Uuid,
    stage_id: Uuid,
    attempt_id: Uuid,
    job_command: String,
}

#[derive(Debug, FromRow)]
struct RunnerLogLeaseRow {
    job_id: Uuid,
    attempt_id: Uuid,
}

#[derive(Debug, FromRow)]
struct RunnerSecretLeaseRow {
    project_id: Uuid,
    required_secrets: Vec<String>,
}

#[derive(Debug, FromRow)]
struct RunnerArtifactLeaseRow {
    job_id: Uuid,
    attempt_id: Uuid,
    artifact_paths: Vec<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/register",
    tag = "runner-protocol",
    request_body = RunnerRegisterRequest,
    responses((status = 201, body = RunnerRegisterResponse), (status = 400), (status = 401), (status = 503))
)]
pub(crate) async fn register_runner_protocol(
    State(state): State<Arc<AppState>>,
    Json(input): Json<RunnerRegisterRequest>,
) -> Result<(StatusCode, Json<RunnerRegisterResponse>), ApiError> {
    validate_protocol_version(input.protocol_version)?;
    validate_registration_token(
        &input.registration_token,
        state.config.runner.registration_token.as_deref(),
    )?;
    let name = input.name.trim();
    validate_name(name)?;
    let tags = normalize_tags(&input.tags)?;
    validate_capabilities(&input.capabilities)?;

    let credential = new_opaque_token("cicd_runner");
    let credential_hash = cicd_app::auth::hash_token(&credential);
    let token_hint = token_hint(&credential);
    let credential_expires_at = OffsetDateTime::now_utc() + Duration::days(CREDENTIAL_TTL_DAYS);
    let db = pool(&state)?;
    let runner_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, token_hint, \
          credential_expires_at, capabilities, heartbeat_payload) \
         VALUES ($1, $2, $3, 'offline', NULL, $4, $5, $6, $7, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(name)
    .bind(&tags)
    .bind(&credential_hash)
    .bind(&token_hint)
    .bind(credential_expires_at)
    .bind(&input.capabilities)
    .execute(db)
    .await
    .map_err(map_runner_insert_error)?;

    crate::platform::audit(db, "runner.registered", "runner", runner_id, None).await?;

    Ok((
        StatusCode::CREATED,
        Json(RunnerRegisterResponse {
            protocol_version: PROTOCOL_VERSION,
            runner_id,
            credential,
            credential_expires_at,
            heartbeat_interval_seconds: HEARTBEAT_INTERVAL_SECONDS,
            poll_wait_max_seconds: POLL_WAIT_MAX_SECONDS,
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/heartbeat",
    tag = "runner-protocol",
    request_body = RunnerHeartbeatRequest,
    responses((status = 204), (status = 400), (status = 401))
)]
pub(crate) async fn runner_protocol_heartbeat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(input): Json<RunnerHeartbeatRequest>,
) -> Result<StatusCode, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    validate_capacity(input.capacity.total_slots, input.capacity.busy_slots)?;
    validate_capabilities(&input.capabilities)?;
    let runner = authenticate_runner(pool(&state)?, &headers).await?;
    let tags = input
        .tags
        .as_ref()
        .map(|tags| normalize_tags(tags))
        .transpose()?
        .unwrap_or_else(|| runner.tags.clone());
    if !matches!(input.status.as_str(), "online" | "draining") {
        return Err(ApiError::bad_request(
            "runner status must be online or draining",
        ));
    }
    let status = input.status;
    let capabilities = input.capabilities;
    let active_lease_ids = input.active_lease_ids;
    let draining = input.draining || status == "draining";
    let stored_status = "online";
    let payload = serde_json::json!({
        "protocolVersion": PROTOCOL_VERSION,
        "status": status,
        "draining": draining,
        "capacity": {
            "totalSlots": input.capacity.total_slots,
            "busySlots": input.capacity.busy_slots,
        },
        "tags": tags.clone(),
        "capabilities": capabilities.clone(),
        "activeLeaseIds": active_lease_ids,
    });

    sqlx::query(
        "UPDATE runners \
         SET status = $2, draining = $3, last_seen_at = now(), tags = $4, \
             capabilities = $5, capacity_total_slots = $6, capacity_busy_slots = $7, \
             heartbeat_payload = $8 \
         WHERE id = $1 AND disabled_at IS NULL",
    )
    .bind(runner.id)
    .bind(stored_status)
    .bind(draining)
    .bind(&tags)
    .bind(&capabilities)
    .bind(input.capacity.total_slots)
    .bind(input.capacity.busy_slots)
    .bind(payload)
    .execute(pool(&state)?)
    .await
    .map_err(ApiError::internal)?;

    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/work:poll",
    tag = "runner-protocol",
    request_body = RunnerPollRequest,
    responses((status = 200, body = RunnerLeaseOffer), (status = 204), (status = 400), (status = 401), (status = 410))
)]
pub(crate) async fn poll_runner_work(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(input): Json<RunnerPollRequest>,
) -> Result<Response, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    validate_poll_request(&input)?;
    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let runner_tags = poll_runner_tags(&runner, &input.tags)?;
    if runner.status != "online" || runner.draining || input.capacity.free_slots == 0 {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }

    sqlx::query("UPDATE runners SET last_seen_at = now() WHERE id = $1 AND disabled_at IS NULL")
        .bind(runner.id)
        .execute(db)
        .await
        .map_err(ApiError::internal)?;

    crate::runner::reconcile_unacknowledged_leases(db)
        .await
        .map_err(ApiError::internal)?;
    crate::runner::reconcile_expired_leases(db)
        .await
        .map_err(ApiError::internal)?;

    if selected_executor(&runner.capabilities).is_none() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }

    let poll_started = tokio::time::Instant::now();
    let wait_budget = StdDuration::from_secs(input.wait_seconds as u64);
    loop {
        if !crate::quiescence::accepting() {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let notified = crate::dispatch_signal::runner_work_notifier().notified();
        match claim_next_work(db, &state.config.artifacts, &runner, &runner_tags).await? {
            Some(offer) => return Ok(Json(offer).into_response()),
            None if input.wait_seconds == 0 => {
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            None => {}
        }
        let Some(remaining) = wait_budget.checked_sub(poll_started.elapsed()) else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        if remaining.is_zero() {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        if tokio::time::timeout(remaining, notified).await.is_err() {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/ack",
    tag = "runner-protocol",
    request_body = RunnerLeaseControlRequest,
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = RunnerLeaseControlResponse), (status = 401), (status = 409), (status = 410))
)]
pub(crate) async fn ack_runner_lease(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    Json(input): Json<RunnerLeaseControlRequest>,
) -> Result<Json<RunnerLeaseControlResponse>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let owner_clock =
        lease_owner_clock(db, lease_id, runner.id, &token_hash, input.fencing_token).await?;
    let owner_until = owner_clock
        .map(|clock| clock.valid_until())
        .transpose()?
        .flatten();
    let row = sqlx::query_as::<_, LeaseControlRow>(
        "UPDATE job_leases \
         SET acknowledged_at = COALESCE(acknowledged_at, now()), last_renewed_at = now(), lease_expires_at = LEAST(lease_expires_at, COALESCE($6::timestamptz,lease_expires_at)) \
         WHERE id = $1 \
           AND runner_id = $2 \
           AND lease_status = 'active' \
           AND lease_token_hash = $3 \
           AND generation = $4 \
           AND lease_expires_at > now() AND ($6::timestamptz IS NULL OR clock_timestamp() < $6) \
           AND (acknowledged_at IS NOT NULL OR ack_deadline IS NULL OR ack_deadline > now()) \
         RETURNING lease_expires_at, now() + ($5::bigint * interval '1 second') AS renew_after, \
                   cancel_requested_at IS NOT NULL AS cancel_requested",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(token_hash)
    .bind(input.fencing_token)
    .bind(RENEW_AFTER_SECONDS)
    .bind(owner_until)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;

    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    match row {
        Some(row) => Ok(Json(control_response(row))),
        None => Err(lease_mutation_error(db, lease_id, runner.id).await),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/renew",
    tag = "runner-protocol",
    request_body = RunnerLeaseControlRequest,
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = RunnerLeaseControlResponse), (status = 401), (status = 409), (status = 410))
)]
pub(crate) async fn renew_runner_lease(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    Json(input): Json<RunnerLeaseControlRequest>,
) -> Result<Json<RunnerLeaseControlResponse>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let owner_clock =
        lease_owner_clock(db, lease_id, runner.id, &token_hash, input.fencing_token).await?;
    let owner_until = owner_clock
        .map(|clock| clock.valid_until())
        .transpose()?
        .flatten();
    let row = sqlx::query_as::<_, LeaseControlRow>(
        "UPDATE job_leases \
         SET lease_expires_at = LEAST(now() + ($5::bigint * interval '1 second'),COALESCE($7::timestamptz,now() + ($5::bigint * interval '1 second'))), \
             last_renewed_at = now() \
         WHERE id = $1 \
           AND runner_id = $2 \
           AND lease_status = 'active' \
           AND lease_token_hash = $3 \
           AND generation = $4 \
           AND lease_expires_at > now() AND ($7::timestamptz IS NULL OR clock_timestamp() < $7) \
           AND acknowledged_at IS NOT NULL \
         RETURNING lease_expires_at, now() + ($6::bigint * interval '1 second') AS renew_after, \
                   cancel_requested_at IS NOT NULL AS cancel_requested",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(token_hash)
    .bind(input.fencing_token)
    .bind(LEASE_TTL_SECONDS)
    .bind(RENEW_AFTER_SECONDS)
    .bind(owner_until)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;

    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    match row {
        Some(row) => Ok(Json(control_response(row))),
        None => Err(lease_mutation_error(db, lease_id, runner.id).await),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/runner/leases/{lease_id}/control",
    tag = "runner-protocol",
    params(
        ("lease_id" = Uuid, Path),
        ("X-Runner-Protocol-Version" = i32, Header),
        ("X-Lease-Token" = String, Header),
        ("X-Fencing-Token" = i64, Header)
    ),
    responses((status = 200, body = RunnerLeaseControlResponse), (status = 400), (status = 401), (status = 409), (status = 410))
)]
pub(crate) async fn poll_runner_lease_control(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
) -> Result<Json<RunnerLeaseControlResponse>, ApiError> {
    let protocol_version = required_i32_header(
        &headers,
        "x-runner-protocol-version",
        "runner protocol version header is required",
    )?;
    validate_protocol_version(protocol_version)?;
    let lease_token =
        required_text_header(&headers, "x-lease-token", "lease token header is required")?;
    let fencing_token = required_i64_header(
        &headers,
        "x-fencing-token",
        "fencing token header is required",
    )?;
    if fencing_token < 1 {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(&lease_token);
    let row = sqlx::query_as::<_, LeaseControlRow>(
        "SELECT lease_expires_at, now() + ($5::bigint * interval '1 second') AS renew_after, \
                cancel_requested_at IS NOT NULL AS cancel_requested \
         FROM job_leases \
         WHERE id = $1 \
           AND runner_id = $2 \
           AND lease_status = 'active' \
           AND lease_token_hash = $3 \
           AND generation = $4 \
           AND lease_expires_at > now() \
           AND acknowledged_at IS NOT NULL",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(token_hash)
    .bind(fencing_token)
    .bind(RENEW_AFTER_SECONDS)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;

    match row {
        Some(row) => Ok(Json(control_response(row))),
        None => Err(lease_mutation_error(db, lease_id, runner.id).await),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/secrets:resolve",
    tag = "runner-protocol",
    request_body = RunnerSecretResolveRequest,
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = RunnerSecretResolveResponse), (status = 400), (status = 401), (status = 403), (status = 409), (status = 410))
)]
pub(crate) async fn resolve_runner_lease_secrets(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    Json(input): Json<RunnerSecretResolveRequest>,
) -> Result<Response, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    let requested = normalize_secret_names(&input.secret_names)?;

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let row = sqlx::query_as::<_, RunnerSecretLeaseRow>(
        "SELECT p.project_id, j.required_secrets \
         FROM job_leases l \
         JOIN jobs j ON j.id = l.job_id \
         JOIN execution_attempts a ON a.id = l.attempt_id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE l.id = $1 \
           AND l.runner_id = $2 \
           AND l.lease_status = 'active' \
           AND l.lease_token_hash = $3 \
           AND l.generation = $4 \
           AND l.lease_expires_at > now() \
           AND l.acknowledged_at IS NOT NULL \
           AND j.status = 'running' \
           AND a.status = 'running'",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(&token_hash)
    .bind(input.fencing_token)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;

    let Some(row) = row else {
        return Err(lease_mutation_error(db, lease_id, runner.id).await);
    };

    let allowed: BTreeSet<&str> = row.required_secrets.iter().map(String::as_str).collect();
    if requested
        .iter()
        .any(|secret_name| !allowed.contains(secret_name.as_str()))
    {
        return Err(ApiError::forbidden());
    }

    let owner_clock =
        lease_owner_clock(db, lease_id, runner.id, &token_hash, input.fencing_token).await?;
    let pairs = crate::platform::project_secret_pairs_for_names_with_config(
        db,
        row.project_id,
        &requested,
        &state.config.secrets,
    )
    .await?;
    let response_body = RunnerSecretResolveResponse {
        protocol_version: PROTOCOL_VERSION,
        expires_at: owner_clock
            .map(|clock| clock.valid_until())
            .transpose()?
            .flatten()
            .map_or(
                OffsetDateTime::now_utc() + Duration::seconds(SECRET_BUNDLE_TTL_SECONDS),
                |until| {
                    until.min(
                        OffsetDateTime::now_utc() + Duration::seconds(SECRET_BUNDLE_TTL_SECONDS),
                    )
                },
            ),
        items: pairs
            .into_iter()
            .map(|(name, value)| RunnerSecretItem {
                name,
                injection: "env".to_string(),
                value,
            })
            .collect(),
    };
    let mut response = Json(response_body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    match owner_clock {
        Some(clock) => Ok(clock.response(response)),
        None => Ok(response),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/artifacts",
    tag = "runner-protocol",
    request_body = Vec<u8>,
    params(
        ("lease_id" = Uuid, Path),
        ("X-Runner-Protocol-Version" = i32, Header),
        ("X-Lease-Token" = String, Header),
        ("X-Fencing-Token" = i64, Header),
        ("X-Attempt-Id" = Uuid, Header),
        ("X-Artifact-Path" = String, Header),
        ("X-Artifact-Name" = String, Header)
    ),
    responses((status = 200, body = crate::platform::Artifact), (status = 400), (status = 401), (status = 403), (status = 409), (status = 410), (status = 413, description = "artifact body exceeds 50 MiB"))
)]
pub(crate) async fn upload_runner_lease_artifact(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    body: Bytes,
) -> Result<Json<crate::platform::Artifact>, ApiError> {
    let protocol_version = required_i32_header(
        &headers,
        "x-runner-protocol-version",
        "runner protocol version header is required",
    )?;
    validate_protocol_version(protocol_version)?;
    let lease_token =
        required_text_header(&headers, "x-lease-token", "lease token header is required")?;
    let fencing_token = required_i64_header(
        &headers,
        "x-fencing-token",
        "fencing token header is required",
    )?;
    let attempt_id =
        required_uuid_header(&headers, "x-attempt-id", "attempt id header is required")?;
    let artifact_path = required_text_header(
        &headers,
        "x-artifact-path",
        "artifact path header is required",
    )?;
    let artifact_name = required_text_header(
        &headers,
        "x-artifact-name",
        "artifact name header is required",
    )?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream");

    if fencing_token < 1 {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(&lease_token);
    let row = sqlx::query_as::<_, RunnerArtifactLeaseRow>(
        "SELECT l.job_id, l.attempt_id, j.artifact_paths \
         FROM job_leases l \
         JOIN jobs j ON j.id = l.job_id \
         JOIN execution_attempts a ON a.id = l.attempt_id \
         WHERE l.id = $1 \
           AND l.runner_id = $2 \
           AND l.lease_status = 'active' \
           AND l.lease_token_hash = $3 \
           AND l.generation = $4 \
           AND l.attempt_id = $5 \
           AND l.lease_expires_at > now() \
           AND l.acknowledged_at IS NOT NULL \
           AND j.status = 'running' \
           AND a.status = 'running'",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(&token_hash)
    .bind(fencing_token)
    .bind(attempt_id)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;

    let Some(row) = row else {
        return Err(lease_mutation_error(db, lease_id, runner.id).await);
    };
    if !row.artifact_paths.iter().any(|path| path == &artifact_path) {
        return Err(ApiError::forbidden());
    }

    let owner_clock =
        lease_owner_clock(db, lease_id, runner.id, &token_hash, fencing_token).await?;
    let artifact = crate::platform::store_job_artifact_with_config(
        db,
        &state.config.artifacts,
        row.job_id,
        Some(row.attempt_id),
        &artifact_name,
        content_type,
        body,
        crate::platform::ArtifactPublication {
            clock: owner_clock,
            session: None,
        },
    )
    .await?;
    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    Ok(Json(artifact))
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/logs",
    tag = "runner-protocol",
    request_body = RunnerLogAppendRequest,
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = RunnerLogAppendResponse), (status = 400), (status = 401), (status = 409), (status = 410), (status = 413, description = "log append body exceeds 1 MiB"))
)]
pub(crate) async fn append_runner_lease_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    Json(input): Json<RunnerLogAppendRequest>,
) -> Result<Json<RunnerLogAppendResponse>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    validate_log_lines(&input.lines)?;

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let row = sqlx::query_as::<_, RunnerLogLeaseRow>(
        "SELECT l.job_id, l.attempt_id \
         FROM job_leases l \
         JOIN jobs j ON j.id = l.job_id \
         JOIN execution_attempts a ON a.id = l.attempt_id \
         WHERE l.id = $1 \
           AND l.runner_id = $2 \
           AND l.lease_status = 'active' \
           AND l.lease_token_hash = $3 \
           AND l.generation = $4 \
           AND l.attempt_id = $5 \
           AND l.lease_expires_at > now() \
           AND l.acknowledged_at IS NOT NULL \
           AND ( \
             (j.status = 'running' AND a.status = 'running') \
             OR (l.cancel_requested_at IS NOT NULL \
                 AND l.completion_received_at IS NULL \
                 AND j.status = 'canceled' AND a.status = 'canceled') \
           )",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(token_hash)
    .bind(input.fencing_token)
    .bind(input.attempt_id)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;

    let Some(row) = row else {
        return Err(lease_mutation_error(db, lease_id, runner.id).await);
    };

    let mut accepted = 0;
    let mut next_after = None;
    for line in &input.lines {
        let record = crate::store::append_job_log(
            db,
            row.job_id,
            row.attempt_id,
            &format_runner_log_line(line),
        )
        .await
        .map_err(ApiError::internal)?;
        accepted += 1;
        next_after = Some(record.sequence);
    }

    Ok(Json(RunnerLogAppendResponse {
        protocol_version: PROTOCOL_VERSION,
        accepted,
        next_after,
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/complete",
    tag = "runner-protocol",
    request_body = RunnerCompleteRequest,
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = RunnerCompleteResponse), (status = 400), (status = 401), (status = 409), (status = 410))
)]
pub(crate) async fn complete_runner_lease(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    Json(input): Json<RunnerCompleteRequest>,
) -> Result<Json<RunnerCompleteResponse>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    if input
        .exit_code
        .is_some_and(|code| !(0..=255).contains(&code))
    {
        return Err(ApiError::bad_request("exit_code must be between 0 and 255"));
    }
    let terminal_status = terminal_status_for_outcome(&input.outcome)?;
    let lease_status = lease_status_for_terminal(terminal_status);
    let diagnostic = input
        .diagnostic
        .as_deref()
        .map(|value| truncate_diagnostic(value.trim()))
        .filter(|value| !value.is_empty());

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    let row = sqlx::query_as::<_, CompleteLeaseRow>(
        "SELECT l.job_id, j.stage_id, l.attempt_id, j.command AS job_command \
         FROM job_leases l \
         JOIN jobs j ON j.id = l.job_id \
         JOIN execution_attempts a ON a.id = l.attempt_id \
         WHERE l.id = $1 \
           AND l.runner_id = $2 \
           AND l.lease_status = 'active' \
           AND l.lease_token_hash = $3 \
           AND l.generation = $4 \
           AND l.attempt_id = $5 \
           AND l.lease_expires_at > now() \
           AND l.acknowledged_at IS NOT NULL \
           AND ( \
             (j.status IN ('queued','running') AND a.status IN ('queued','running')) \
             OR ($6 = 'canceled' AND j.status = 'canceled' AND a.status = 'canceled') \
           ) \
         FOR UPDATE OF l, j, a",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(token_hash)
    .bind(input.fencing_token)
    .bind(input.attempt_id)
    .bind(terminal_status)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    let Some(row) = row else {
        drop(tx);
        if input.termination_proof.is_some()
            && state.config.runner.mode == crate::config::RunnerMode::Kubernetes
        {
            return termination::complete(db, &runner, lease_id, &input).await;
        }
        return Err(lease_mutation_error(db, lease_id, runner.id).await);
    };

    sqlx::query(
        "UPDATE execution_attempts \
         SET status = $2, \
             exit_code = $3, \
             error_tail = CASE WHEN $4::text IS NULL THEN error_tail ELSE $4 END, \
             finished_at = COALESCE(finished_at, $5) \
         WHERE id = $1 AND status IN ('queued','running')",
    )
    .bind(row.attempt_id)
    .bind(terminal_status)
    .bind(input.exit_code)
    .bind(diagnostic.as_deref())
    .bind(input.finished_at)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    sqlx::query(
        "UPDATE jobs \
         SET status = $2, \
             started_at = COALESCE(started_at, $3), \
             finished_at = COALESCE(finished_at, $3) \
         WHERE id = $1 AND status IN ('queued','running')",
    )
    .bind(row.job_id)
    .bind(terminal_status)
    .bind(input.finished_at)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    sqlx::query(
        "UPDATE job_leases \
         SET lease_status = $2, completed_at = COALESCE(completed_at, $3), completion_received_at = now(), \
             terminal_status = $4, error_tail = COALESCE(error_tail, $5) \
         WHERE id = $1 AND lease_status = 'active'",
    )
    .bind(lease_id)
    .bind(lease_status)
    .bind(input.finished_at)
    .bind(terminal_status)
    .bind(diagnostic.as_deref())
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    crate::store::close_job_queue_for_attempt_tx(&mut tx, row.attempt_id, terminal_status)
        .await
        .map_err(ApiError::internal)?;

    if row.job_command == "forge:helm-deploy" {
        let unsubmitted_observation =
            if state.config.runner.mode == crate::config::RunnerMode::Kubernetes {
                termination::active_unsubmitted_observation(&input, lease_id, row.job_id).await?
            } else {
                None
            };
        crate::deployment_runtime::finish(
            &mut tx,
            row.attempt_id,
            lease_id,
            input.fencing_token,
            terminal_status,
            unsubmitted_observation
                .as_ref()
                .or(input.deployment_observation.as_ref()),
        )
        .await?;
    } else if input.deployment_observation.is_some() {
        return Err(ApiError::conflict(
            "Ordinary job cannot submit a deployment observation",
        ));
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::execution::pipeline_status::refresh(db, row.stage_id)
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(RunnerCompleteResponse {
        protocol_version: PROTOCOL_VERSION,
        accepted: true,
        terminal_status: terminal_status.to_string(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/runner/leases/{lease_id}/receipt",
    tag = "runner-protocol",
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = RunnerLeaseReceipt), (status = 401), (status = 404), (status = 503))
)]
pub(crate) async fn read_runner_lease_receipt(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    // Expiry and an attempted completion are not terminal acknowledgements.
    // The immutable lease/attempt identity is read even after a newer job retry.
    let receipt = sqlx::query_as::<_, RunnerLeaseReceipt>(
        "SELECT 1::integer AS protocol_version, l.id AS lease_id, l.attempt_id, \
                l.generation AS fencing_token, l.lease_status, l.terminal_status, l.completed_at, \
                COALESCE((l.lease_status IN ('completed','canceled') AND l.completed_at IS NOT NULL \
                 AND l.completion_received_at IS NOT NULL \
                 AND l.terminal_status IN ('success','failed','canceled') \
                 AND a.status = l.terminal_status AND a.finished_at IS NOT NULL), false) \
                AS terminal_acknowledged \
         FROM job_leases l JOIN execution_attempts a ON a.id = l.attempt_id \
         WHERE l.id = $1 AND l.runner_id = $2",
    )
    .bind(lease_id)
    .bind(runner.id)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(receipt)))
}

async fn claim_next_work(
    db: &PgPool,
    artifacts: &crate::config::ArtifactsConfig,
    runner: &AuthenticatedRunner,
    runner_tags: &[String],
) -> Result<Option<RunnerLeaseOffer>, ApiError> {
    crate::store::enqueue_missing_ready_jobs(db)
        .await
        .map_err(ApiError::internal)?;
    // The project cap reads active leases before inserting a new one. A single
    // READ COMMITTED statement can oversubscribe it under concurrent polls.
    let mut denied_attempts: Vec<Uuid> = Vec::new();
    let mut authority_denial = None;
    let mut remaining_attempts = CLAIM_SERIALIZATION_ATTEMPTS;
    while remaining_attempts > 0 {
        remaining_attempts -= 1;
        let lease_id = Uuid::new_v4();
        let lease_token = new_opaque_token("cicd_lease");
        let lease_token_hash = cicd_app::auth::hash_token(&lease_token);
        let mut tx = db.begin().await.map_err(ApiError::internal)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
            .execute(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
        // The grant row must remain valid until this lease transaction commits.
        let row = sqlx::query_as::<_, ClaimedWork>(
        "WITH candidate AS ( \
             SELECT q.id AS queue_id, q.attempt_id, \
                    j.id AS job_id, j.stage_id, j.name AS job_name, j.image, j.command, \
                    LEAST(GREATEST(COALESCE(j.timeout_seconds, 3600), 5), 86400)::integer AS timeout_seconds, \
                    s.pipeline_id, p.variables AS pipeline_variables, p.git_ref, p.commit_sha, pr.repository_url, rc.kind AS catalog_kind, rc.external_url AS catalog_external_url, rc.slug AS catalog_slug, gg.slug AS catalog_group_slug, j.required_secrets, j.artifact_paths, \
                    pp.plan_sha256 \
             FROM job_queue q \
             JOIN jobs j ON j.id = q.job_id \
             JOIN execution_attempts a ON a.id = q.attempt_id \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             JOIN projects pr ON pr.id = p.project_id \
             JOIN external_runner_dispatch_grants g ON g.runner_id = $2 AND g.project_id = pr.id \
             JOIN pipeline_plans pp ON pp.pipeline_id = p.id \
             LEFT JOIN repository_catalog rc ON rc.id=pr.repository_id \
             LEFT JOIN git_groups gg ON gg.id=rc.group_id \
             WHERE q.state = 'queued' AND NOT EXISTS (SELECT 1 FROM task_pipeline_intents ti WHERE ti.pipeline_id=p.id) \
                AND NOT (q.attempt_id = ANY($13::uuid[])) \
                AND forge_external_runner_allows_job(g, j.command, j.name, pp.plan->'jobs') \
                AND pp.config_source <> 'architecture_scan' \
                AND (p.variables->'repository_ci' IS DISTINCT FROM 'true'::jsonb OR j.command IN ('forge:image-publish','forge:helm-deploy') \
                     OR EXISTS(SELECT 1 FROM runners admitted WHERE admitted.id=$2 AND admitted.capabilities->'allowedImages' ? j.image)) \
                AND ($12::boolean OR p.variables IS NULL OR p.variables IN ('null'::jsonb, '{}'::jsonb)) \
                AND (j.command <> 'forge:image-publish' OR ($9::text IS NOT NULL AND EXISTS ( \
                  SELECT 1 FROM jsonb_array_elements(COALESCE(pp.plan->'jobs','[]'::jsonb)) granted \
                  WHERE granted->>'key'=j.name \
                    AND starts_with(granted->'image_publish'->>'repository', $9::text || '/')))) \
                AND (j.command <> 'forge:helm-deploy' OR ($10::boolean AND EXISTS( \
                  SELECT 1 FROM jsonb_array_elements(COALESCE(pp.plan->'jobs','[]'::jsonb)) granted \
                  WHERE granted->>'key'=j.name \
                    AND EXISTS(SELECT 1 FROM environments e WHERE e.id::text=granted->'helm_deploy'->>'environment_id' \
                        AND COALESCE(e.stand_environment_id,e.id)::text=ANY($11::text[]))))) \
                AND NOT (j.command='forge:helm-deploy' AND EXISTS( \
                  SELECT 1 FROM deployments d, jsonb_array_elements( \
                    COALESCE(pp.plan->'jobs','[]'::jsonb)) planned \
                  WHERE planned->>'key'=j.name \
                    AND d.environment_id::text=planned->'helm_deploy'->>'environment_id' \
                    AND d.runtime_phase IN ('prepared','running','held'))) \
               AND COALESCE(forge_effective_group_state(gg.id) = 'active', gg.namespace_managed IS DISTINCT FROM TRUE) \
               AND q.not_before <= now() \
               AND q.required_tags <@ $8::text[] \
               AND j.status = 'queued' \
               AND a.status = 'queued' \
               AND NOT j.manual \
               AND p.status IN ('queued','running') \
               AND NOT EXISTS ( \
                 SELECT 1 FROM job_leases l \
                 WHERE l.job_id = j.id AND l.lease_status = 'active' \
               ) \
               AND ( \
                 pr.max_running_jobs IS NULL \
                 OR (SELECT count(*) FROM job_leases cl \
                     JOIN jobs cj ON cj.id = cl.job_id \
                     JOIN stages cs ON cs.id = cj.stage_id \
                     JOIN pipelines cp ON cp.id = cs.pipeline_id \
                     WHERE cl.lease_status = 'active' \
                       AND cl.runner_id IS NOT NULL \
                       AND cp.project_id = pr.id) < pr.max_running_jobs \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM jobs x JOIN stages xs ON xs.id = x.stage_id \
                 WHERE xs.pipeline_id = p.id AND xs.position < s.position \
                   AND x.status NOT IN ('success') \
                   AND NOT (x.status = 'failed' AND x.allow_failure) \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM jobs y JOIN stages ys ON ys.id = y.stage_id \
                 WHERE ys.pipeline_id = p.id AND ys.position = s.position \
                   AND y.status = 'failed' AND NOT y.allow_failure \
               ) \
             ORDER BY q.priority DESC, q.not_before, q.queued_at, p.created_at, s.position, j.position, q.id \
             LIMIT 1 \
             FOR UPDATE OF q, pr SKIP LOCKED FOR SHARE OF g \
         ), claimed_job AS ( \
             UPDATE jobs j \
             SET status = 'running', started_at = COALESCE(started_at, now()) \
             FROM candidate c \
             WHERE j.id = c.job_id \
               AND j.status = 'queued' \
             RETURNING j.id \
         ), claimed_attempt AS ( \
             UPDATE execution_attempts a \
             SET status = 'running', trigger = 'external_runner', started_at = COALESCE(started_at, now()) \
             FROM candidate c \
             WHERE a.id = c.attempt_id \
               AND a.status = 'queued' \
               AND EXISTS (SELECT 1 FROM claimed_job) \
             RETURNING a.id, a.attempt_no \
         ), next_generation AS ( \
             SELECT COALESCE(MAX(l.generation), 0) + 1 AS generation \
             FROM job_leases l \
             JOIN candidate c ON c.job_id = l.job_id \
         ), created_lease AS ( \
             INSERT INTO job_leases \
                 (id, job_id, attempt_id, runner_id, runner_name, lease_status, generation, \
                  lease_expires_at, lease_token_hash, ack_deadline, runner_protocol_version) \
             SELECT $1, c.job_id, ca.id, $2, $3, 'active', ng.generation, \
                    now() + ($4::bigint * interval '1 second'), $5, \
                    now() + ($6::bigint * interval '1 second'), $7 \
             FROM candidate c \
             CROSS JOIN claimed_attempt ca \
             CROSS JOIN next_generation ng \
             RETURNING id AS lease_id, generation, lease_expires_at, ack_deadline \
         ), claimed_queue AS ( \
             UPDATE job_queue q \
             SET state = 'leased', lease_id = cl.lease_id, leased_at = now(), updated_at = now() \
             FROM candidate c \
             CROSS JOIN created_lease cl \
             WHERE q.id = c.queue_id \
               AND q.state = 'queued' \
             RETURNING cl.lease_id, cl.generation, cl.lease_expires_at, cl.ack_deadline \
         ) \
         SELECT cq.lease_id, c.job_id, c.stage_id, ca.id AS attempt_id, ca.attempt_no, \
                c.pipeline_id, c.pipeline_variables, c.job_name, c.image, c.command, c.timeout_seconds, \
                c.git_ref, c.commit_sha, c.repository_url, c.catalog_kind, c.catalog_external_url, c.catalog_slug, c.catalog_group_slug, c.required_secrets, c.artifact_paths, cq.generation, \
                cq.lease_expires_at, cq.ack_deadline, c.plan_sha256 \
         FROM candidate c \
         CROSS JOIN claimed_attempt ca \
         CROSS JOIN claimed_queue cq",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(&runner.name)
    .bind(LEASE_TTL_SECONDS)
    .bind(&lease_token_hash)
    .bind(ACK_DEADLINE_SECONDS)
    .bind(PROTOCOL_VERSION)
    .bind(runner_tags)
    .bind(runner_publish_registry(&runner.capabilities))
    .bind(runner_supports_job(&runner.capabilities, "helm-deploy-v1") && selected_executor(&runner.capabilities)==Some("kubernetes"))
    .bind(runner_helm_targets(&runner.capabilities))
    .bind(runner.capabilities.get("pipelineVariables").and_then(serde_json::Value::as_bool) == Some(true))
    .bind(&denied_attempts)
        .fetch_optional(&mut *tx)
        .await;
        let row = match row {
            Ok(Some(row)) => row,
            Ok(None) => {
                tx.rollback().await.map_err(ApiError::internal)?;
                return authority_denial.map_or(Ok(None), Err);
            }
            Err(error) if is_claim_serialization_failure(&error) => {
                tx.rollback().await.map_err(ApiError::internal)?;
                tokio::task::yield_now().await;
                continue;
            }
            Err(error) => return Err(ApiError::internal(error)),
        };
        let owner_clock = match crate::pipeline_authority::confirm(
            &mut tx,
            row.pipeline_id,
            row.attempt_id,
        )
        .await
        {
            Ok(clock) => clock,
            Err(error) if error.status == StatusCode::FORBIDDEN => {
                // Roll back the provisional lease. Current authority can be restored;
                // only exclude this exact attempt from the current poll.
                tx.rollback().await.map_err(ApiError::internal)?;
                tracing::debug!(pipeline_id = %row.pipeline_id, attempt_id = %row.attempt_id,
                    "runner claim refused by current pipeline authority");
                denied_attempts.push(row.attempt_id);
                authority_denial = Some(error);
                remaining_attempts += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        if let Some(clock) = owner_clock {
            clock.bind_commit_clock(&mut tx).await?;
        }
        let environment = match cicd_domain::pipeline_variables::from_variables(
            row.pipeline_variables.as_ref(),
            &row.required_secrets,
        ) {
            Ok(environment) => environment,
            Err(error) => {
                refuse_undispatched(&mut tx, &row, &error).await?;
                match tx.commit().await {
                    Ok(()) => {}
                    Err(error) if is_claim_serialization_failure(&error) => continue,
                    Err(error) => return Err(ApiError::internal(error)),
                }
                crate::execution::pipeline_status::refresh(db, row.stage_id)
                    .await
                    .map_err(ApiError::internal)?;
                continue;
            }
        };
        let checkout_url = match row.catalog_kind.as_deref() {
            Some("external") => row
                .catalog_external_url
                .clone()
                .ok_or_else(|| ApiError::service_unavailable("invalid_repository_catalog"))?,
            Some("hosted") => {
                let slug = row
                    .catalog_slug
                    .as_deref()
                    .ok_or_else(|| ApiError::service_unavailable("invalid_repository_catalog"))?;
                match row.catalog_group_slug.as_deref() {
                    Some(group) => format!("/git/{group}/{slug}.git"),
                    None => format!("/git/{slug}.git"),
                }
            }
            _ => row.repository_url.clone(),
        };
        let (image_publish, helm_deploy) = if matches!(
            row.command.as_str(),
            "forge:image-publish" | "forge:helm-deploy"
        ) {
            let (plan, plan_hash, config_hash, raw_config, resolved_commit, config_source): (
                serde_json::Value,
                String,
                String,
                String,
                Option<String>,
                String,
            ) = sqlx::query_as(
                "SELECT plan, plan_sha256, config_sha256, raw_config, resolved_commit_sha, config_source
                     FROM pipeline_plans WHERE pipeline_id=$1",
            )
            .bind(row.pipeline_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::conflict("Typed job requires an immutable execution plan"))?;
            if row.command == "forge:image-publish" {
                (
                    Some(validated_image_publish(
                        &row,
                        &plan,
                        &plan_hash,
                        &config_hash,
                        &raw_config,
                        resolved_commit.as_deref(),
                        &config_source,
                    )?),
                    None,
                )
            } else {
                let spec = validated_helm_deploy(
                    &row,
                    &plan,
                    &plan_hash,
                    &config_hash,
                    &raw_config,
                    resolved_commit.as_deref(),
                    &config_source,
                )?;
                let prepared = crate::deployment_runtime::prepare(
                    &mut tx,
                    artifacts,
                    row.pipeline_id,
                    row.job_id,
                    &row.job_name,
                    row.attempt_id,
                    row.lease_id,
                    row.generation,
                    row.commit_sha
                        .as_deref()
                        .ok_or_else(|| ApiError::conflict("Deployment source pin missing"))?,
                    &plan,
                    &spec,
                )
                .await?;
                let Some(offer) = prepared else {
                    refuse_undispatched(
                        &mut tx,
                        &row,
                        "A newer pipeline is already applied to this environment",
                    )
                    .await?;
                    match tx.commit().await {
                        Ok(()) => {}
                        Err(error) if is_claim_serialization_failure(&error) => continue,
                        Err(error) => return Err(ApiError::internal(error)),
                    }
                    crate::execution::pipeline_status::refresh(db, row.stage_id)
                        .await
                        .map_err(ApiError::internal)?;
                    continue;
                };
                (None, Some(offer))
            }
        } else {
            (None, None)
        };
        match tx.commit().await {
            Ok(()) => {}
            Err(error) if is_claim_serialization_failure(&error) => {
                tokio::task::yield_now().await;
                continue;
            }
            Err(error) => return Err(ApiError::internal(error)),
        }
        crate::execution::pipeline_status::refresh(db, row.stage_id)
            .await
            .map_err(ApiError::internal)?;

        return Ok(Some(RunnerLeaseOffer {
            protocol_version: PROTOCOL_VERSION,
            lease_id: row.lease_id,
            lease_token,
            fencing_token: row.generation,
            ack_deadline: row.ack_deadline,
            lease_expires_at: row.lease_expires_at,
            plan_sha256: row.plan_sha256,
            attempt: RunnerAttemptSpec {
                id: row.attempt_id,
                number: row.attempt_no,
                pipeline_id: row.pipeline_id,
                job_id: row.job_id,
                job_key: row.job_name,
                git_ref: row.git_ref,
                commit_sha: row.commit_sha,
                executor: selected_executor(&runner.capabilities)
                    .ok_or_else(|| ApiError::conflict("Runner executor unavailable"))?
                    .to_string(),
                image: row.image,
                commands: vec![row.command],
                environment,
                secrets: row.required_secrets,
                timeout_seconds: row.timeout_seconds,
                workspace: RunnerWorkspace {
                    checkout: true,
                    checkout_url: Some(checkout_url),
                },
                artifacts: row.artifact_paths,
                image_publish,
                helm_deploy,
            },
        }));
    }

    tracing::warn!(
        runner_id = %runner.id,
        attempts = CLAIM_SERIALIZATION_ATTEMPTS,
        "runner claim remained contended after serialization retries"
    );
    authority_denial.map_or(Ok(None), Err)
}

async fn refuse_undispatched(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &ClaimedWork,
    diagnostic: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE execution_attempts SET status='failed',finished_at=now(),error_tail=$2
        WHERE id=$1 AND status='running'",
    )
    .bind(row.attempt_id)
    .bind(diagnostic)
    .execute(&mut **tx)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE jobs SET status='failed',finished_at=now()
        WHERE id=$1 AND status='running'",
    )
    .bind(row.job_id)
    .execute(&mut **tx)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE job_leases SET lease_status='completed',terminal_status='failed',
        completed_at=now(),completion_received_at=now(),error_tail=$2
        WHERE id=$1 AND lease_status='active'",
    )
    .bind(row.lease_id)
    .bind(diagnostic)
    .execute(&mut **tx)
    .await
    .map_err(ApiError::internal)?;
    crate::store::close_job_queue_for_attempt_tx(tx, row.attempt_id, "failed")
        .await
        .map_err(ApiError::internal)?;
    Ok(())
}

fn is_claim_serialization_failure(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db_error) if db_error.code().as_deref() == Some("40001"))
}

pub(crate) async fn git_checkout_authority(
    db: &PgPool,
    headers: &HeaderMap,
    repository: Uuid,
) -> Result<Option<crate::git_host::GitDeadline>, ApiError> {
    let runner = authenticate_runner(db, headers).await?;
    let lease_id =
        required_uuid_header(headers, "x-runner-lease-id", "runner lease id is required")?;
    let token = required_text_header(headers, "x-lease-token", "lease token is required")?;
    let generation = required_i64_header(headers, "x-fencing-token", "lease fence is required")?;
    let mut connection = db.acquire().await.map_err(ApiError::internal)?;
    let (pipeline, attempt): (Uuid, Uuid) = sqlx::query_as(
        "SELECT s.pipeline_id, l.attempt_id
         FROM job_leases l
         JOIN execution_attempts a ON a.id=l.attempt_id AND a.job_id=l.job_id
         JOIN jobs j ON j.id=l.job_id
         JOIN stages s ON s.id=j.stage_id
         JOIN pipelines p ON p.id=s.pipeline_id
         JOIN projects pr ON pr.id=p.project_id
         JOIN repository_catalog r ON r.id=pr.repository_id
         LEFT JOIN git_groups g ON g.id=r.group_id
         WHERE l.id=$1 AND l.runner_id=$2 AND l.lease_token_hash=$3 AND l.generation=$4
           AND r.id=$5 AND r.kind='hosted' AND r.ready
           AND COALESCE(forge_effective_group_state(g.id)='active',g.namespace_managed IS DISTINCT FROM TRUE)
           AND l.lease_status='active' AND l.lease_expires_at>clock_timestamp()
           AND l.acknowledged_at IS NOT NULL AND l.cancel_requested_at IS NULL
           AND j.status='running' AND a.status='running'
           AND NOT EXISTS (SELECT 1 FROM task_pipeline_intents ti WHERE ti.pipeline_id=p.id)",
    )
    .bind(lease_id)
    .bind(runner.id)
    .bind(cicd_app::auth::hash_token(&token))
    .bind(generation)
    .bind(repository)
    .fetch_optional(&mut *connection)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::forbidden)?;
    crate::pipeline_authority::confirm(&mut connection, pipeline, attempt).await
}

async fn authenticate_runner(
    db: &PgPool,
    headers: &HeaderMap,
) -> Result<AuthenticatedRunner, ApiError> {
    let token = bearer_token(headers)?;
    let token_hash = cicd_app::auth::hash_token(token);
    let runner = sqlx::query_as::<_, AuthenticatedRunner>(
        "SELECT id, name, tags, status, draining, capabilities \
         FROM runners \
         WHERE credential_hash = $1 \
           AND disabled_at IS NULL \
           AND (credential_expires_at IS NULL OR credential_expires_at > now())",
    )
    .bind(token_hash)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::unauthorized)?;
    Ok(runner)
}

fn bearer_token(headers: &HeaderMap) -> Result<&str, ApiError> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(ApiError::unauthorized)?;
    value
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(ApiError::unauthorized)
}

fn required_text_header(
    headers: &HeaderMap,
    name: &'static str,
    message: &'static str,
) -> Result<String, ApiError> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| ApiError::bad_request(message))
}

fn required_i32_header(
    headers: &HeaderMap,
    name: &'static str,
    message: &'static str,
) -> Result<i32, ApiError> {
    required_text_header(headers, name, message)?
        .parse()
        .map_err(|_| ApiError::bad_request(message))
}

fn required_i64_header(
    headers: &HeaderMap,
    name: &'static str,
    message: &'static str,
) -> Result<i64, ApiError> {
    required_text_header(headers, name, message)?
        .parse()
        .map_err(|_| ApiError::bad_request(message))
}

fn required_uuid_header(
    headers: &HeaderMap,
    name: &'static str,
    message: &'static str,
) -> Result<Uuid, ApiError> {
    required_text_header(headers, name, message)?
        .parse()
        .map_err(|_| ApiError::bad_request(message))
}

fn control_response(row: LeaseControlRow) -> RunnerLeaseControlResponse {
    RunnerLeaseControlResponse {
        protocol_version: PROTOCOL_VERSION,
        lease_expires_at: row.lease_expires_at,
        renew_after: row.renew_after,
        cancel_requested: row.cancel_requested,
    }
}

async fn lease_mutation_error(db: &PgPool, lease_id: Uuid, runner_id: Uuid) -> ApiError {
    match sqlx::query_as::<_, LeaseStateRow>(
        "SELECT lease_status, lease_expires_at <= now() AS expired, \
                (ack_deadline IS NOT NULL AND acknowledged_at IS NULL AND ack_deadline <= now()) AS ack_expired \
         FROM job_leases WHERE id = $1 AND runner_id = $2",
    )
    .bind(lease_id)
    .bind(runner_id)
    .fetch_optional(db)
    .await
    {
        Ok(Some(row)) if row.expired || row.ack_expired => {
            ApiError::gone("runner lease expired")
        }
        Ok(Some(row)) if row.lease_status != "active" => ApiError::conflict("lease is not active"),
        Ok(Some(_)) => ApiError::conflict("lease_fenced"),
        Ok(None) => ApiError::not_found(),
        Err(error) => ApiError::internal(error),
    }
}

fn validate_registration_token(value: &str, configured: Option<&str>) -> Result<(), ApiError> {
    let configured = configured
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ApiError::service_unavailable("runner registration token is not configured")
        })?;
    if configured.as_bytes().ct_eq(value.trim().as_bytes()).into() {
        Ok(())
    } else {
        Err(ApiError::unauthorized())
    }
}

fn validate_protocol_version(version: i32) -> Result<(), ApiError> {
    if version == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(ApiError::bad_request("unsupported_protocol_version"))
    }
}

fn validate_name(name: &str) -> Result<(), ApiError> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(ApiError::bad_request(
            "runner name must be 1..128 characters",
        ));
    }
    Ok(())
}

fn validate_tags(tags: &[String]) -> Result<(), ApiError> {
    normalize_tags(tags).map(|_| ())
}

fn normalize_tags(tags: &[String]) -> Result<Vec<String>, ApiError> {
    if tags.len() > MAX_TAGS {
        return Err(ApiError::bad_request(
            "runner tags must match ^[a-z0-9][a-z0-9._-]{0,62}$ and max 64 items",
        ));
    }
    let mut normalized = BTreeSet::new();
    for tag in tags {
        let tag = tag.trim();
        if !valid_tag(tag) {
            return Err(ApiError::bad_request(
                "runner tags must match ^[a-z0-9][a-z0-9._-]{0,62}$ and max 64 items",
            ));
        }
        normalized.insert(tag.to_string());
    }
    Ok(normalized.into_iter().collect())
}

fn poll_runner_tags(
    runner: &AuthenticatedRunner,
    requested_tags: &[String],
) -> Result<Vec<String>, ApiError> {
    let requested = normalize_tags(requested_tags)?;
    if requested.is_empty() {
        return Ok(runner.tags.clone());
    }
    let stored: BTreeSet<&str> = runner.tags.iter().map(String::as_str).collect();
    if requested
        .iter()
        .any(|requested| !stored.contains(requested.as_str()))
    {
        return Err(ApiError::bad_request(
            "poll tags must be a subset of current runner tags",
        ));
    }
    Ok(requested)
}

fn normalize_secret_names(names: &[String]) -> Result<Vec<String>, ApiError> {
    if names.is_empty() || names.len() > MAX_SECRET_NAMES {
        return Err(ApiError::bad_request(
            "secret names must match ^[A-Z][A-Z0-9_]{0,127}$ and require 1..64 items",
        ));
    }
    let mut normalized = BTreeSet::new();
    for name in names {
        let name = name.trim();
        if !valid_secret_name(name) {
            return Err(ApiError::bad_request(
                "secret names must match ^[A-Z][A-Z0-9_]{0,127}$ and require 1..64 items",
            ));
        }
        normalized.insert(name.to_string());
    }
    Ok(normalized.into_iter().collect())
}

fn valid_secret_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_uppercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn valid_tag(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_capabilities(value: &serde_json::Value) -> Result<(), ApiError> {
    let Some(object) = value.as_object() else {
        return Err(ApiError::bad_request("capabilities must be an object"));
    };

    if object
        .get("pipelineVariables")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err(ApiError::bad_request(
            "capabilities.pipelineVariables must be a boolean",
        ));
    }

    if object
        .get("imagePublishRegistryPrefix")
        .is_some_and(|value| {
            !value
                .as_str()
                .is_some_and(cicd_domain::published_image::valid_registry_prefix)
        })
    {
        return Err(ApiError::bad_request(
            "capabilities.imagePublishRegistryPrefix must be a canonical registry prefix",
        ));
    }

    if let Some(targets) = object.get("helmTargets") {
        let array = targets
            .as_array()
            .ok_or_else(|| ApiError::bad_request("capabilities.helmTargets must be an array"))?;
        if array.len() > 32 || runner_helm_targets(value).len() != array.len() {
            return Err(ApiError::bad_request(
                "capabilities.helmTargets requires at most 32 canonical environment UUIDs",
            ));
        }
    }
    if let Some(images) = object.get("allowedImages") {
        let images = images
            .as_array()
            .ok_or_else(|| ApiError::bad_request("capabilities.allowedImages must be an array"))?;
        if images.len() > 128
            || images.iter().any(|image| {
                !image
                    .as_str()
                    .is_some_and(crate::execution::kubernetes::digest_image)
            })
        {
            return Err(ApiError::bad_request(
                "capabilities.allowedImages requires immutable image references",
            ));
        }
    }
    for capability in ["executorKinds", "jobKinds"] {
        if let Some(executor_kinds) = object.get(capability) {
            let Some(executor_kinds) = executor_kinds.as_array() else {
                return Err(ApiError::bad_request(
                    "capabilities.executorKinds must be an array",
                ));
            };
            if executor_kinds.len() > 16 {
                return Err(ApiError::bad_request(
                    "capabilities.executorKinds must contain at most 16 items",
                ));
            }
            for kind in executor_kinds {
                let Some(kind) = kind.as_str().map(str::trim) else {
                    return Err(ApiError::bad_request(
                        "capabilities.executorKinds must contain executor names",
                    ));
                };
                if !valid_tag(kind) {
                    return Err(ApiError::bad_request(
                        "capabilities.executorKinds must match ^[a-z0-9][a-z0-9._-]{0,62}$",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn selected_executor(capabilities: &serde_json::Value) -> Option<&'static str> {
    if capabilities.get("executorKinds").is_some()
        && runner_supports_executor(capabilities, "kubernetes")
    {
        Some("kubernetes")
    } else if runner_supports_executor(capabilities, CURRENT_EXECUTOR_KIND) {
        Some(CURRENT_EXECUTOR_KIND)
    } else {
        None
    }
}

fn runner_publish_registry(capabilities: &serde_json::Value) -> Option<&str> {
    if !runner_supports_job(capabilities, "image-publish-v1")
        || selected_executor(capabilities) != Some("kubernetes")
    {
        return None;
    }
    capabilities
        .get("imagePublishRegistryPrefix")
        .and_then(serde_json::Value::as_str)
        .filter(|prefix| cicd_domain::published_image::valid_registry_prefix(prefix))
}

fn runner_helm_targets(capabilities: &serde_json::Value) -> Vec<String> {
    capabilities
        .get("helmTargets")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|value| {
                    Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == *value)
                })
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn runner_supports_job(capabilities: &serde_json::Value, kind: &str) -> bool {
    capabilities
        .get("jobKinds")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|value| value.as_str() == Some(kind)))
}

fn matches_claimed_plan(
    row: &ClaimedWork,
    plan: &serde_json::Value,
    plan_hash: &str,
    config_hash: &str,
    raw_config: &str,
    resolved_commit: Option<&str>,
    config_source: &str,
) -> bool {
    let Some(commit) = resolved_commit else {
        return false;
    };
    matches!(config_source, "repository" | "development_workspace")
        && cicd_domain::image_build::valid_commit(commit)
        && row.commit_sha.as_deref() == Some(commit)
        && row.plan_sha256.as_deref() == Some(plan_hash)
        && crate::execution_plan::matches_snapshot(
            plan,
            config_source,
            commit,
            raw_config,
            plan_hash,
            config_hash,
        )
}

/// Validate before committing the claim. The lease and source identities remain
/// server-owned; an ordinary repository build never invents a task intent.
fn validated_image_publish(
    row: &ClaimedWork,
    plan: &serde_json::Value,
    plan_hash: &str,
    config_hash: &str,
    raw_config: &str,
    resolved_commit: Option<&str>,
    config_source: &str,
) -> Result<cicd_domain::image_publish::ImagePublishSpec, ApiError> {
    let invalid =
        || ApiError::conflict("Image publication differs from its immutable execution plan");
    let entry = plan["jobs"]
        .as_array()
        .and_then(|jobs| {
            jobs.iter()
                .find(|entry| entry["key"].as_str() == Some(row.job_name.as_str()))
        })
        .ok_or_else(invalid)?;
    let spec: cicd_domain::image_publish::ImagePublishSpec =
        serde_json::from_value(entry["image_publish"].clone()).map_err(|_| invalid())?;
    spec.validate().map_err(ApiError::conflict)?;
    let artifacts = vec![
        spec.descriptor_artifact.clone(),
        spec.published_artifact.clone(),
    ];
    if !matches_claimed_plan(
        row,
        plan,
        plan_hash,
        config_hash,
        raw_config,
        resolved_commit,
        config_source,
    ) || row.command != "forge:image-publish"
        || entry["command"] != row.command
        || row.image != "forge:runner-image-publish"
        || entry["image"] != row.image
        || entry["commands"] != serde_json::json!([])
        || entry["required_secrets"] != serde_json::json!([])
        || !row.required_secrets.is_empty()
        || entry["allow_failure"] != false
        || row.artifact_paths != artifacts
        || entry["artifact_paths"] != serde_json::json!(artifacts)
    {
        return Err(invalid());
    }
    Ok(spec)
}

fn validated_helm_deploy(
    row: &ClaimedWork,
    plan: &serde_json::Value,
    plan_hash: &str,
    config_hash: &str,
    raw_config: &str,
    resolved_commit: Option<&str>,
    config_source: &str,
) -> Result<cicd_domain::helm_deploy::HelmDeploySpec, ApiError> {
    let invalid =
        || ApiError::conflict("Helm deployment differs from its immutable execution plan");
    let entry = plan["jobs"]
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry["key"].as_str() == Some(row.job_name.as_str()))
        })
        .ok_or_else(invalid)?;
    let spec: cicd_domain::helm_deploy::HelmDeploySpec =
        serde_json::from_value(entry["helm_deploy"].clone()).map_err(|_| invalid())?;
    spec.validate().map_err(ApiError::conflict)?;
    let artifacts = vec![spec.receipt_artifact.clone()];
    if !matches_claimed_plan(
        row,
        plan,
        plan_hash,
        config_hash,
        raw_config,
        resolved_commit,
        config_source,
    ) || row.command != "forge:helm-deploy"
        || entry["command"] != row.command
        || row.image != "forge:runner-helm-deploy"
        || entry["image"] != row.image
        || entry["commands"] != serde_json::json!([])
        || !row.required_secrets.is_empty()
        || entry["required_secrets"] != serde_json::json!([])
        || entry["allow_failure"] != false
        || row.artifact_paths != artifacts
        || entry["artifact_paths"] != serde_json::json!(artifacts)
    {
        return Err(invalid());
    }
    Ok(spec)
}

#[cfg(test)]
mod typed_job_capability_tests {
    use super::*;
    #[test]
    fn typed_deployment_preserves_plan_source_and_commit_fences() {
        let commit = "a".repeat(40);
        let raw = "published owner recipe";
        let config_hash = format!("{:x}", Sha256::digest(raw.as_bytes()));
        let mut row = ClaimedWork {
            lease_id: Uuid::new_v4(),
            job_id: Uuid::new_v4(),
            stage_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            attempt_no: 1,
            pipeline_id: Uuid::new_v4(),
            pipeline_variables: None,
            job_name: "deploy".into(),
            image: "forge:runner-helm-deploy".into(),
            command: "forge:helm-deploy".into(),
            timeout_seconds: 60,
            git_ref: "main".into(),
            commit_sha: Some(commit.clone()),
            repository_url: "https://example.test/source.git".into(),
            catalog_kind: None,
            catalog_external_url: None,
            catalog_slug: None,
            catalog_group_slug: None,
            required_secrets: vec![],
            artifact_paths: vec!["out/release.json".into()],
            generation: 1,
            lease_expires_at: OffsetDateTime::now_utc(),
            ack_deadline: OffsetDateTime::now_utc(),
            plan_sha256: None,
        };
        for (stored_source, plan_source, allowed) in [
            ("repository", "repository", true),
            ("development_workspace", "development_workspace", true),
            ("repository", "development_workspace", false),
            ("development_workspace", "repository", false),
            ("legacy_template", "legacy_template", false),
        ] {
            let plan = serde_json::json!({"format":"v1-dag","version":1,"config_source":plan_source,
                "resolved_commit_sha":commit,"jobs":[{"key":"deploy","command":row.command,
                    "image":row.image,"commands":[],"required_secrets":[],"allow_failure":false,
                    "artifact_paths":row.artifact_paths,"helm_deploy":{"environment_id":Uuid::new_v4(),
                        "receipt_artifact":"out/release.json","images":{"image":{"job":"publish","artifact":"out/image.json"}}}}]});
            let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&plan).unwrap()));
            row.plan_sha256 = Some(hash.clone());
            assert_eq!(
                validated_helm_deploy(
                    &row,
                    &plan,
                    &hash,
                    &config_hash,
                    raw,
                    Some(&commit),
                    stored_source
                )
                .is_ok(),
                allowed,
                "stored={stored_source}, plan={plan_source}"
            );
            if allowed {
                assert!(
                    validated_helm_deploy(
                        &row,
                        &plan,
                        &hash,
                        &config_hash,
                        raw,
                        Some(&"b".repeat(40)),
                        stored_source
                    )
                    .is_err()
                );
                assert!(
                    validated_helm_deploy(
                        &row,
                        &plan,
                        &"0".repeat(64),
                        &config_hash,
                        raw,
                        Some(&commit),
                        stored_source
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn legacy_runner_has_no_implicit_build_or_deploy_capability() {
        for value in [
            serde_json::json!({}),
            serde_json::json!({"executorKinds":["kubernetes"]}),
        ] {
            assert!(!runner_supports_job(&value, "image-publish-v1"));
            assert!(!runner_supports_job(&value, "helm-deploy-v1"));
        }
        assert!(runner_supports_job(
            &serde_json::json!({"jobKinds":["image-publish-v1"]}),
            "image-publish-v1"
        ));
        assert!(
            validate_capabilities(&serde_json::json!({"jobKinds":"image-publish-v1"})).is_err()
        );
        assert!(validate_capabilities(&serde_json::json!({"jobKinds":["--invalid"]})).is_err());
    }
}

fn runner_supports_executor(capabilities: &serde_json::Value, executor: &str) -> bool {
    match capabilities.get("executorKinds") {
        None => true,
        Some(serde_json::Value::Array(kinds)) => kinds
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|kind| kind.trim() == executor),
        Some(_) => false,
    }
}

fn default_capabilities() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn validate_log_lines(lines: &[RunnerLogLine]) -> Result<(), ApiError> {
    if lines.is_empty() || lines.len() > MAX_LOG_LINES {
        return Err(ApiError::bad_request(
            "log append requires 1..100 lines per request",
        ));
    }
    for line in lines {
        let stream = normalize_log_stream(&line.stream);
        if !matches!(stream, "stdout" | "stderr" | "system") {
            return Err(ApiError::bad_request(
                "log stream must be stdout, stderr or system",
            ));
        }
        if line.message.chars().count() > MAX_LOG_MESSAGE_LEN {
            return Err(ApiError::bad_request(
                "log message must be at most 8192 characters",
            ));
        }
        let trimmed = line.message.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.contains(['\r', '\n']) {
            return Err(ApiError::bad_request(
                "log message must contain a single line",
            ));
        }
    }
    Ok(())
}

fn validate_capacity(total_slots: i32, busy_slots: i32) -> Result<(), ApiError> {
    if !(1..=1024).contains(&total_slots) || busy_slots < 0 || busy_slots > total_slots {
        return Err(ApiError::bad_request(
            "capacity total_slots must be 1..1024 and busy_slots must be within total_slots",
        ));
    }
    Ok(())
}

fn validate_poll_request(input: &RunnerPollRequest) -> Result<(), ApiError> {
    validate_tags(&input.tags)?;
    if !(0..=1024).contains(&input.capacity.free_slots) {
        return Err(ApiError::bad_request(
            "free_slots must be between 0 and 1024",
        ));
    }
    if !(0..=POLL_WAIT_MAX_SECONDS).contains(&input.wait_seconds) {
        return Err(ApiError::bad_request(
            "wait_seconds must be between 0 and 30",
        ));
    }
    if input
        .capability_digest
        .as_deref()
        .is_some_and(|value| value.len() > 128)
    {
        return Err(ApiError::bad_request(
            "capability_digest must be at most 128 characters",
        ));
    }
    Ok(())
}

fn terminal_status_for_outcome(outcome: &str) -> Result<&'static str, ApiError> {
    match outcome {
        "success" => Ok("success"),
        "failed" | "timed_out" | "lost" => Ok("failed"),
        "canceled" => Ok("canceled"),
        _ => Err(ApiError::bad_request("unsupported runner outcome")),
    }
}

fn lease_status_for_terminal(terminal_status: &str) -> &'static str {
    match terminal_status {
        "canceled" => "canceled",
        _ => "completed",
    }
}

fn truncate_diagnostic(value: &str) -> String {
    value.chars().take(MAX_DIAGNOSTIC_LEN).collect()
}

fn default_log_stream() -> String {
    "stdout".to_string()
}

fn normalize_log_stream(value: &str) -> &str {
    let stream = value.trim();
    if stream.is_empty() { "stdout" } else { stream }
}

fn format_runner_log_line(line: &RunnerLogLine) -> String {
    let stream = normalize_log_stream(&line.stream);
    let message = line.message.trim_end_matches(&['\r', '\n'][..]);
    format!("[{stream}] {message}")
}

fn new_opaque_token(prefix: &str) -> String {
    format!(
        "{}_{}{}",
        prefix,
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

fn token_hint(value: &str) -> String {
    let prefix = value.chars().take(18).collect::<String>();
    let suffix = value
        .chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!("{prefix}...{suffix}")
}

fn map_runner_insert_error(error: sqlx::Error) -> ApiError {
    match error {
        sqlx::Error::Database(db_error) if db_error.constraint() == Some("runners_name_key") => {
            ApiError::conflict("runner name already exists")
        }
        other => ApiError::internal(other),
    }
}

// ---------------------------------------------------------------------------
// K4.1: resumable artifact upload sessions (runner protocol v2)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactSessionBeginRequest {
    protocol_version: i32,
    lease_token: String,
    fencing_token: i64,
    attempt_id: Uuid,
    artifact_path: String,
    artifact_name: String,
    #[serde(default)]
    content_type: Option<String>,
    declared_size: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactSessionBeginResponse {
    session_id: Uuid,
    chunk_size: usize,
    received_bytes: i64,
    highest_chunk: i64,
    status: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactSessionStatusResponse {
    session_id: Uuid,
    received_bytes: i64,
    highest_chunk: i64,
    /// Resume hint: sorted chunk indices already persisted.
    persisted_chunks: Vec<i64>,
    status: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/artifact-sessions:begin",
    tag = "runner-protocol",
    request_body = ArtifactSessionBeginRequest,
    params(("lease_id" = Uuid, Path)),
    responses((status = 200, body = ArtifactSessionBeginResponse), (status = 400), (status = 401), (status = 403), (status = 409), (status = 410))
)]
pub(crate) async fn begin_artifact_upload_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(lease_id): Path<Uuid>,
    Json(input): Json<ArtifactSessionBeginRequest>,
) -> Result<Json<ArtifactSessionBeginResponse>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    if input.declared_size < 0
        || input.declared_size as u128 > body_limits::ARTIFACT_UPLOAD_BYTES as u128
    {
        return Err(ApiError::bad_request("declared artifact size out of range"));
    }

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let (row, owner_clock) = lease_artifact_row(
        db,
        lease_id,
        runner.id,
        &token_hash,
        input.fencing_token,
        input.attempt_id,
    )
    .await?;
    if !row
        .artifact_paths
        .iter()
        .any(|path| path == &input.artifact_path)
    {
        return Err(ApiError::forbidden());
    }

    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    if let Some(clock) = owner_clock {
        clock.bind_commit_clock(&mut tx).await?;
    }
    sqlx::query("SELECT id FROM job_leases WHERE id=$1 FOR UPDATE")
        .bind(lease_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;

    // Idempotent begin: an open session for the same (attempt, path) resumes.
    let existing = sqlx::query_as::<_, (Uuid, i64, i32, String)>(
        "SELECT id, received_bytes, highest_chunk, status \
         FROM artifact_upload_sessions \
         WHERE attempt_id = $1 AND artifact_path = $2 AND status = 'open'",
    )
    .bind(input.attempt_id)
    .bind(&input.artifact_path)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    if let Some((session_id, received_bytes, highest_chunk, status)) = existing {
        if let Some(clock) = owner_clock {
            clock.require()?;
        }
        return Ok(Json(ArtifactSessionBeginResponse {
            session_id,
            chunk_size: body_limits::ARTIFACT_CHUNK_BYTES,
            received_bytes,
            highest_chunk: highest_chunk as i64,
            status,
        }));
    }

    let session_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO artifact_upload_sessions \
             (id, lease_id, attempt_id, job_id, runner_id, artifact_path, artifact_name, \
              content_type, declared_size) \
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 \
         WHERE NOT EXISTS (\
             SELECT 1 FROM artifact_upload_sessions \
             WHERE attempt_id = $3 AND artifact_path = $6 AND status = 'open'\
         )",
    )
    .bind(session_id)
    .bind(lease_id)
    .bind(input.attempt_id)
    .bind(row.job_id)
    .bind(runner.id)
    .bind(&input.artifact_path)
    .bind(&input.artifact_name)
    .bind(
        input
            .content_type
            .as_deref()
            .unwrap_or("application/octet-stream"),
    )
    .bind(input.declared_size)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    tx.commit()
        .await
        .map_err(crate::git_host::GitDeadline::commit_error)?;
    Ok(Json(ArtifactSessionBeginResponse {
        session_id,
        chunk_size: body_limits::ARTIFACT_CHUNK_BYTES,
        received_bytes: 0,
        highest_chunk: -1,
        status: "open".into(),
    }))
}

/// Shared lease validation for artifact session mutations.
#[allow(clippy::type_complexity)]
async fn lease_artifact_row(
    db: &PgPool,
    lease_id: Uuid,
    runner_id: Uuid,
    token_hash: &str,
    fencing_token: i64,
    attempt_id: Uuid,
) -> Result<(RunnerArtifactLeaseRow, Option<crate::git_host::GitDeadline>), ApiError> {
    let row = sqlx::query_as::<_, RunnerArtifactLeaseRow>(
        "SELECT l.job_id, l.attempt_id, j.artifact_paths \
         FROM job_leases l \
         JOIN jobs j ON j.id = l.job_id \
         JOIN execution_attempts a ON a.id = l.attempt_id \
         WHERE l.id = $1 \
           AND l.runner_id = $2 \
           AND l.lease_status = 'active' \
           AND l.lease_token_hash = $3 \
           AND l.generation = $4 \
           AND l.attempt_id = $5 \
           AND l.lease_expires_at > now() \
           AND l.acknowledged_at IS NOT NULL \
           AND j.status = 'running' \
           AND a.status = 'running'",
    )
    .bind(lease_id)
    .bind(runner_id)
    .bind(token_hash)
    .bind(fencing_token)
    .bind(attempt_id)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;
    let row = row.ok_or_else(|| ApiError::gone("lease is no longer active"))?;
    let clock = lease_owner_clock(db, lease_id, runner_id, token_hash, fencing_token).await?;
    if let Some(clock) = clock {
        clock.require()?;
    }
    Ok((row, clock))
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks",
    tag = "runner-protocol",
    request_body = Vec<u8>,
    params(
        ("lease_id" = Uuid, Path),
        ("session_id" = Uuid, Path),
        ("X-Runner-Protocol-Version" = i32, Header),
        ("X-Lease-Token" = String, Header),
        ("X-Fencing-Token" = i64, Header),
        ("X-Attempt-Id" = Uuid, Header),
        ("X-Chunk-Index" = i64, Header),
        ("X-Chunk-Sha256" = String, Header)
    ),
    responses((status = 200, body = ArtifactSessionStatusResponse), (status = 400), (status = 401), (status = 403), (status = 409, description = "chunk index regression"), (status = 410), (status = 413))
)]
pub(crate) async fn append_artifact_upload_chunk(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((lease_id, session_id)): Path<(Uuid, Uuid)>,
    body: Bytes,
) -> Result<Json<ArtifactSessionStatusResponse>, ApiError> {
    let protocol_version = required_i32_header(
        &headers,
        "x-runner-protocol-version",
        "runner protocol version header is required",
    )?;
    validate_protocol_version(protocol_version)?;
    let lease_token =
        required_text_header(&headers, "x-lease-token", "lease token header is required")?;
    let fencing_token = required_i64_header(
        &headers,
        "x-fencing-token",
        "fencing token header is required",
    )?;
    let attempt_id =
        required_uuid_header(&headers, "x-attempt-id", "attempt id header is required")?;
    let chunk_index =
        required_i64_header(&headers, "x-chunk-index", "chunk index header is required")?;
    let chunk_sha = required_text_header(
        &headers,
        "x-chunk-sha256",
        "chunk sha256 header is required",
    )?;
    if fencing_token < 1 {
        return Err(ApiError::bad_request("fencing token is required"));
    }
    if chunk_index < 0 {
        return Err(ApiError::bad_request("chunk index must be non-negative"));
    }
    if body.len() > body_limits::ARTIFACT_CHUNK_BYTES {
        return Err(ApiError::bad_request(
            "chunk body exceeds the 8 MiB chunk cap",
        ));
    }
    let mut digest = Sha256::new();
    digest.update(&body);
    let actual_hex = format!("{:x}", digest.finalize());
    if !chunk_sha.eq_ignore_ascii_case(&actual_hex) {
        return Err(ApiError::bad_request("chunk sha256 mismatch"));
    }

    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(&lease_token);
    let (_, owner_clock) = lease_artifact_row(
        db,
        lease_id,
        runner.id,
        &token_hash,
        fencing_token,
        attempt_id,
    )
    .await?;

    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    if let Some(clock) = owner_clock {
        clock.bind_commit_clock(&mut tx).await?;
    }
    let session = sqlx::query_as::<_, (i64, i32, i64, String)>(
        "SELECT declared_size, highest_chunk, received_bytes, status \
         FROM artifact_upload_sessions \
         WHERE id = $1 AND attempt_id = $2 AND runner_id = $3 AND lease_id = $4 \
           FOR UPDATE",
    )
    .bind(session_id)
    .bind(attempt_id)
    .bind(runner.id)
    .bind(lease_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    let Some((declared_size, highest_chunk, received_bytes, status)) = session else {
        return Err(ApiError::not_found());
    };
    if status != "open" {
        return Err(ApiError::conflict("artifact session is not open"));
    }
    if chunk_index != highest_chunk as i64 + 1 {
        return Err(ApiError::conflict(
            "chunk index must extend the sequential high-water mark",
        ));
    }
    let byte_offset = received_bytes;
    if byte_offset + body.len() as i64 > declared_size {
        return Err(ApiError::bad_request(
            "chunk overruns declared artifact size",
        ));
    }

    sqlx::query(
        "INSERT INTO artifact_upload_chunks \
             (session_id, chunk_index, byte_offset, byte_length, sha256) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (session_id, chunk_index) DO NOTHING",
    )
    .bind(session_id)
    .bind(chunk_index)
    .bind(byte_offset)
    .bind(body.len() as i64)
    .bind(&chunk_sha)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    sqlx::query(
        "INSERT INTO artifact_chunk_blobs (session_id, chunk_index, data) \
         VALUES ($1, $2, $3) \
         ON CONFLICT (session_id, chunk_index) DO NOTHING",
    )
    .bind(session_id)
    .bind(chunk_index)
    .bind(body.as_ref())
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;

    sqlx::query(
        "UPDATE artifact_upload_sessions \
         SET received_bytes = $2, highest_chunk = $3, updated_at = now() \
         WHERE id = $1",
    )
    .bind(session_id)
    .bind(byte_offset + body.len() as i64)
    .bind(chunk_index)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    tx.commit()
        .await
        .map_err(crate::git_host::GitDeadline::commit_error)?;

    Ok(Json(ArtifactSessionStatusResponse {
        session_id,
        received_bytes: byte_offset + body.len() as i64,
        highest_chunk: chunk_index,
        persisted_chunks: vec![chunk_index],
        status: "open".into(),
    }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactSessionCompleteRequest {
    protocol_version: i32,
    lease_token: String,
    fencing_token: i64,
    attempt_id: Uuid,
    #[serde(default)]
    artifact_sha256: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/complete",
    tag = "runner-protocol",
    request_body = ArtifactSessionCompleteRequest,
    params(("lease_id" = Uuid, Path), ("session_id" = Uuid, Path)),
    responses((status = 200, body = crate::platform::Artifact), (status = 400), (status = 401), (status = 409, description = "received bytes != declared size"), (status = 410))
)]
pub(crate) async fn complete_artifact_upload_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((lease_id, session_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ArtifactSessionCompleteRequest>,
) -> Result<Json<crate::platform::Artifact>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let (_, owner_clock) = lease_artifact_row(
        db,
        lease_id,
        runner.id,
        &token_hash,
        input.fencing_token,
        input.attempt_id,
    )
    .await?;

    let meta = sqlx::query_as::<_, (Uuid, String, String, i64, i64, String)>(
        "SELECT job_id, artifact_name, content_type, declared_size, received_bytes, status \
         FROM artifact_upload_sessions \
         WHERE id = $1 AND attempt_id = $2 AND runner_id = $3 AND lease_id = $4",
    )
    .bind(session_id)
    .bind(input.attempt_id)
    .bind(runner.id)
    .bind(lease_id)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;
    let Some((job_id, artifact_name, content_type, declared_size, received_bytes, status)) = meta
    else {
        return Err(ApiError::not_found());
    };
    if status == "completed" {
        // Idempotent completion: return the stored artifact.
        let stored = sqlx::query_as::<_, (Option<Uuid>,)>(
            "SELECT artifact_id FROM artifact_upload_sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_one(db)
        .await
        .map_err(ApiError::internal)?;
        if let (Some(artifact_id),) = stored {
            if let Ok(artifact) = sqlx::query_as::<_, crate::platform::Artifact>(
                "SELECT * FROM artifacts WHERE id = $1",
            )
            .bind(artifact_id)
            .fetch_one(db)
            .await
            {
                return Ok(Json(artifact));
            }
        }
        return Err(ApiError::conflict("session completed but artifact is gone"));
    }
    if status != "open" {
        return Err(ApiError::conflict("artifact session is not open"));
    }
    if received_bytes != declared_size {
        return Err(ApiError::conflict(
            "received bytes do not match the declared artifact size",
        ));
    }

    // Assemble chunks in offset order and reassemble the artifact body.
    let chunks = sqlx::query_as::<_, (i64, Vec<u8>)>(
        "SELECT byte_length, data \
         FROM (\
             SELECT c.byte_length, c.sha256, m.data \
             FROM artifact_upload_chunks c \
             JOIN LATERAL (\
                 SELECT b.data \
                 FROM artifact_chunk_blobs b \
                 WHERE b.session_id = c.session_id AND b.chunk_index = c.chunk_index\
             ) m ON true \
             WHERE c.session_id = $1 \
             ORDER BY c.byte_offset\
         ) t",
    )
    .bind(session_id)
    .fetch_all(db)
    .await
    .map_err(ApiError::internal)?;

    let mut body_bytes = Vec::with_capacity(declared_size as usize);
    for (_, data) in &chunks {
        body_bytes.extend_from_slice(data);
    }
    if body_bytes.len() as i64 != declared_size {
        return Err(ApiError::internal_with_message(
            "assembled artifact size mismatch",
        ));
    }
    if let Some(expected) = input.artifact_sha256.as_deref() {
        let mut digest = Sha256::new();
        digest.update(&body_bytes);
        let actual = format!("{:x}", digest.finalize());
        if !expected.eq_ignore_ascii_case(&actual) {
            return Err(ApiError::bad_request("assembled artifact sha256 mismatch"));
        }
    }

    let artifact = crate::platform::store_job_artifact_with_config(
        db,
        &state.config.artifacts,
        job_id,
        Some(input.attempt_id),
        &artifact_name,
        &content_type,
        body_bytes.into(),
        crate::platform::ArtifactPublication {
            clock: owner_clock,
            session: Some(session_id),
        },
    )
    .await?;

    Ok(Json(artifact))
}

#[utoipa::path(
    post,
    path = "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/abort",
    tag = "runner-protocol",
    // Keep the historical wire schema compatible while parsing the narrower abort DTO.
    request_body = ArtifactSessionCompleteRequest,
    params(("lease_id" = Uuid, Path), ("session_id" = Uuid, Path)),
    responses((status = 200, body = ArtifactSessionStatusResponse), (status = 401), (status = 404), (status = 410))
)]
pub(crate) async fn abort_artifact_upload_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((lease_id, session_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ArtifactSessionCompleteRequest>,
) -> Result<Json<ArtifactSessionStatusResponse>, ApiError> {
    validate_protocol_version(input.protocol_version)?;
    if input.fencing_token < 1 || input.lease_token.trim().is_empty() {
        return Err(ApiError::bad_request(
            "lease token and fencing token are required",
        ));
    }
    let db = pool(&state)?;
    let runner = authenticate_runner(db, &headers).await?;
    let token_hash = cicd_app::auth::hash_token(input.lease_token.trim());
    let (_, owner_clock) = lease_artifact_row(
        db,
        lease_id,
        runner.id,
        &token_hash,
        input.fencing_token,
        input.attempt_id,
    )
    .await?;
    let mut tx = db.begin().await.map_err(ApiError::internal)?;
    if let Some(clock) = owner_clock {
        clock.bind_commit_clock(&mut tx).await?;
    }
    let updated = sqlx::query(
        "UPDATE artifact_upload_sessions \
         SET status = 'aborted', updated_at = now() \
         WHERE id = $1 AND runner_id = $2 AND lease_id = $3 AND status = 'open'",
    )
    .bind(session_id)
    .bind(runner.id)
    .bind(lease_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found());
    }
    tx.commit()
        .await
        .map_err(crate::git_host::GitDeadline::commit_error)?;
    Ok(Json(ArtifactSessionStatusResponse {
        session_id,
        received_bytes: 0,
        highest_chunk: -1,
        persisted_chunks: vec![],
        status: "aborted".into(),
    }))
}

async fn lease_owner_clock(
    db: &PgPool,
    lease_id: Uuid,
    runner: Uuid,
    token_hash: &str,
    generation: i64,
) -> Result<Option<crate::git_host::GitDeadline>, ApiError> {
    let selected:Option<(Uuid,Uuid)>=sqlx::query_as("SELECT s.pipeline_id,l.attempt_id FROM job_leases l JOIN jobs j ON j.id=l.job_id JOIN stages s ON s.id=j.stage_id WHERE l.id=$1 AND l.runner_id=$2 AND l.lease_token_hash=$3 AND l.generation=$4 AND l.lease_status='active' AND l.lease_expires_at>clock_timestamp()")
        .bind(lease_id).bind(runner).bind(token_hash).bind(generation).fetch_optional(db).await.map_err(ApiError::internal)?;
    let Some((pipeline, attempt)) = selected else {
        // Preserve the legacy mutation's own invalid-lease status. Valid machine
        // leases still re-confirm their assignment even without human policy.
        if !crate::central_auth::application_policy_required()? {
            return Ok(None);
        }
        return Err(ApiError::gone("lease is no longer active"));
    };
    crate::pipeline_authority::confirm(
        &mut *db.acquire().await.map_err(ApiError::internal)?,
        pipeline,
        attempt,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_variable_capability_is_explicit_and_boolean() {
        for capabilities in [
            serde_json::json!({}),
            serde_json::json!({"pipelineVariables": false}),
            serde_json::json!({"pipelineVariables": true}),
        ] {
            assert!(validate_capabilities(&capabilities).is_ok());
        }
        for value in [
            serde_json::json!("true"),
            serde_json::json!(1),
            serde_json::Value::Null,
        ] {
            assert!(
                validate_capabilities(&serde_json::json!({"pipelineVariables": value})).is_err()
            );
        }
    }

    #[test]
    fn runner_tag_validation_matches_protocol_subset() {
        assert!(valid_tag("linux"));
        assert!(valid_tag("docker-1.amd64"));
        assert!(!valid_tag(""));
        assert!(!valid_tag("Docker"));
        assert!(!valid_tag("-docker"));
        assert!(!valid_tag("docker/linux"));
    }

    #[test]
    fn runner_poll_tags_are_normalized_and_scoped() {
        let runner = AuthenticatedRunner {
            id: Uuid::nil(),
            name: "runner-1".to_string(),
            tags: vec!["docker".to_string(), "linux".to_string()],
            status: "online".to_string(),
            draining: false,
            capabilities: serde_json::json!({}),
        };

        assert_eq!(
            poll_runner_tags(&runner, &[]).unwrap(),
            vec!["docker".to_string(), "linux".to_string()]
        );
        assert_eq!(
            poll_runner_tags(&runner, &[" linux ".to_string()]).unwrap(),
            vec!["linux".to_string()]
        );
        assert!(poll_runner_tags(&runner, &["prod".to_string()]).is_err());
    }

    #[test]
    fn runner_poll_wait_defaults_and_is_bounded() {
        let default_wait: RunnerPollRequest = serde_json::from_value(serde_json::json!({
            "protocolVersion": 1,
            "capacity": {"freeSlots": 1}
        }))
        .unwrap();
        assert_eq!(default_wait.wait_seconds, 0);
        assert!(validate_poll_request(&default_wait).is_ok());

        let max_wait: RunnerPollRequest = serde_json::from_value(serde_json::json!({
            "protocolVersion": 1,
            "capacity": {"freeSlots": 1},
            "waitSeconds": 30
        }))
        .unwrap();
        assert!(validate_poll_request(&max_wait).is_ok());

        let too_long: RunnerPollRequest = serde_json::from_value(serde_json::json!({
            "protocolVersion": 1,
            "capacity": {"freeSlots": 1},
            "waitSeconds": 31
        }))
        .unwrap();
        assert!(validate_poll_request(&too_long).is_err());
    }

    #[test]
    fn runner_executor_capabilities_are_validated_and_matched() {
        assert!(runner_supports_executor(&serde_json::json!({}), "shell"));
        assert!(runner_supports_executor(
            &serde_json::json!({"executorKinds": ["shell", "docker"]}),
            "shell"
        ));
        assert!(!runner_supports_executor(
            &serde_json::json!({"executorKinds": ["docker"]}),
            "shell"
        ));
        assert!(
            validate_capabilities(&serde_json::json!({
                "executorKinds": ["shell", "docker-24"],
                "os": "linux"
            }))
            .is_ok()
        );
        assert!(validate_capabilities(&serde_json::json!([])).is_err());
        assert!(
            validate_capabilities(&serde_json::json!({
                "executorKinds": "shell"
            }))
            .is_err()
        );
        assert!(
            validate_capabilities(&serde_json::json!({
                "executorKinds": ["Shell"]
            }))
            .is_err()
        );
    }

    #[test]
    fn runner_secret_names_are_normalized_and_required() {
        assert_eq!(
            normalize_secret_names(&[
                " DEPLOY_TOKEN ".to_string(),
                "DEPLOY_TOKEN".to_string(),
                "AWS_ACCESS_KEY_ID".to_string(),
            ])
            .unwrap(),
            vec!["AWS_ACCESS_KEY_ID".to_string(), "DEPLOY_TOKEN".to_string()]
        );
        assert!(normalize_secret_names(&[]).is_err());
        assert!(normalize_secret_names(&["deploy_token".to_string()]).is_err());
        assert!(normalize_secret_names(&vec!["A".to_string(); 65]).is_err());
    }

    #[test]
    fn runner_capabilities_default_to_empty_object() {
        let register: RunnerRegisterRequest = serde_json::from_value(serde_json::json!({
            "protocolVersion": 1,
            "registrationToken": "registration-token",
            "name": "runner-1",
            "tags": ["linux"]
        }))
        .unwrap();
        assert_eq!(register.capabilities, serde_json::json!({}));
        assert!(validate_capabilities(&register.capabilities).is_ok());

        let heartbeat: RunnerHeartbeatRequest = serde_json::from_value(serde_json::json!({
            "protocolVersion": 1,
            "status": "online",
            "capacity": {"totalSlots": 1, "busySlots": 0}
        }))
        .unwrap();
        assert!(heartbeat.tags.is_none());
        assert_eq!(heartbeat.capabilities, serde_json::json!({}));
        assert!(validate_capabilities(&heartbeat.capabilities).is_ok());
    }

    #[test]
    fn runner_outcomes_map_to_current_job_status_domain() {
        assert_eq!(terminal_status_for_outcome("success").unwrap(), "success");
        assert_eq!(terminal_status_for_outcome("failed").unwrap(), "failed");
        assert_eq!(terminal_status_for_outcome("timed_out").unwrap(), "failed");
        assert_eq!(terminal_status_for_outcome("lost").unwrap(), "failed");
        assert_eq!(terminal_status_for_outcome("canceled").unwrap(), "canceled");
        assert!(terminal_status_for_outcome("skipped").is_err());
    }

    #[test]
    fn runner_log_lines_are_prefixed_and_validated() {
        let line = RunnerLogLine {
            stream: " stderr ".to_string(),
            message: "warning\n".to_string(),
        };

        assert_eq!(format_runner_log_line(&line), "[stderr] warning");
        assert!(validate_log_lines(&[line]).is_ok());
        assert!(validate_log_lines(&[]).is_err());
        assert!(
            validate_log_lines(&[RunnerLogLine {
                stream: "debug".to_string(),
                message: "x".to_string(),
            }])
            .is_err()
        );
        assert!(
            validate_log_lines(&[RunnerLogLine {
                stream: "stdout".to_string(),
                message: "first\nsecond".to_string(),
            }])
            .is_err()
        );
    }
}
