//! Read the pipeline and source bound to the current delegated task credential.
use super::{TaskPipelineError, authorize_child};
use crate::{
    config::{SdlcWorkspaceConfig, SecretsConfig},
    delegated_credentials::{Identity, custody},
    store::sdlc_workspace as ledger,
};
use cicd_infra::pipelines::{self, PipelineDetail};
use sqlx::PgPool;
use std::time::Instant;
use uuid::Uuid;

fn require_original(
    pipeline: Uuid,
    record: &ledger::TaskPipelineJournal,
) -> Result<(), TaskPipelineError> {
    if record.pipeline_id != pipeline
        || record.delegated_credential.is_none()
        || record.service_account_id.is_some()
        || record.api_token_id.is_some()
    {
        return Err(TaskPipelineError::Forbidden);
    }
    Ok(())
}

fn bound_detail(
    detail: &PipelineDetail,
    record: &ledger::TaskPipelineJournal,
) -> Result<(), TaskPipelineError> {
    if detail.pipeline.id != record.pipeline_id
        || detail.pipeline.project_id != record.project_id
        || detail.plan.as_ref().is_some_and(|plan| {
            plan.pipeline_id != record.pipeline_id
                || plan.resolved_commit_sha.as_deref() != Some(record.intent.source_commit.as_str())
        })
    {
        return Err(TaskPipelineError::Forbidden);
    }
    Ok(())
}

pub(crate) async fn read(
    pool: &PgPool,
    config: &SdlcWorkspaceConfig,
    secrets: &SecretsConfig,
    identity: &Identity,
    pipeline: Uuid,
) -> Result<PipelineDetail, TaskPipelineError> {
    let mut tx = pool.begin().await?;
    let record = ledger::find_task_pipeline(&mut tx, pipeline, false)
        .await?
        .ok_or(TaskPipelineError::NotFound)?;
    require_original(pipeline, &record)?;
    // Keep the existing intent SHARE lock through the read; renewal owns UPDATE.
    let stored = custody::current(&mut tx, &record).await?;
    stored.bind_identity(identity, record.project_id, &record.intent)?;
    let until = authorize_child(
        &mut tx,
        config,
        secrets,
        record.project_id,
        &record.intent,
        &stored,
    )
    .await?;
    let exact_source = pipelines::has_exact_source_on(
        &mut tx,
        pipeline,
        record.project_id,
        &record.intent.source_commit,
    )
    .await?;
    if !exact_source {
        return Err(TaskPipelineError::Forbidden);
    }
    let detail = pipelines::fetch_detail_on(&mut tx, pipeline)
        .await
        .map_err(TaskPipelineError::Detail)?;
    bound_detail(&detail, &record)?;
    tx.commit().await?;
    if until.is_some_and(|until| Instant::now() >= until) {
        return Err(TaskPipelineError::Forbidden);
    }
    Ok(detail)
}

#[cfg(test)]
mod tests;
