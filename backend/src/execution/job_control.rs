//! Job and pipeline execution commands and their custody checks.

use cicd_domain::JobStatus;
use cicd_infra::pipelines::{Job, job_control as store};
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use uuid::Uuid;

use crate::{api::ApiError, pipeline_authority, runner::RunningJobs};

async fn pipeline_for_job(connection: &mut PgConnection, job: Uuid) -> Result<Uuid, ApiError> {
    store::pipeline_id(connection, job)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn change_status(
    pool: &PgPool,
    running_jobs: Option<&RunningJobs>,
    job_id: Uuid,
    status: JobStatus,
) -> Result<Job, ApiError> {
    // The same reservation -> pipeline order as retry/cancel. Metadata does
    // not authorize declaring an accepted physical execution complete.
    let running = match running_jobs {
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
    let pipeline = pipeline_for_job(&mut tx, job_id).await?;
    let parent = store::lock_pipeline_status(&mut tx, pipeline)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal(sqlx::Error::RowNotFound))?;
    if !matches!(parent.as_str(), "queued" | "running") {
        return Err(ApiError::conflict(
            "pipeline is terminal; use its retry command",
        ));
    }
    ensure_manual_job_idle(&mut tx, job_id).await?;
    // Queue claims take q before updating j. Freeze publication of a new
    // lease, then recheck: a claim may have committed while this lock waited.
    store::lock_queue(&mut tx, job_id)
        .await
        .map_err(ApiError::internal)?;
    ensure_manual_job_idle(&mut tx, job_id).await?;
    let job = store::lock_job(&mut tx, job_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal(sqlx::Error::RowNotFound))?;
    JobStatus::try_from(job.status.as_str())
        .map_err(ApiError::bad_request)?
        .transition_to(status)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let attempt = crate::store::open_attempt_id_on(&mut tx, job_id, "manual_status")
        .await
        .map_err(|error| match error {
            sqlx::Error::RowNotFound => ApiError::not_found(),
            error => ApiError::internal(error),
        })?;
    let terminal = matches!(
        status,
        JobStatus::Success | JobStatus::Failed | JobStatus::Canceled
    );
    let updated = store::record_status(&mut tx, job_id, attempt, status, terminal)
        .await
        .map_err(ApiError::internal)?;
    if terminal {
        crate::store::close_job_queue_for_attempt_tx(&mut tx, attempt, status.as_str())
            .await
            .map_err(ApiError::internal)?;
    }
    crate::execution::pipeline_status::refresh_locked(&mut tx, updated.stage_id)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(updated)
}

async fn ensure_manual_job_idle(connection: &mut PgConnection, job: Uuid) -> Result<(), ApiError> {
    if store::has_unconfirmed_execution(connection, job)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict(
            "execution termination is not confirmed; use execution controls",
        ));
    }
    let embedded = store::embedded_attempts(connection, job)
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

pub(crate) async fn start_manual(pool: Option<&PgPool>, job: Uuid) -> Result<(), ApiError> {
    let authority_required = crate::central_auth::application_policy_required()?;
    let pool = pool.ok_or_else(ApiError::unavailable)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let pipeline = pipeline_for_job(&mut tx, job).await?;
    let parent = store::lock_pipeline_status(&mut tx, pipeline)
        .await
        .map_err(ApiError::internal)?;
    if !authority_required {
        let parent = parent.ok_or_else(|| ApiError::internal(sqlx::Error::RowNotFound))?;
        if !matches!(parent.as_str(), "queued" | "running") {
            return Err(ApiError::conflict("pipeline is not active"));
        }
        // Standalone dispatch reuses an existing attempt. Fence queued
        // claims before taking the job row, in their lock order.
        store::lock_queue(&mut tx, job)
            .await
            .map_err(ApiError::internal)?;
    }
    let waiting = store::lock_manual_job(&mut tx, job)
        .await
        .map_err(ApiError::internal)?;
    validate_waiting_job(authority_required, waiting)?;
    let _ = crate::pipeline_authority::retry_origin(&mut tx, pipeline).await?;
    let attempt = if authority_required {
        let attempt = Uuid::new_v4();
        store::replace_queued_manual_attempt(&mut tx, job, attempt)
            .await
            .map_err(ApiError::internal)?;
        crate::pipeline_authority::record_retry(&mut tx, pipeline, attempt).await?;
        attempt
    } else {
        store::lock_queued_attempt(&mut tx, job)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::conflict("manual job has no queued attempt"))?
    };
    store::clear_manual(&mut tx, job)
        .await
        .map_err(ApiError::internal)?;
    if crate::store::enqueue_job_attempt_tx(&mut tx, job, attempt)
        .await
        .map_err(ApiError::internal)?
        != 1
    {
        return Err(ApiError::conflict(if authority_required {
            "pipeline is not active"
        } else {
            "manual job dispatch was not confirmed"
        }));
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    crate::metrics::PIPELINES_CREATED_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

fn validate_waiting_job(
    authority_required: bool,
    row: Option<(bool, String)>,
) -> Result<(), ApiError> {
    match row {
        Some((true, status)) if status == "queued" => Ok(()),
        _ if authority_required => Err(ApiError::conflict("job is not a waiting manual job")),
        Some((true, _)) => Err(ApiError::conflict("manual job is not waiting")),
        Some((false, _)) => Err(ApiError::conflict("job is not manual")),
        None => Err(ApiError::not_found()),
    }
}

pub(crate) async fn cancel_pipeline(
    pool: &PgPool,
    running_jobs: Option<&RunningJobs>,
    pipeline: Uuid,
) -> Result<(), ApiError> {
    for attempt in 1..=3 {
        match cancel(pool, running_jobs, pipeline, store::Cancellation::Command).await {
            Ok(store::CancellationResult::Applied(_)) => return Ok(()),
            Ok(store::CancellationResult::Missing) => return Err(ApiError::not_found()),
            Ok(store::CancellationResult::Inactive) => {
                return Err(ApiError::conflict("pipeline is not active"));
            }
            Err(error) if cancellation_lock_busy(&error) => {
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            }
            Err(error) => return Err(ApiError::internal(error)),
        }
    }
    Err(ApiError::conflict("pipeline execution is busy"))
}

pub(crate) async fn reconcile_cancellations(
    pool: &PgPool,
    running_jobs: Option<&RunningJobs>,
) -> Result<(), sqlx::Error> {
    for pipeline in store::cancellation_candidates(pool).await? {
        match cancel(pool, running_jobs, pipeline, store::Cancellation::Reconcile).await {
            Ok(_) => {}
            Err(error) if cancellation_lock_busy(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn cancellation_lock_busy(error: &sqlx::Error) -> bool {
    error.as_database_error().and_then(|e| e.code()).as_deref() == Some("55P03")
}

async fn cancel(
    pool: &PgPool,
    running_jobs: Option<&RunningJobs>,
    pipeline: Uuid,
    cancellation: store::Cancellation,
) -> Result<store::CancellationResult, sqlx::Error> {
    // Keep embedded reservations until the workers finish cleanup.
    let running = match running_jobs {
        Some(jobs) => Some(jobs.lock().await),
        None => None,
    };
    let result = store::cancel_pipeline(pool, pipeline, cancellation).await?;
    if let (Some(running), store::CancellationResult::Applied(jobs)) = (&running, &result) {
        for job in jobs {
            if let Some(pid) = running.get(job).copied().filter(|pid| *pid != 0) {
                crate::runner::stop_embedded_job(*job, pid).await;
            }
        }
    }
    Ok(result)
}

pub(crate) async fn retry_pipeline(
    pool: &PgPool,
    running_jobs: Option<&RunningJobs>,
    pipeline: Uuid,
) -> Result<(), ApiError> {
    // Hold the embedded reservation fence through publication. A terminal
    // status alone does not confirm that the worker has exited.
    let running = match running_jobs {
        Some(jobs) => Some(jobs.lock().await),
        None => None,
    };
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let status = store::lock_pipeline_status(&mut tx, pipeline)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if !can_retry(&status) {
        return Err(ApiError::conflict(
            "only failed or canceled pipelines can be retried",
        ));
    }
    let jobs = store::lock_pipeline_jobs(&mut tx, pipeline)
        .await
        .map_err(ApiError::internal)?;
    if let Some(running) = running.as_ref() {
        ensure_retry_reservations_released(
            jobs.iter()
                .filter(|(_, status)| can_retry(status))
                .map(|(id, _)| id),
            running,
        )?;
    }
    let _ = pipeline_authority::retry_origin(&mut tx, pipeline).await?;
    let admission_active = crate::central_auth::application_policy_required()?;
    if admission_active {
        store::retire_queued_pipeline_attempts(&mut tx, pipeline)
            .await
            .map_err(ApiError::internal)?;
    }
    settle_retry_custody(
        &mut tx,
        pipeline,
        None,
        "pipeline retry superseded canceled lease",
    )
    .await?;
    let attempts = store::prepare_pipeline_retry(&mut tx, pipeline, admission_active)
        .await
        .map_err(ApiError::internal)?;
    for (job, attempt) in attempts {
        pipeline_authority::record_retry(&mut tx, pipeline, attempt).await?;
        crate::store::enqueue_job_attempt_tx(&mut tx, job, attempt)
            .await
            .map_err(ApiError::internal)?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(())
}

pub(crate) async fn retry_job(
    pool: &PgPool,
    running_jobs: Option<&RunningJobs>,
    job_id: Uuid,
) -> Result<Job, ApiError> {
    let running = match running_jobs {
        Some(jobs) => Some(jobs.lock().await),
        None => None,
    };
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let pipeline = pipeline_for_job(&mut tx, job_id).await?;
    store::lock_pipeline_status(&mut tx, pipeline)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let job = store::lock_job(&mut tx, job_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if !can_retry(&job.status) {
        return Err(ApiError::conflict(
            "only failed or canceled jobs can be retried",
        ));
    }
    if let Some(running) = running.as_ref() {
        ensure_retry_reservations_released(std::iter::once(&job_id), running)?;
    }
    let _ = pipeline_authority::retry_origin(&mut tx, pipeline).await?;
    settle_retry_custody(
        &mut tx,
        pipeline,
        Some(job_id),
        "job retry superseded canceled lease",
    )
    .await?;
    let attempt = Uuid::new_v4();
    let updated = store::prepare_job_retry(&mut tx, &job, attempt)
        .await
        .map_err(ApiError::internal)?;
    pipeline_authority::record_retry(&mut tx, pipeline, attempt).await?;
    crate::store::enqueue_job_attempt_tx(&mut tx, job_id, attempt)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(updated)
}

fn can_retry(status: &str) -> bool {
    matches!(status, "failed" | "canceled")
}

fn ensure_retry_reservations_released<'a>(
    jobs: impl IntoIterator<Item = &'a Uuid>,
    running: &HashMap<Uuid, u32>,
) -> Result<(), ApiError> {
    if jobs.into_iter().any(|id| running.contains_key(id)) {
        return Err(ApiError::conflict(
            "previous embedded execution has not released its reservation",
        ));
    }
    Ok(())
}

async fn settle_retry_custody(
    connection: &mut PgConnection,
    pipeline: Uuid,
    job: Option<Uuid>,
    reason: &str,
) -> Result<(), ApiError> {
    if store::has_unconfirmed_external_retry_lease(connection, pipeline, job)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict(
            "previous external runner termination is unconfirmed",
        ));
    }
    let embedded = store::embedded_attempts_for_retry(connection, pipeline, job)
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
    store::close_retry_leases(connection, pipeline, job, reason)
        .await
        .map_err(ApiError::internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn retry_rejects_a_reserved_target_including_preparation() {
        let reserved = Uuid::new_v4();
        let idle = Uuid::new_v4();
        let running = HashMap::from([(reserved, 0)]);
        assert!(ensure_retry_reservations_released([&idle], &running).is_ok());
        let error = ensure_retry_reservations_released([&idle, &reserved], &running).unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(can_retry("failed"));
        assert!(can_retry("canceled"));
        for status in ["queued", "running", "success"] {
            assert!(!can_retry(status));
        }
    }

    #[test]
    fn manual_start_only_accepts_waiting_manual_jobs() {
        for authority_required in [false, true] {
            assert!(
                validate_waiting_job(authority_required, Some((true, "queued".into()))).is_ok()
            );
            for row in [(false, "queued"), (true, "running")] {
                let error = validate_waiting_job(authority_required, Some((row.0, row.1.into())))
                    .unwrap_err();
                assert_eq!(error.status, StatusCode::CONFLICT);
            }
        }
        assert_eq!(
            validate_waiting_job(false, None).unwrap_err().status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            validate_waiting_job(true, None).unwrap_err().status,
            StatusCode::CONFLICT
        );
    }
}
