//! PostgreSQL operations for job and pipeline execution commands.

use cicd_domain::JobStatus;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::Job;

pub async fn pipeline_status(pool: &PgPool, pipeline: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM pipelines WHERE id = $1")
        .bind(pipeline)
        .fetch_optional(pool)
        .await
}

pub async fn pipeline_jobs(pool: &PgPool, pipeline: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT j.id FROM jobs j JOIN stages s ON s.id = j.stage_id WHERE s.pipeline_id = $1",
    )
    .bind(pipeline)
    .fetch_all(pool)
    .await
}

pub async fn cancel_pipeline(pool: &PgPool, pipeline: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE pipelines SET status = 'canceled', finished_at = now() WHERE id = $1")
        .bind(pipeline)
        .execute(pool)
        .await?;
    sqlx::query(
        "UPDATE jobs SET status = 'canceled', finished_at = now() \
         WHERE status IN ('queued','running') AND stage_id IN \
         (SELECT id FROM stages WHERE pipeline_id = $1)",
    )
    .bind(pipeline)
    .execute(pool)
    .await?;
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
    .bind(pipeline)
    .execute(pool)
    .await?;

    let reason = "pipeline canceled";
    // External runners retain their lease until they confirm termination.
    sqlx::query(
        "UPDATE job_leases \
         SET cancel_requested_at = COALESCE(cancel_requested_at, now()), \
             error_tail = COALESCE(error_tail, $2) \
         WHERE lease_status = 'active' \
           AND cancel_requested_at IS NULL \
           AND runner_id IS NOT NULL \
           AND lease_token_hash IS NOT NULL \
           AND job_id IN ( \
             SELECT j.id \
             FROM jobs j \
             JOIN stages s ON s.id = j.stage_id \
             WHERE s.pipeline_id = $1 \
           )",
    )
    .bind(pipeline)
    .bind(reason)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE job_leases \
         SET lease_status = 'canceled', \
             completed_at = COALESCE(completed_at, now()), \
             terminal_status = 'canceled', \
             error_tail = COALESCE(error_tail, $2) \
         WHERE lease_status = 'active' \
           AND NOT (runner_id IS NOT NULL AND lease_token_hash IS NOT NULL) \
           AND job_id IN ( \
             SELECT j.id \
             FROM jobs j \
             JOIN stages s ON s.id = j.stage_id \
             WHERE s.pipeline_id = $1 \
           )",
    )
    .bind(pipeline)
    .bind(reason)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE job_queue \
         SET state = 'canceled', completed_at = COALESCE(completed_at, now()), updated_at = now() \
         WHERE pipeline_id = $1 AND state IN ('queued','leased')",
    )
    .bind(pipeline)
    .execute(pool)
    .await?;

    sqlx::query(
        "UPDATE stages SET status = 'canceled' \
         WHERE status IN ('queued','running') AND pipeline_id = $1",
    )
    .bind(pipeline)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn lock_pipeline_jobs(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as("SELECT j.id,j.status FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1 ORDER BY j.id FOR UPDATE OF j")
        .bind(pipeline)
        .fetch_all(connection)
        .await
}

pub async fn retire_queued_pipeline_attempts(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE job_queue q SET state='canceled',completed_at=clock_timestamp(),updated_at=clock_timestamp() FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE q.job_id=j.id AND s.pipeline_id=$1 AND j.status='queued' AND q.state='queued'")
        .bind(pipeline)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE execution_attempts a SET status='canceled',finished_at=clock_timestamp() FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE a.job_id=j.id AND s.pipeline_id=$1 AND j.status='queued' AND a.status='queued'")
        .bind(pipeline)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn has_unconfirmed_external_retry_lease(
    connection: &mut PgConnection,
    pipeline: Uuid,
    job: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM job_leases l JOIN jobs j ON j.id=l.job_id JOIN stages s ON s.id=j.stage_id \
         WHERE s.pipeline_id=$1 AND ($2::uuid IS NULL OR l.job_id=$2) \
         AND l.runner_id IS NOT NULL AND l.lease_token_hash IS NOT NULL \
         AND (l.lease_status='active' OR (l.acknowledged_at IS NOT NULL AND l.completion_received_at IS NULL)))",
    )
    .bind(pipeline)
    .bind(job)
    .fetch_one(connection)
    .await
}

pub async fn embedded_attempts_for_retry(
    connection: &mut PgConnection,
    pipeline: Uuid,
    job: Option<Uuid>,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT l.job_id,l.attempt_id FROM job_leases l JOIN jobs j ON j.id=l.job_id \
         JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1 \
         AND ($2::uuid IS NULL OR l.job_id=$2) AND j.status IN ('failed','canceled') \
         AND NOT (l.runner_id IS NOT NULL AND l.lease_token_hash IS NOT NULL)",
    )
    .bind(pipeline)
    .bind(job)
    .fetch_all(connection)
    .await
}

pub async fn close_retry_leases(
    connection: &mut PgConnection,
    pipeline: Uuid,
    job: Option<Uuid>,
    reason: &str,
) -> Result<(), sqlx::Error> {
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
    .await?;
    sqlx::query(
        "UPDATE job_queue q SET state='canceled',completed_at=COALESCE(q.completed_at,now()),updated_at=now() \
         FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE q.job_id=j.id AND s.pipeline_id=$1 \
         AND ($2::uuid IS NULL OR q.job_id=$2) AND j.status IN ('failed','canceled') AND q.state IN ('queued','leased')",
    )
    .bind(pipeline)
    .bind(job)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn prepare_pipeline_retry(
    connection: &mut PgConnection,
    pipeline: Uuid,
    admission_active: bool,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let attempts = sqlx::query_as(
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
    .bind(pipeline)
    .bind(admission_active)
    .fetch_all(&mut *connection)
    .await?;
    sqlx::query(
        "UPDATE jobs SET status = 'queued', started_at = NULL, finished_at = NULL WHERE status IN ('failed','canceled') AND stage_id IN (SELECT id FROM stages WHERE pipeline_id = $1)",
    )
    .bind(pipeline)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "UPDATE stages SET status = 'queued' WHERE status IN ('failed','canceled') AND pipeline_id = $1",
    )
    .bind(pipeline)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "UPDATE pipelines SET status = 'queued', started_at = NULL, finished_at = NULL WHERE id = $1",
    )
    .bind(pipeline)
    .execute(connection)
    .await?;
    Ok(attempts)
}

pub async fn prepare_job_retry(
    connection: &mut PgConnection,
    job: &Job,
    attempt: Uuid,
) -> Result<Job, sqlx::Error> {
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         SELECT $2, $1, COALESCE(MAX(attempt_no), 0) + 1, 'queued', 'job_retry' \
         FROM execution_attempts WHERE job_id = $1",
    )
    .bind(job.id)
    .bind(attempt)
    .execute(&mut *connection)
    .await?;
    let updated = sqlx::query_as("UPDATE jobs SET status = 'queued', started_at = NULL, finished_at = NULL WHERE id = $1 RETURNING id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, started_at, finished_at")
        .bind(job.id)
        .fetch_one(&mut *connection)
        .await?;
    sqlx::query(
        "UPDATE stages SET status = 'queued' WHERE id = $1 AND status IN ('failed','canceled')",
    )
    .bind(job.stage_id)
    .execute(&mut *connection)
    .await?;
    sqlx::query("UPDATE pipelines SET status = 'running', finished_at = NULL WHERE id = (SELECT pipeline_id FROM stages WHERE id = $1) AND status IN ('failed','canceled')")
        .bind(job.stage_id)
        .execute(connection)
        .await?;
    Ok(updated)
}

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
