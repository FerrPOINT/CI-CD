//! Original preparation receipts remain addressable across credential renewal.

use super::{TaskPipelineError, authorize_child, authorize_machine};
use crate::{
    config::RuntimeConfig,
    delegated_credentials::{Identity, custody},
    store::sdlc_workspace as ledger,
};
use cicd_app::{auth::AccessClaims, workspace_receipt::matches_original_request};
use cicd_domain::sdlc_workspace::WorkspaceOperationReceipt;
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) async fn read(
    db: &PgPool,
    config: &RuntimeConfig,
    claims: Option<&AccessClaims>,
    child: Option<&Identity>,
    project: Uuid,
    pipeline: Uuid,
) -> Result<Option<WorkspaceOperationReceipt>, TaskPipelineError> {
    let mut tx = db.begin().await?;
    if child.is_none() {
        let claims = claims.ok_or(TaskPipelineError::Forbidden)?;
        authorize_machine(&mut tx, &config.sdlc_workspace, claims, project, "api:read").await?;
    }
    let record = ledger::find_task_pipeline(&mut tx, pipeline, false)
        .await?
        .ok_or(TaskPipelineError::NotFound)?;
    if record.project_id != project {
        return Err(TaskPipelineError::Forbidden);
    }
    match (child, claims, &record.delegated_credential) {
        (Some(identity), None, Some(_)) => {
            let stored = custody::current(&mut tx, &record).await?;
            stored.bind_identity(identity, project, &record.intent)?;
            if record.service_account_id.is_some() || record.api_token_id.is_some() {
                return Err(TaskPipelineError::Forbidden);
            }
            authorize_child(
                &mut tx,
                &config.sdlc_workspace,
                &config.secrets,
                project,
                &record.intent,
                &stored,
            )
            .await?;
        }
        (None, Some(claims), None) => {
            if record.service_account_id != Some(claims.sub) {
                return Err(TaskPipelineError::Forbidden);
            }
        }
        _ => return Err(TaskPipelineError::Forbidden),
    }
    let receipt = find_owned(&mut tx, &record).await?;
    if let Some(receipt) = &receipt {
        if !matches_original_request(receipt, record.preparation_request.as_ref().map(|r| &r.0))
            .map_err(|_| TaskPipelineError::Conflict("Task intent невалиден"))?
        {
            return Err(TaskPipelineError::Conflict(
                "Original receipt locator не совпадает",
            ));
        }
    }
    tx.commit().await?;
    Ok(receipt)
}

pub(crate) async fn find_owned(
    conn: &mut sqlx::PgConnection,
    record: &ledger::TaskPipelineJournal,
) -> Result<Option<WorkspaceOperationReceipt>, TaskPipelineError> {
    if record.delegated_credential.is_some() {
        let stored = custody::original(record)?;
        ledger::find_delegated_receipt(
            conn,
            record.project_id,
            stored.subject,
            &stored.context_hash,
            &record.intent.operation_key,
        )
        .await
        .map_err(TaskPipelineError::from)
    } else {
        ledger::find_receipt(
            conn,
            record.project_id,
            record
                .service_account_id
                .ok_or(TaskPipelineError::Forbidden)?,
            &record.intent.operation_key,
        )
        .await
        .map_err(TaskPipelineError::from)
    }
}
