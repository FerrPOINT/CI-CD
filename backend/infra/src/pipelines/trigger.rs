//! SQL for accepting and replaying a pipeline trigger.

use super::Pipeline;
use cicd_app::pipeline_plan::{CiStage, PipelinePlanSnapshot};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub async fn lock_deployment_cancellation(
    tx: &mut Transaction<'_, Postgres>,
    deployment: Uuid,
    project: Uuid,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar("SELECT d.cancel_requested_at IS NOT NULL FROM deployments d JOIN environments e ON e.id=d.environment_id WHERE d.id=$1 AND e.project_id=$2 FOR UPDATE OF d")
        .bind(deployment)
        .bind(project)
        .fetch_optional(&mut **tx)
        .await
}

pub async fn lock_trigger(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    source: &str,
    key: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("pipeline-trigger:{project}:{source}:{key}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn find_trigger(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    source: &str,
    key: &str,
) -> Result<Option<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT pipeline_id, request_fingerprint \
                 FROM pipeline_triggers \
                 WHERE project_id = $1 AND source = $2 AND idempotency_key = $3",
    )
    .bind(project)
    .bind(source)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn link_deployment(
    tx: &mut Transaction<'_, Postgres>,
    deployment: Uuid,
    pipeline: Uuid,
) -> Result<bool, sqlx::Error> {
    let linked = sqlx::query("UPDATE deployments SET pipeline_id=$2 WHERE id=$1 AND (pipeline_id IS NULL OR pipeline_id=$2) AND cancel_requested_at IS NULL")
        .bind(deployment)
        .bind(pipeline)
        .execute(&mut **tx)
        .await?;
    Ok(linked.rows_affected() == 1)
}

pub async fn stand_publication(
    tx: &mut Transaction<'_, Postgres>,
    operation: Option<Uuid>,
    project: Uuid,
) -> Result<Option<(Uuid, Uuid, String, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.environment_id,d.source_pipeline_id,d.git_ref,d.publication_target
             FROM deployments d JOIN environments e ON e.id=d.environment_id
             WHERE d.id=$1 AND e.project_id=$2 AND e.purpose='stand'
             AND d.source_pipeline_id IS NOT NULL AND d.status='pending'",
    )
    .bind(operation)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn rollback_recipe(
    tx: &mut Transaction<'_, Postgres>,
    operation: Option<Uuid>,
    project: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT pp.raw_config FROM deployments d JOIN environments e ON e.id=d.environment_id
             JOIN deployments previous ON previous.id=d.rollback_of_id AND previous.environment_id=e.id
             JOIN pipeline_plans pp ON pp.pipeline_id=previous.pipeline_id
             WHERE d.id=$1 AND e.project_id=$2 AND previous.runtime_input IS NOT NULL
             AND previous.runtime_phase='finished' AND previous.status='success'",
    )
    .bind(operation)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn rollback_environment(
    tx: &mut Transaction<'_, Postgres>,
    operation: Uuid,
    project: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT d.environment_id FROM deployments d JOIN environments e ON e.id=d.environment_id
             JOIN deployments previous ON previous.id=d.rollback_of_id AND previous.environment_id=e.id
             WHERE d.id=$1 AND e.project_id=$2 AND previous.runtime_input IS NOT NULL
             AND previous.runtime_phase='finished' AND previous.status='success'",
    )
    .bind(operation)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn lock_task_operation(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    key: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("task-workspace:{project}:{key}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn task_operation_exists(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    key: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM task_pipeline_intents WHERE project_id=$1 AND operation_key=$2 UNION ALL SELECT 1 FROM sdlc_workspace_operations WHERE project_id=$1 AND operation_key=$2)")
        .bind(project)
        .bind(key)
        .fetch_one(&mut **tx)
        .await
}

pub async fn insert_pipeline(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    git_ref: &str,
    commit: Option<&str>,
    variables: &Value,
) -> Result<Pipeline, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO pipelines (id, project_id, git_ref, commit_sha, variables, status) VALUES ($1, $2, $3, $4, $5, 'queued') RETURNING id, project_id, git_ref, status, created_at, started_at, finished_at",
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(git_ref)
    .bind(commit)
    .bind(variables)
    .fetch_one(&mut **tx)
    .await
}

pub async fn insert_plan(
    tx: &mut Transaction<'_, Postgres>,
    pipeline: Uuid,
    plan: &PipelinePlanSnapshot,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pipeline_plans \
         (pipeline_id, config_source, parser_version, git_ref, resolved_commit_sha, config_sha256, plan_sha256, raw_config, plan) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(pipeline)
    .bind(plan.config_source)
    .bind(plan.parser_version)
    .bind(&plan.git_ref)
    .bind(&plan.resolved_commit_sha)
    .bind(&plan.config_sha256)
    .bind(&plan.plan_sha256)
    .bind(&plan.raw_config)
    .bind(&plan.plan)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn insert_initial_jobs(
    tx: &mut Transaction<'_, Postgres>,
    pipeline: Uuid,
    stages: &[CiStage],
) -> Result<Option<Uuid>, sqlx::Error> {
    let mut preparation_job = None;
    for (position, stage) in stages.iter().enumerate() {
        let stage_id = Uuid::new_v4();
        sqlx::query("INSERT INTO stages (id, pipeline_id, name, position, status) VALUES ($1, $2, $3, $4, 'queued')")
            .bind(stage_id).bind(pipeline).bind(&stage.name).bind(position as i32).execute(&mut **tx).await?;
        for (job_position, job) in stage.jobs.iter().enumerate() {
            let job_id = Uuid::new_v4();
            preparation_job.get_or_insert(job_id);
            sqlx::query("INSERT INTO jobs (id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, timeout_seconds, allow_failure, manual) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'queued', $10, $11, $12)")
                .bind(job_id).bind(stage_id).bind(&job.name).bind(&job.image).bind(&job.command).bind(&job.required_tags).bind(&job.required_secrets).bind(&job.artifact_paths)
                .bind(job_position as i32).bind(job.timeout_seconds).bind(job.allow_failure).bind(job.manual)
                .execute(&mut **tx).await?;
            let attempt_id = Uuid::new_v4();
            sqlx::query("INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) VALUES ($1, $2, 1, 'queued', 'initial')")
                .bind(attempt_id).bind(job_id).execute(&mut **tx).await?;
            crate::enqueue_job_attempt_tx(tx, job_id, attempt_id).await?;
        }
    }
    Ok(preparation_job)
}

pub async fn insert_trigger(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    source: &str,
    key: &str,
    fingerprint: &str,
    pipeline: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pipeline_triggers \
             (id, project_id, source, idempotency_key, request_fingerprint, pipeline_id) \
             VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(source)
    .bind(key)
    .bind(fingerprint)
    .bind(pipeline)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
