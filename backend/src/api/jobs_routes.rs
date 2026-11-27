//! Jobs/attempts/logs pipeline-execution vertical (ADR-0012).

use super::dto::Job;
use super::{ApiError, ApiResult, AppState, pool};
use crate::store::{active_or_latest_attempt_id, append_job_log};
use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Utc};
use cicd_domain::JobStatus;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn attempt_lookup_error(error: sqlx::Error) -> ApiError {
    match error {
        sqlx::Error::RowNotFound => ApiError::not_found(),
        other => ApiError::internal(other),
    }
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/status", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=Job), (status=404), (status=409, description="transition or execution custody conflict")))]
pub(crate) async fn change_job_status(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Json(input): Json<ChangeStatus>,
) -> ApiResult<Job> {
    let pool = pool(&state)?;
    // The same reservation -> pipeline order as retry/cancel. Metadata does
    // not authorize declaring an accepted physical execution complete.
    let running = match &state.running_jobs {
        Some(jobs) => Some(jobs.lock().await),
        None => None,
    };
    if running
        .as_ref()
        .is_some_and(|jobs| jobs.contains_key(&job_id))
    {
        return Err(ApiError::conflict(
            "embedded execution has not released its reservation",
        ));
    }
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let pipeline: Uuid = sqlx::query_scalar(
        "SELECT s.pipeline_id FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE j.id=$1",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    let parent: String = sqlx::query_scalar("SELECT status FROM pipelines WHERE id=$1 FOR UPDATE")
        .bind(pipeline)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    if !matches!(parent.as_str(), "queued" | "running") {
        return Err(ApiError::conflict(
            "pipeline is terminal; use its retry command",
        ));
    }
    ensure_manual_job_idle(&mut tx, job_id).await?;
    // Queue claims take q before updating j. Freeze publication of a new
    // lease, then recheck: a claim may have committed while this lock waited.
    sqlx::query("SELECT id FROM job_queue WHERE job_id=$1 ORDER BY id FOR UPDATE")
        .bind(job_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    ensure_manual_job_idle(&mut tx, job_id).await?;
    let job = sqlx::query_as::<_, Job>("SELECT id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(job_id).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    JobStatus::try_from(job.status.as_str())
        .map_err(ApiError::bad_request)?
        .transition_to(input.status)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let attempt = crate::store::open_attempt_id_on(&mut tx, job_id, "manual_status")
        .await
        .map_err(attempt_lookup_error)?;
    let terminal = matches!(
        input.status,
        JobStatus::Success | JobStatus::Failed | JobStatus::Canceled
    );
    sqlx::query("UPDATE execution_attempts SET status=$2, started_at=CASE WHEN $2='running' THEN COALESCE(started_at,now()) ELSE started_at END, finished_at=CASE WHEN $3 THEN now() ELSE finished_at END WHERE id=$1")
        .bind(attempt).bind(input.status.as_str()).bind(terminal).execute(&mut *tx).await.map_err(ApiError::internal)?;
    let updated = sqlx::query_as::<_, Job>("UPDATE jobs SET status = $2, started_at = CASE WHEN $2 = 'running' THEN COALESCE(started_at,now()) ELSE started_at END, finished_at = CASE WHEN $3 THEN now() ELSE finished_at END WHERE id = $1 RETURNING id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at")
        .bind(job_id).bind(input.status.as_str()).bind(terminal).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    if terminal {
        crate::store::close_job_queue_for_attempt_tx(&mut tx, attempt, input.status.as_str())
            .await
            .map_err(ApiError::internal)?;
    }
    refresh_statuses_tx(&mut tx, updated.stage_id).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(Json(updated))
}

async fn ensure_manual_job_idle(connection: &mut PgConnection, job: Uuid) -> Result<(), ApiError> {
    let unconfirmed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM job_leases WHERE job_id=$1 AND (lease_status='active' OR (runner_id IS NOT NULL AND acknowledged_at IS NOT NULL AND completion_received_at IS NULL) OR (runner_id IS NULL AND lease_status IN ('canceled','expired') AND completion_received_at IS NULL)))")
        .bind(job).fetch_one(&mut *connection).await.map_err(ApiError::internal)?;
    if unconfirmed {
        return Err(ApiError::conflict(
            "execution termination is not confirmed; use execution controls",
        ));
    }
    let embedded: Vec<Uuid> = sqlx::query_scalar(
        "SELECT attempt_id FROM job_leases WHERE job_id=$1 AND runner_id IS NULL",
    )
    .bind(job)
    .fetch_all(&mut *connection)
    .await
    .map_err(ApiError::internal)?;
    for attempt in embedded {
        if crate::execution::kubernetes::retry_unconfirmed(
            std::path::Path::new("/workspaces"),
            attempt,
        )
        .map_err(|_| ApiError::conflict("Kubernetes custody unavailable"))?
            || crate::runner_docker::retry_unconfirmed(job, attempt)
                .await
                .map_err(|_| ApiError::conflict("embedded custody unavailable"))?
        {
            return Err(ApiError::conflict("execution recovery is unconfirmed"));
        }
    }
    Ok(())
}

#[utoipa::path(post, path="/api/v1/pipelines/{pipeline_id}/cancel", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200, body=CanceledPipelineResult), (status=404), (status=409)))]
pub(crate) async fn cancel_pipeline(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
) -> ApiResult<CanceledPipelineResult> {
    let pool = pool(&state)?;
    let pipeline = sqlx::query_scalar::<_, String>("SELECT status FROM pipelines WHERE id = $1")
        .bind(pipeline_id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if pipeline != "queued" && pipeline != "running" {
        return Err(ApiError::conflict("pipeline is not active"));
    }
    let job_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT j.id FROM jobs j JOIN stages s ON s.id = j.stage_id WHERE s.pipeline_id = $1",
    )
    .bind(pipeline_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::internal)?;
    // Serialize cancellation with the final pre-spawn check; keep the job
    // reserved until its worker has completed cleanup, including preparation.
    let guard = match state.running_jobs.as_ref() {
        Some(running) => Some(running.lock().await),
        None => None,
    };
    sqlx::query("UPDATE pipelines SET status = 'canceled', finished_at = now() WHERE id = $1")
        .bind(pipeline_id)
        .execute(pool)
        .await
        .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE jobs SET status = 'canceled', finished_at = now() \
         WHERE status IN ('queued','running') AND stage_id IN \
         (SELECT id FROM stages WHERE pipeline_id = $1)",
    )
    .bind(pipeline_id)
    .execute(pool)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE execution_attempts \
         SET status = 'canceled', \
             finished_at = COALESCE(finished_at, now()), \
             error_tail = COALESCE(error_tail, 'pipeline canceled') \
         WHERE status IN ('queued','running') \
           AND job_id IN ( \
             SELECT j.id FROM jobs j \
             JOIN stages s ON s.id = j.stage_id \
             WHERE s.pipeline_id = $1 \
           )",
    )
    .bind(pipeline_id)
    .execute(pool)
    .await
    .map_err(ApiError::internal)?;
    crate::runner::cancel_active_leases_for_pipeline(pool, pipeline_id, "pipeline canceled")
        .await
        .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE stages SET status = 'canceled' \
         WHERE status IN ('queued','running') AND pipeline_id = $1",
    )
    .bind(pipeline_id)
    .execute(pool)
    .await
    .map_err(ApiError::internal)?;
    if let Some(guard) = guard.as_ref() {
        for job_id in job_ids {
            if let Some(pid) = guard.get(&job_id).copied().filter(|pid| *pid != 0) {
                kill_running_job(job_id, pid).await;
            }
        }
    }
    Ok(Json(CanceledPipelineResult {
        canceled: pipeline_id,
    }))
}

/// Kill a running job process: try Docker container stop by name, then
/// SIGTERM and SIGKILL the child PID as fallback.
pub(crate) async fn kill_running_job(job_id: Uuid, pid: u32) {
    // Kubernetes workers observe cancellation in the durable ledger. Never signal a fake PID.
    if pid == u32::MAX {
        return;
    }
    let _ = tokio::time::timeout(
        Duration::from_secs(15),
        crate::runner_docker::stop_job(job_id),
    )
    .await;
    let _ = tokio::process::Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let _ = tokio::process::Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .await;
}

#[utoipa::path(post, path="/api/v1/pipelines/{pipeline_id}/retry", tag="pipelines", params(("pipeline_id"=Uuid, Path)), responses((status=200, body=RetriedPipelineResult), (status=404), (status=409)))]
pub(crate) async fn retry_pipeline(
    State(state): State<Arc<AppState>>,
    Path(pipeline_id): Path<Uuid>,
) -> ApiResult<RetriedPipelineResult> {
    let pool = pool(&state)?;
    // Match cancellation's lock order and retain the reservation fence until
    // publication commits. A terminal DB status alone does not prove exit.
    let running = match state.running_jobs.as_ref() {
        Some(running) => Some(running.lock().await),
        None => None,
    };
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let status =
        sqlx::query_scalar::<_, String>("SELECT status FROM pipelines WHERE id = $1 FOR UPDATE")
            .bind(pipeline_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
    if status != "failed" && status != "canceled" {
        return Err(ApiError::conflict(
            "only failed or canceled pipelines can be retried",
        ));
    }
    let jobs = sqlx::query_as::<_, (Uuid, String)>("SELECT j.id,j.status FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1 ORDER BY j.id FOR UPDATE OF j")
        .bind(pipeline_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    if jobs.iter().any(|(id, status)| {
        matches!(status.as_str(), "failed" | "canceled")
            && running.as_ref().is_some_and(|jobs| jobs.contains_key(id))
    }) {
        return Err(ApiError::conflict(
            "previous embedded execution has not released its reservation",
        ));
    }
    let _ = crate::pipeline_authority::retry_origin(&mut tx, pipeline_id).await?;
    let admission_active = crate::central_auth::application_policy_required()?;
    if admission_active {
        sqlx::query("UPDATE job_queue q SET state='canceled',completed_at=clock_timestamp(),updated_at=clock_timestamp() FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE q.job_id=j.id AND s.pipeline_id=$1 AND j.status='queued' AND q.state='queued'").bind(pipeline_id).execute(&mut *tx).await.map_err(ApiError::internal)?;
        sqlx::query("UPDATE execution_attempts a SET status='canceled',finished_at=clock_timestamp() FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE a.job_id=j.id AND s.pipeline_id=$1 AND j.status='queued' AND a.status='queued'").bind(pipeline_id).execute(&mut *tx).await.map_err(ApiError::internal)?;
    }
    close_retry_leases(
        &mut tx,
        pipeline_id,
        None,
        "pipeline retry superseded canceled lease",
    )
    .await?;
    let attempts = sqlx::query_as::<_, (Uuid, Uuid)>(
        "WITH retry_jobs AS ( \
             SELECT j.id \
             FROM jobs j JOIN stages s ON s.id = j.stage_id \
             WHERE s.pipeline_id = $1 AND (j.status IN ('failed','canceled') OR ($2::boolean AND j.status='queued')) \
         ), nexts AS ( \
             SELECT r.id AS job_id, COALESCE(MAX(a.attempt_no), 0) + 1 AS attempt_no \
             FROM retry_jobs r LEFT JOIN execution_attempts a ON a.job_id = r.id \
             GROUP BY r.id \
         ) \
         INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         SELECT gen_random_uuid(), job_id, attempt_no, 'queued', 'pipeline_retry' FROM nexts RETURNING job_id,id",
    )
    .bind(pipeline_id)
    .bind(admission_active)
    .fetch_all(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE jobs SET status = 'queued', started_at = NULL, finished_at = NULL WHERE status IN ('failed','canceled') AND stage_id IN (SELECT id FROM stages WHERE pipeline_id = $1)",
    )
    .bind(pipeline_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE stages SET status = 'queued' WHERE status IN ('failed','canceled') AND pipeline_id = $1",
    )
    .bind(pipeline_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE pipelines SET status = 'queued', started_at = NULL, finished_at = NULL WHERE id = $1",
    )
    .bind(pipeline_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    for (job, attempt) in attempts {
        crate::pipeline_authority::record_retry(&mut tx, pipeline_id, attempt).await?;
        crate::store::enqueue_job_attempt_tx(&mut tx, job, attempt)
            .await
            .map_err(ApiError::internal)?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(Json(RetriedPipelineResult {
        retried: pipeline_id,
    }))
}

async fn close_retry_leases(
    connection: &mut PgConnection,
    pipeline: Uuid,
    job: Option<Uuid>,
    reason: &str,
) -> Result<(), ApiError> {
    let unconfirmed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM job_leases l JOIN jobs j ON j.id=l.job_id JOIN stages s ON s.id=j.stage_id \
         WHERE s.pipeline_id=$1 AND ($2::uuid IS NULL OR l.job_id=$2) \
         AND l.runner_id IS NOT NULL AND l.lease_token_hash IS NOT NULL \
         AND (l.lease_status='active' OR (l.acknowledged_at IS NOT NULL AND l.completion_received_at IS NULL)))",
    )
    .bind(pipeline)
    .bind(job)
    .fetch_one(&mut *connection)
    .await
    .map_err(ApiError::internal)?;
    if unconfirmed {
        return Err(ApiError::conflict(
            "previous external runner termination is unconfirmed",
        ));
    }
    let embedded = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT l.job_id,l.attempt_id FROM job_leases l JOIN jobs j ON j.id=l.job_id \
         JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1 \
         AND ($2::uuid IS NULL OR l.job_id=$2) AND j.status IN ('failed','canceled') \
         AND NOT (l.runner_id IS NOT NULL AND l.lease_token_hash IS NOT NULL)",
    )
    .bind(pipeline)
    .bind(job)
    .fetch_all(&mut *connection)
    .await
    .map_err(ApiError::internal)?;
    for (job, attempt) in embedded {
        if crate::execution::kubernetes::retry_unconfirmed(
            std::path::Path::new("/workspaces"),
            attempt,
        )
        .map_err(|_| ApiError::conflict("Kubernetes custody unavailable"))?
        {
            return Err(ApiError::conflict(
                "previous Kubernetes execution has not completed recovery",
            ));
        }
        let pending = crate::runner_docker::retry_unconfirmed(job, attempt)
            .await
            .map_err(|error| {
                tracing::warn!(%job, %attempt, %error, "embedded retry recovery evidence unavailable");
                ApiError::conflict("previous embedded execution recovery confirmation is unavailable")
            })?;
        if pending {
            return Err(ApiError::conflict(
                "previous embedded execution has not completed recovery",
            ));
        }
    }
    sqlx::query(
        "UPDATE job_leases l SET lease_status='canceled',completed_at=COALESCE(l.completed_at,now()), \
         terminal_status='canceled',error_tail=COALESCE(l.error_tail,$3) \
         FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE l.job_id=j.id AND s.pipeline_id=$1 \
         AND ($2::uuid IS NULL OR l.job_id=$2) AND j.status IN ('failed','canceled') AND l.lease_status='active'",
    )
    .bind(pipeline)
    .bind(job)
    .bind(reason)
    .execute(&mut *connection)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE job_queue q SET state='canceled',completed_at=COALESCE(q.completed_at,now()),updated_at=now() \
         FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE q.job_id=j.id AND s.pipeline_id=$1 \
         AND ($2::uuid IS NULL OR q.job_id=$2) AND j.status IN ('failed','canceled') AND q.state IN ('queued','leased')",
    )
    .bind(pipeline)
    .bind(job)
    .execute(&mut *connection)
    .await
    .map_err(ApiError::internal)?;
    Ok(())
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/retry", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=Job), (status=404), (status=409)))]
pub(crate) async fn retry_job(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<Job> {
    let pool = pool(&state)?;
    // The embedded worker keeps this reservation through stop and cleanup,
    // including preparation (PID zero) and uncertain process termination.
    let running = match state.running_jobs.as_ref() {
        Some(running) => Some(running.lock().await),
        None => None,
    };
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let pipeline = sqlx::query_scalar::<_, Uuid>(
        "SELECT s.pipeline_id FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE j.id=$1",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    sqlx::query("SELECT id FROM pipelines WHERE id=$1 FOR UPDATE")
        .bind(pipeline)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let job = sqlx::query_as::<_, Job>("SELECT id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(job_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if job.status != "failed" && job.status != "canceled" {
        return Err(ApiError::conflict(
            "only failed or canceled jobs can be retried",
        ));
    }
    if running
        .as_ref()
        .is_some_and(|jobs| jobs.contains_key(&job_id))
    {
        return Err(ApiError::conflict(
            "previous embedded execution has not released its reservation",
        ));
    }
    let _ = crate::pipeline_authority::retry_origin(&mut tx, pipeline).await?;
    close_retry_leases(
        &mut tx,
        pipeline,
        Some(job_id),
        "job retry superseded canceled lease",
    )
    .await?;
    let attempt_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         SELECT $2, $1, COALESCE(MAX(attempt_no), 0) + 1, 'queued', 'job_retry' \
         FROM execution_attempts WHERE job_id = $1",
    )
    .bind(job_id)
    .bind(attempt_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    let updated = sqlx::query_as::<_, Job>("UPDATE jobs SET status = 'queued', started_at = NULL, finished_at = NULL WHERE id = $1 RETURNING id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at")
        .bind(job_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    sqlx::query(
        "UPDATE stages SET status = 'queued' WHERE id = $1 AND status IN ('failed','canceled')",
    )
    .bind(job.stage_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    sqlx::query("UPDATE pipelines SET status = 'running', finished_at = NULL WHERE id = (SELECT pipeline_id FROM stages WHERE id = $1) AND status IN ('failed','canceled')")
        .bind(job.stage_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    crate::pipeline_authority::record_retry(&mut tx, pipeline, attempt_id).await?;
    crate::store::enqueue_job_attempt_tx(&mut tx, job_id, attempt_id)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(Json(updated))
}

pub(crate) async fn refresh_statuses(pool: &PgPool, stage_id: Uuid) -> Result<(), ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query(
        "SELECT id FROM pipelines WHERE id=(SELECT pipeline_id FROM stages WHERE id=$1) FOR UPDATE",
    )
    .bind(stage_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    refresh_statuses_tx(&mut tx, stage_id).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(())
}

async fn refresh_statuses_tx(
    connection: &mut PgConnection,
    stage_id: Uuid,
) -> Result<(), ApiError> {
    let stage_status: String = sqlx::query_scalar("SELECT CASE WHEN bool_or(status = 'failed' AND NOT allow_failure) THEN 'failed' WHEN bool_and(status = 'success' OR (status = 'failed' AND allow_failure)) THEN 'success' WHEN bool_or(status = 'running') THEN 'running' WHEN bool_or(status = 'canceled') THEN 'canceled' ELSE 'queued' END FROM jobs WHERE stage_id = $1").bind(stage_id).fetch_one(&mut *connection).await.map_err(ApiError::internal)?;
    let pipeline_id: Uuid =
        sqlx::query_scalar("UPDATE stages SET status = $2 WHERE id = $1 RETURNING pipeline_id")
            .bind(stage_id)
            .bind(stage_status)
            .fetch_one(&mut *connection)
            .await
            .map_err(ApiError::internal)?;
    let pipeline_status: String = sqlx::query_scalar("SELECT CASE WHEN bool_or(status = 'failed') THEN 'failed' WHEN bool_and(status = 'success') THEN 'success' WHEN bool_or(status = 'running') THEN 'running' WHEN bool_or(status = 'canceled') THEN 'canceled' ELSE 'queued' END FROM stages WHERE pipeline_id = $1").bind(pipeline_id).fetch_one(&mut *connection).await.map_err(ApiError::internal)?;
    let previous: Option<String> = sqlx::query_scalar("SELECT status FROM pipelines WHERE id = $1")
        .bind(pipeline_id)
        .fetch_optional(&mut *connection)
        .await
        .map_err(ApiError::internal)?;
    let pipeline_status = previous
        .as_ref()
        .filter(|status| matches!(status.as_str(), "success" | "failed" | "canceled"))
        .cloned()
        .unwrap_or(pipeline_status);
    sqlx::query("UPDATE pipelines SET status = $2, started_at = CASE WHEN $2 = 'running' THEN COALESCE(started_at, now()) ELSE started_at END, finished_at = CASE WHEN $2 IN ('success','failed','canceled') THEN COALESCE(finished_at,now()) ELSE finished_at END WHERE id = $1").bind(pipeline_id).bind(&pipeline_status).execute(&mut *connection).await.map_err(ApiError::internal)?;
    // Emit a domain event exactly once, on the terminal transition, so
    // outbox webhook fan-out fires (ADR-0006).
    if matches!(pipeline_status.as_str(), "success" | "failed" | "canceled")
        && previous.as_deref() != Some(pipeline_status.as_str())
    {
        let project_id: Option<Uuid> =
            sqlx::query_scalar("SELECT project_id FROM pipelines WHERE id = $1")
                .bind(pipeline_id)
                .fetch_optional(&mut *connection)
                .await
                .map_err(ApiError::internal)?;
        if let Some(project_id) = project_id {
            crate::outbox::emit_pipeline_event_tx(
                connection,
                project_id,
                pipeline_id,
                &format!("pipeline.{pipeline_status}"),
                &pipeline_status,
            )
            .await
            .map_err(ApiError::internal)?;
        }
    }
    Ok(())
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/start", tag="jobs", params(("job_id"=Uuid, Path)), responses((status=200, body=ManualJobStartResult), (status=404), (status=409, description="job is not a waiting manual job")))]
/// Starts a command job declared with `manual: true` in the current Forge recipe.
pub(crate) async fn start_manual_job(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
) -> ApiResult<ManualJobStartResult> {
    if crate::central_auth::application_policy_required()? {
        return start_manual_job_admitted(&state, job_id).await;
    }
    let pool = pool(&state)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let pipeline: Uuid = sqlx::query_scalar(
        "SELECT s.pipeline_id FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE j.id=$1",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    let parent: String = sqlx::query_scalar("SELECT status FROM pipelines WHERE id=$1 FOR UPDATE")
        .bind(pipeline)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    if !matches!(parent.as_str(), "queued" | "running") {
        return Err(ApiError::conflict("pipeline is not active"));
    }
    // Use the same queue-before-job order as status changes and queue claims.
    sqlx::query("SELECT id FROM job_queue WHERE job_id=$1 ORDER BY id FOR UPDATE")
        .bind(job_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let manual_job: Option<(bool, String)> =
        sqlx::query_as("SELECT manual,status FROM jobs WHERE id=$1 FOR UPDATE")
            .bind(job_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
    match manual_job {
        Some((true, status)) if status == "queued" => {}
        Some((true, _)) => return Err(ApiError::conflict("manual job is not waiting")),
        Some((false, _)) => return Err(ApiError::conflict("job is not manual")),
        None => return Err(ApiError::not_found()),
    }
    let _ = crate::pipeline_authority::retry_origin(&mut tx, pipeline).await?;
    let attempt: Uuid = sqlx::query_scalar(
        "SELECT id FROM execution_attempts WHERE job_id=$1 AND status='queued' ORDER BY attempt_no DESC LIMIT 1 FOR UPDATE",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(|| ApiError::conflict("manual job has no queued attempt"))?;
    sqlx::query("UPDATE jobs SET manual=false WHERE id=$1")
        .bind(job_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    if crate::store::enqueue_job_attempt_tx(&mut tx, job_id, attempt)
        .await
        .map_err(ApiError::internal)?
        != 1
    {
        return Err(ApiError::conflict("manual job dispatch was not confirmed"));
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    crate::metrics::PIPELINES_CREATED_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(Json(ManualJobStartResult { started: true }))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/logs/stream", tag="jobs", params(("job_id"=Uuid, Path), ("after"=Option<i32>, Query)), responses((status=200, description="text/event-stream of job log lines")))]
/// SSE live log stream: emits existing lines, then polls for new ones.
pub(crate) async fn job_log_stream(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    axum::extract::Query(params): axum::extract::Query<StreamParams>,
) -> Result<
    axum::response::Sse<
        impl futures_util::Stream<Item = Result<axum::response::sse::Event, std::io::Error>>,
    >,
    ApiError,
> {
    let pool = pool(&state)?;
    let attempt_id = active_or_latest_attempt_id(pool, job_id)
        .await
        .map_err(attempt_lookup_error)?;
    Ok(axum::response::Sse::new(job_log_events(
        pool.clone(),
        job_id,
        attempt_id,
        params.after.unwrap_or(-1),
    )))
}

// The response owns this state: dropping a disconnected or canceled response
// drops its query/sleep too. At most one bounded page is retained for slow readers.
fn job_log_events(
    pool: PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    after: i32,
) -> impl futures_util::Stream<Item = Result<axum::response::sse::Event, std::io::Error>> {
    struct Cursor {
        pool: PgPool,
        job: Uuid,
        attempt: Uuid,
        after: i32,
        rows: std::collections::VecDeque<(i32, String)>,
        terminal: Option<String>,
        finished: bool,
    }
    fn failure(error: sqlx::Error) -> std::io::Error {
        tracing::warn!(%error, "job log stream query failed");
        std::io::Error::other("job log stream unavailable")
    }
    let state = Cursor {
        pool,
        job: job_id,
        attempt: attempt_id,
        after,
        rows: Default::default(),
        terminal: None,
        finished: false,
    };
    futures_util::stream::try_unfold(state, |mut cursor| async move {
        loop {
            if cursor.finished {
                return Ok(None);
            }
            if let Some((sequence, message)) = cursor.rows.pop_front() {
                cursor.after = sequence;
                return Ok(Some((
                    axum::response::sse::Event::default()
                        .id(sequence.to_string())
                        .data(message),
                    cursor,
                )));
            }
            cursor.rows = sqlx::query_as::<_, (i32, String)>(
                "SELECT sequence, message FROM job_logs WHERE job_id = $1 AND attempt_id = $2 AND sequence > $3 ORDER BY sequence LIMIT 200")
                .bind(cursor.job).bind(cursor.attempt).bind(cursor.after)
                .fetch_all(&cursor.pool).await.map_err(failure)?.into();
            if !cursor.rows.is_empty() {
                continue;
            }
            if let Some(status) = cursor.terminal.take() {
                cursor.finished = true;
                return Ok(Some((
                    axum::response::sse::Event::default()
                        .event("done")
                        .data(status),
                    cursor,
                )));
            }
            let status: String = sqlx::query_scalar(
                "SELECT status FROM execution_attempts WHERE id = $1 AND job_id = $2",
            )
            .bind(cursor.attempt)
            .bind(cursor.job)
            .fetch_one(&cursor.pool)
            .await
            .map_err(failure)?;
            if matches!(status.as_str(), "success" | "failed" | "canceled") {
                // Observe the terminal commit before a final read: the tail may
                // have committed between the empty page and the status query.
                cursor.terminal = Some(status);
                continue;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/attempts", tag="jobs", params(("job_id"=Uuid, Path), crate::platform::ResourceListParams), responses((status=200, body=JobAttemptPage), (status=400), (status=404)))]
pub(crate) async fn list_job_attempts(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    axum::extract::Query(page): axum::extract::Query<crate::platform::ResourceListParams>,
) -> ApiResult<JobAttemptPage> {
    let (limit, offset, search) = page.bounds()?;
    let search = search.trim_start_matches('#').trim();
    let pool = pool(&state)?;
    let job_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM jobs WHERE id = $1)")
        .bind(job_id)
        .fetch_one(pool)
        .await
        .map_err(ApiError::internal)?;
    if !job_exists {
        return Err(ApiError::not_found());
    }
    let _ = active_or_latest_attempt_id(pool, job_id)
        .await
        .map_err(attempt_lookup_error)?;
    let mut tx = crate::workspace_spaces::view_snapshot(pool).await?;
    let fields = "id, job_id, attempt_no, status, trigger, exit_code, error_tail, \
                  created_at, started_at, finished_at";
    let scope = "FROM execution_attempts WHERE job_id=$1 AND strpos(attempt_no::text,$2)>0";
    let total = sqlx::query_scalar(&format!("SELECT count(*) {scope}"))
        .bind(job_id)
        .bind(search)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let items = sqlx::query_as::<_, JobAttempt>(&format!(
        "SELECT {fields} {scope} ORDER BY attempt_no DESC LIMIT $3 OFFSET $4",
    ))
    .bind(job_id)
    .bind(search)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    let latest = sqlx::query_as::<_, JobAttempt>(&format!(
        "SELECT {fields} FROM execution_attempts WHERE job_id=$1 ORDER BY attempt_no DESC LIMIT 1",
    ))
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    let latest_diagnostic = sqlx::query_scalar(
        "SELECT error_tail FROM execution_attempts \
         WHERE job_id=$1 AND error_tail<>'' ORDER BY attempt_no DESC LIMIT 1",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(JobAttemptPage {
        items,
        total,
        latest,
        latest_diagnostic,
    }))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page", tag="jobs", params(("job_id"=Uuid, Path), ("attempt_id"=Uuid, Path), LogPageParams), responses((status=200, body=JobLogPage), (status=400), (status=404)))]
/// Bounded page of logs for a concrete attempt.
pub(crate) async fn list_attempt_logs_page(
    State(state): State<Arc<AppState>>,
    Path((job_id, attempt_id)): Path<(Uuid, Uuid)>,
    axum::extract::Query(params): axum::extract::Query<LogPageParams>,
) -> ApiResult<JobLogPage> {
    let db = pool(&state)?;
    ensure_attempt_belongs_to_job(db, job_id, attempt_id).await?;
    Ok(Json(log_page(db, job_id, attempt_id, params).await?))
}

#[utoipa::path(get, path="/api/v1/jobs/{job_id}/logs/page", tag="jobs", params(("job_id"=Uuid, Path), LogPageParams), responses((status=200, body=JobLogPage), (status=400), (status=404)))]
/// Bounded page of logs for the active or latest attempt.
pub(crate) async fn list_logs_page(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    axum::extract::Query(params): axum::extract::Query<LogPageParams>,
) -> ApiResult<JobLogPage> {
    let db = pool(&state)?;
    let attempt_id = active_or_latest_attempt_id(db, job_id)
        .await
        .map_err(attempt_lookup_error)?;
    Ok(Json(log_page(db, job_id, attempt_id, params).await?))
}

#[utoipa::path(post, path="/api/v1/jobs/{job_id}/logs", tag="jobs", request_body=AppendLog, params(("job_id"=Uuid, Path)), responses((status=200, body=JobLog), (status=413, description="log append body exceeds 1 MiB")))]
pub(crate) async fn append_log(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<Uuid>,
    Json(input): Json<AppendLog>,
) -> ApiResult<JobLog> {
    if input.message.trim().is_empty() {
        return Err(ApiError::bad_request("message is required"));
    }
    let pool = pool(&state)?;
    let attempt_id = active_or_latest_attempt_id(pool, job_id)
        .await
        .map_err(attempt_lookup_error)?;
    let record = append_job_log(pool, job_id, attempt_id, input.message.trim())
        .await
        .map_err(ApiError::internal)?;
    let log = JobLog {
        id: record.id,
        job_id: record.job_id,
        attempt_id: record.attempt_id,
        sequence: record.sequence,
        message: record.message,
        created_at: record.created_at,
    };
    Ok(Json(log))
}

async fn ensure_attempt_belongs_to_job(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
) -> Result<(), ApiError> {
    let attempt_belongs_to_job: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM execution_attempts WHERE id = $1 AND job_id = $2)",
    )
    .bind(attempt_id)
    .bind(job_id)
    .fetch_one(pool)
    .await
    .map_err(ApiError::internal)?;
    if attempt_belongs_to_job {
        Ok(())
    } else {
        Err(ApiError::not_found())
    }
}

async fn log_page(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    params: LogPageParams,
) -> Result<JobLogPage, ApiError> {
    let limit = params.bounded_limit()?;
    let fetch_limit = limit + 1;
    let search_pattern = params.search_pattern()?;
    let pattern_ref = search_pattern.as_deref();
    let mut tx = crate::workspace_spaces::view_snapshot(pool).await?;

    let (items, total, has_more_before): (Vec<JobLog>, i64, bool) =
        if let Some(before) = params.before_sequence()? {
            // Tail window: newest rows strictly below `before`, ascending.
            let rows = sqlx::query_as::<_, JobLog>(
                "SELECT id, job_id, attempt_id, sequence, message, created_at \
                 FROM job_logs \
                 WHERE job_id = $1 AND attempt_id = $2 AND sequence < $3 \
                   AND ($4::TEXT IS NULL OR message ILIKE $4 ESCAPE '\\') \
                 ORDER BY sequence DESC LIMIT $5",
            )
            .bind(job_id)
            .bind(attempt_id)
            .bind(before)
            .bind(pattern_ref)
            .bind(fetch_limit)
            .fetch_all(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
            let (total,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM job_logs \
                 WHERE job_id = $1 AND attempt_id = $2 AND sequence < $3 \
                   AND ($4::TEXT IS NULL OR message ILIKE $4 ESCAPE '\\')",
            )
            .bind(job_id)
            .bind(attempt_id)
            .bind(before)
            .bind(pattern_ref)
            .fetch_one(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
            let has_more = rows.len() as i64 > limit;
            let mut rows = rows;
            rows.truncate(limit as usize);
            rows.reverse();
            (rows, total, has_more)
        } else {
            let after = params.after_sequence()?;
            let rows = sqlx::query_as::<_, JobLog>(
                "SELECT id, job_id, attempt_id, sequence, message, created_at \
                 FROM job_logs \
                 WHERE job_id = $1 AND attempt_id = $2 AND sequence > $3 \
                   AND ($4::TEXT IS NULL OR message ILIKE $4 ESCAPE '\\') \
                 ORDER BY sequence LIMIT $5",
            )
            .bind(job_id)
            .bind(attempt_id)
            .bind(after)
            .bind(pattern_ref)
            .bind(fetch_limit)
            .fetch_all(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
            let (total,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM job_logs \
                 WHERE job_id = $1 AND attempt_id = $2 AND sequence > $3 \
                   AND ($4::TEXT IS NULL OR message ILIKE $4 ESCAPE '\\')",
            )
            .bind(job_id)
            .bind(attempt_id)
            .bind(after)
            .bind(pattern_ref)
            .fetch_one(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
            let mut rows = rows;
            rows.truncate(limit as usize);
            (rows, total, false)
        };

    tx.commit().await.map_err(ApiError::internal)?;
    let next_after = if has_more_before {
        items.first().map(|log| log.sequence)
    } else {
        items
            .last()
            .map(|log| log.sequence)
            .filter(|_| total > items.len() as i64)
    };
    Ok(JobLogPage {
        items,
        next_after,
        total,
        has_more_before,
    })
}

fn like_contains_pattern(value: &str) -> String {
    let mut pattern = String::with_capacity(value.len() + 2);
    pattern.push('%');
    for ch in value.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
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

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub(crate) struct JobAttempt {
    id: Uuid,
    job_id: Uuid,
    attempt_no: i32,
    status: String,
    trigger: String,
    exit_code: Option<i32>,
    error_tail: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct JobAttemptPage {
    items: Vec<JobAttempt>,
    total: i64,
    latest: Option<JobAttempt>,
    latest_diagnostic: Option<String>,
}

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub(crate) struct JobLog {
    id: i64,
    job_id: Uuid,
    attempt_id: Uuid,
    sequence: i32,
    message: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct JobLogPage {
    items: Vec<JobLog>,
    next_after: Option<i32>,
    /// Total matching rows for the current filter (K4.2 windowing).
    pub(crate) total: i64,
    /// True when a `before` window has older rows beyond this page.
    pub(crate) has_more_before: bool,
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

impl LogPageParams {
    fn before_sequence(&self) -> Result<Option<i32>, ApiError> {
        match self.before {
            None => Ok(None),
            Some(before) => {
                if before <= 0 {
                    return Err(ApiError::bad_request("before must be greater than 0"));
                }
                Ok(Some(before))
            }
        }
    }

    fn after_sequence(&self) -> Result<i32, ApiError> {
        let after = self.after.unwrap_or(0);
        if after < 0 {
            return Err(ApiError::bad_request(
                "after must be greater than or equal to 0",
            ));
        }
        Ok(after)
    }

    fn bounded_limit(&self) -> Result<i64, ApiError> {
        let limit = self.limit.unwrap_or(200);
        if !(1..=200).contains(&limit) {
            return Err(ApiError::bad_request("limit must be between 1 and 200"));
        }
        Ok(limit)
    }

    fn search_pattern(&self) -> Result<Option<String>, ApiError> {
        let Some(raw) = self.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) else {
            return Ok(None);
        };
        if raw.chars().count() > 128 {
            return Err(ApiError::bad_request("q must be at most 128 characters"));
        }
        Ok(Some(like_contains_pattern(raw)))
    }
}

async fn start_manual_job_admitted(state: &AppState, job: Uuid) -> ApiResult<ManualJobStartResult> {
    let pool = pool(state)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let pipeline: Uuid = sqlx::query_scalar(
        "SELECT s.pipeline_id FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE j.id=$1",
    )
    .bind(job)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    sqlx::query("SELECT id FROM pipelines WHERE id=$1 FOR UPDATE")
        .bind(pipeline)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let row: Option<(bool, String)> =
        sqlx::query_as("SELECT manual,status FROM jobs WHERE id=$1 FOR UPDATE")
            .bind(job)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
    if !matches!(row,Some((true,ref state)) if state=="queued") {
        return Err(ApiError::conflict("job is not a waiting manual job"));
    }
    let _ = crate::pipeline_authority::retry_origin(&mut tx, pipeline).await?;
    sqlx::query("UPDATE job_queue SET state='canceled',completed_at=clock_timestamp(),updated_at=clock_timestamp() WHERE job_id=$1 AND state='queued'").bind(job).execute(&mut *tx).await.map_err(ApiError::internal)?;
    sqlx::query("UPDATE execution_attempts SET status='canceled',finished_at=clock_timestamp() WHERE job_id=$1 AND status='queued'").bind(job).execute(&mut *tx).await.map_err(ApiError::internal)?;
    let attempt = Uuid::new_v4();
    sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger) SELECT $1,$2,COALESCE(MAX(attempt_no),0)+1,'queued','manual' FROM execution_attempts WHERE job_id=$2").bind(attempt).bind(job).execute(&mut *tx).await.map_err(ApiError::internal)?;
    crate::pipeline_authority::record_retry(&mut tx, pipeline, attempt).await?;
    sqlx::query("UPDATE jobs SET manual=false WHERE id=$1")
        .bind(job)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    if crate::store::enqueue_job_attempt_tx(&mut tx, job, attempt)
        .await
        .map_err(ApiError::internal)?
        != 1
    {
        return Err(ApiError::conflict("pipeline is not active"));
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    crate::metrics::PIPELINES_CREATED_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(Json(ManualJobStartResult { started: true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_page_params_are_bounded_and_search_is_escaped() {
        let params = LogPageParams {
            after: Some(0),
            before: None,
            limit: Some(200),
            q: Some("100%_ok\\done".to_string()),
        };
        assert_eq!(params.after_sequence().unwrap(), 0);
        assert_eq!(params.bounded_limit().unwrap(), 200);
        assert_eq!(
            params.search_pattern().unwrap(),
            Some("%100\\%\\_ok\\\\done%".to_string())
        );

        assert!(
            LogPageParams {
                after: Some(-1),
                before: None,
                limit: Some(50),
                q: None,
            }
            .after_sequence()
            .is_err()
        );
        assert!(
            LogPageParams {
                after: None,
                before: None,
                limit: Some(201),
                q: None,
            }
            .bounded_limit()
            .is_err()
        );
        assert!(
            LogPageParams {
                after: None,
                before: None,
                limit: Some(50),
                q: Some("x".repeat(129)),
            }
            .search_pattern()
            .is_err()
        );
    }
}
