//! Reconcile job outcomes with the stage, pipeline and its terminal event.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn refresh(pool: &PgPool, stage_id: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT id FROM pipelines WHERE id=(SELECT pipeline_id FROM stages WHERE id=$1) FOR UPDATE",
    )
    .bind(stage_id)
    .execute(&mut *tx)
    .await?;
    refresh_locked(&mut tx, stage_id).await?;
    tx.commit().await?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(())
}

/// The caller holds the parent pipeline row lock through commit.
pub(crate) async fn refresh_locked(
    tx: &mut Transaction<'_, Postgres>,
    stage_id: Uuid,
) -> Result<(), sqlx::Error> {
    let stage_status: String = sqlx::query_scalar(
        "SELECT CASE
             WHEN bool_or(status = 'failed' AND NOT allow_failure) THEN 'failed'
             WHEN bool_and(status = 'success' OR (status = 'failed' AND allow_failure)) THEN 'success'
             WHEN bool_or(status = 'running') THEN 'running'
             WHEN bool_or(status = 'canceled') THEN 'canceled'
             ELSE 'queued'
         END FROM jobs WHERE stage_id = $1",
    )
    .bind(stage_id)
    .fetch_one(&mut **tx)
    .await?;
    let pipeline_id: Uuid =
        sqlx::query_scalar("UPDATE stages SET status = $2 WHERE id = $1 RETURNING pipeline_id")
            .bind(stage_id)
            .bind(stage_status)
            .fetch_one(&mut **tx)
            .await?;
    let pipeline_status: String = sqlx::query_scalar(
        "SELECT CASE
             WHEN bool_or(status = 'failed') THEN 'failed'
             WHEN bool_and(status = 'success') THEN 'success'
             WHEN bool_or(status = 'running') THEN 'running'
             WHEN bool_or(status = 'canceled') THEN 'canceled'
             ELSE 'queued'
         END FROM stages WHERE pipeline_id = $1",
    )
    .bind(pipeline_id)
    .fetch_one(&mut **tx)
    .await?;
    let previous: Option<String> = sqlx::query_scalar("SELECT status FROM pipelines WHERE id = $1")
        .bind(pipeline_id)
        .fetch_optional(&mut **tx)
        .await?;
    let pipeline_status = previous
        .as_ref()
        .filter(|status| matches!(status.as_str(), "success" | "failed" | "canceled"))
        .cloned()
        .unwrap_or(pipeline_status);
    sqlx::query(
        "UPDATE pipelines SET status = $2,
             started_at = CASE WHEN $2 = 'running' THEN COALESCE(started_at, now()) ELSE started_at END,
             finished_at = CASE WHEN $2 IN ('success','failed','canceled')
                                THEN COALESCE(finished_at,now()) ELSE finished_at END
         WHERE id = $1",
    )
    .bind(pipeline_id)
    .bind(&pipeline_status)
    .execute(&mut **tx)
    .await?;
    // Emit a domain event exactly once, on the terminal transition, so
    // outbox webhook fan-out fires (ADR-0006).
    if matches!(pipeline_status.as_str(), "success" | "failed" | "canceled")
        && previous.as_deref() != Some(pipeline_status.as_str())
    {
        let project_id: Option<Uuid> =
            sqlx::query_scalar("SELECT project_id FROM pipelines WHERE id = $1")
                .bind(pipeline_id)
                .fetch_optional(&mut **tx)
                .await?;
        if let Some(project_id) = project_id {
            crate::outbox::emit_pipeline_event_tx(
                &mut **tx,
                project_id,
                pipeline_id,
                &format!("pipeline.{pipeline_status}"),
                &pipeline_status,
            )
            .await?;
        }
    }
    Ok(())
}
