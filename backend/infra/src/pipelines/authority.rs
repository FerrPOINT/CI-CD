//! PostgreSQL records for the immutable owner of pipelines and attempts.

use sqlx::PgConnection;
use uuid::Uuid;

pub async fn insert_pipeline_owner(
    connection: &mut PgConnection,
    pipeline: Uuid,
    subject: Uuid,
    requires_admin: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pipeline_human_owners(pipeline_id,owner_subject,requires_admin) VALUES($1,$2,$3)",
    )
    .bind(pipeline)
    .bind(subject)
    .bind(requires_admin)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn pipeline_owner(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT owner_subject FROM pipeline_human_owners WHERE pipeline_id=$1")
        .bind(pipeline)
        .fetch_optional(connection)
        .await
}

pub async fn is_task_pipeline(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM task_pipeline_intents WHERE pipeline_id=$1)")
        .bind(pipeline)
        .fetch_one(connection)
        .await
}

pub async fn attempt_owner(
    connection: &mut PgConnection,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<Option<(Uuid, bool, Option<Uuid>)>, sqlx::Error> {
    let row: Option<(Option<Uuid>, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT COALESCE(o.owner_subject,CASE WHEN a.attempt_no=1 THEN p.owner_subject END),\
         COALESCE(o.requires_admin,p.requires_admin,false), scan.repository_id \
         FROM execution_attempts a \
         JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id \
         LEFT JOIN execution_attempt_human_owners o ON o.attempt_id=a.id \
         LEFT JOIN pipeline_human_owners p ON p.pipeline_id=s.pipeline_id \
         LEFT JOIN architecture_scan_inputs scan ON scan.pipeline_id=s.pipeline_id \
         WHERE s.pipeline_id=$1 AND a.id=$2",
    )
    .bind(pipeline)
    .bind(attempt)
    .fetch_optional(connection)
    .await?;
    Ok(row.and_then(|(subject, admin, repository)| subject.map(|subject| (subject, admin, repository))))
}

pub async fn has_plan(connection: &mut PgConnection, pipeline: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pipeline_plans WHERE pipeline_id=$1)")
        .bind(pipeline)
        .fetch_one(connection)
        .await
}

pub async fn lock_deployment_cancellation(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<bool, sqlx::Error> {
    let canceled: Vec<bool> = sqlx::query_scalar(
        "SELECT cancel_requested_at IS NOT NULL FROM deployments WHERE pipeline_id=$1 ORDER BY id FOR SHARE",
    )
    .bind(pipeline)
    .fetch_all(connection)
    .await?;
    Ok(canceled.into_iter().any(|value| value))
}

pub async fn triggered_by_deployment_decision(
    connection: &mut PgConnection,
    pipeline: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pipeline_triggers WHERE pipeline_id=$1 AND source IN ('deployment-approval','deployment-rollback'))",
    )
    .bind(pipeline)
    .fetch_one(connection)
    .await
}

pub async fn insert_attempt_owner(
    connection: &mut PgConnection,
    pipeline: Uuid,
    attempt: Uuid,
    subject: Uuid,
    requires_admin: bool,
) -> Result<u64, sqlx::Error> {
    let inserted = sqlx::query(
        "INSERT INTO execution_attempt_human_owners(attempt_id,owner_subject,requires_admin) \
         SELECT a.id,$2,$3 FROM execution_attempts a \
         JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id \
         WHERE a.id=$1 AND s.pipeline_id=$4",
    )
    .bind(attempt)
    .bind(subject)
    .bind(requires_admin)
    .bind(pipeline)
    .execute(connection)
    .await?;
    Ok(inserted.rows_affected())
}
