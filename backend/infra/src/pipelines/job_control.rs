//! PostgreSQL operations for manual job commands.

use cicd_domain::JobStatus;
use sqlx::PgConnection;
use uuid::Uuid;

use super::Job;

pub async fn pipeline_id(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT s.pipeline_id FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE j.id=$1",
    )
    .bind(job)
    .fetch_optional(connection)
    .await
}

pub async fn lock_pipeline_status(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM pipelines WHERE id=$1 FOR UPDATE")
        .bind(pipeline)
        .fetch_optional(connection)
        .await
}

pub async fn lock_queue(connection: &mut PgConnection, job: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT id FROM job_queue WHERE job_id=$1 ORDER BY id FOR UPDATE")
        .bind(job)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn lock_job(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<Option<Job>, sqlx::Error> {
    sqlx::query_as("SELECT id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(job)
        .fetch_optional(connection)
        .await
}

pub async fn lock_manual_job(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<Option<(bool, String)>, sqlx::Error> {
    sqlx::query_as("SELECT manual,status FROM jobs WHERE id=$1 FOR UPDATE")
        .bind(job)
        .fetch_optional(connection)
        .await
}

pub async fn lock_queued_attempt(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM execution_attempts WHERE job_id=$1 AND status='queued' ORDER BY attempt_no DESC LIMIT 1 FOR UPDATE")
        .bind(job)
        .fetch_optional(connection)
        .await
}

pub async fn replace_queued_manual_attempt(
    connection: &mut PgConnection,
    job: Uuid,
    attempt: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE job_queue SET state='canceled',completed_at=clock_timestamp(),updated_at=clock_timestamp() WHERE job_id=$1 AND state='queued'")
        .bind(job)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE execution_attempts SET status='canceled',finished_at=clock_timestamp() WHERE job_id=$1 AND status='queued'")
        .bind(job)
        .execute(&mut *connection)
        .await?;
    sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger) SELECT $1,$2,COALESCE(MAX(attempt_no),0)+1,'queued','manual' FROM execution_attempts WHERE job_id=$2")
        .bind(attempt)
        .bind(job)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn clear_manual(connection: &mut PgConnection, job: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE jobs SET manual=false WHERE id=$1")
        .bind(job)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn has_unconfirmed_execution(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM job_leases WHERE job_id=$1 AND (lease_status='active' OR (runner_id IS NOT NULL AND acknowledged_at IS NOT NULL AND completion_received_at IS NULL) OR (runner_id IS NULL AND lease_status IN ('canceled','expired') AND completion_received_at IS NULL)))")
        .bind(job)
        .fetch_one(connection)
        .await
}

pub async fn embedded_attempts(
    connection: &mut PgConnection,
    job: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT attempt_id FROM job_leases WHERE job_id=$1 AND runner_id IS NULL")
        .bind(job)
        .fetch_all(connection)
        .await
}

pub async fn record_status(
    connection: &mut PgConnection,
    job: Uuid,
    attempt: Uuid,
    status: JobStatus,
    terminal: bool,
) -> Result<Job, sqlx::Error> {
    sqlx::query("UPDATE execution_attempts SET status=$2, started_at=CASE WHEN $2='running' THEN COALESCE(started_at,now()) ELSE started_at END, finished_at=CASE WHEN $3 THEN now() ELSE finished_at END WHERE id=$1")
        .bind(attempt)
        .bind(status.as_str())
        .bind(terminal)
        .execute(&mut *connection)
        .await?;
    sqlx::query_as("UPDATE jobs SET status = $2, started_at = CASE WHEN $2 = 'running' THEN COALESCE(started_at,now()) ELSE started_at END, finished_at = CASE WHEN $3 THEN now() ELSE finished_at END WHERE id = $1 RETURNING id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at")
        .bind(job)
        .bind(status.as_str())
        .bind(terminal)
        .fetch_one(connection)
        .await
}
