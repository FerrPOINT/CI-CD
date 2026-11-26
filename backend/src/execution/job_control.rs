//! Manual job commands and their execution-custody checks.

use cicd_domain::JobStatus;
use cicd_infra::pipelines::{Job, job_control as store};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{api::ApiError, runner::RunningJobs};

pub(crate) async fn pipeline_for_job(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<Uuid, ApiError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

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
