//! Current authority can advance while the original receipt locator stays fixed.
use super::{CredentialError, StoredCredential, digest};
use crate::store::sdlc_workspace::{TaskPipelineJournal, credentials};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) fn original(record: &TaskPipelineJournal) -> Result<StoredCredential, CredentialError> {
    StoredCredential::from_value(
        &record
            .delegated_credential
            .as_ref()
            .ok_or(CredentialError::Forbidden)?
            .0,
    )
}

/// Hold the existing intent row through caller commit. Renewal uses FOR UPDATE.
pub(crate) async fn current(
    conn: &mut PgConnection,
    record: &TaskPipelineJournal,
) -> Result<StoredCredential, CredentialError> {
    let original = original(record)?;
    let Some(value) = credentials::latest_successor(conn, record.pipeline_id).await? else {
        return Ok(original);
    };
    let current = StoredCredential::from_value(&value)?;
    same_context(&original, &current)?;
    Ok(current)
}

pub(crate) fn same_context(
    original: &StoredCredential,
    replacement: &StoredCredential,
) -> Result<(), CredentialError> {
    if original.subject != replacement.subject
        || original.context != replacement.context
        || original.context_hash != replacement.context_hash
        || replacement.context_hash != digest(&replacement.context)?
    {
        return Err(CredentialError::Forbidden);
    }
    Ok(())
}

/// Caller owns the original intent's FOR UPDATE lock and fresh authority permit.
pub(crate) async fn append(
    conn: &mut PgConnection,
    pipeline: Uuid,
    key: &str,
    request_hash: &str,
    predecessor: &str,
    replacement: &StoredCredential,
) -> Result<credentials::RenewalReadback, CredentialError> {
    if credentials::successor_used(conn, pipeline, &replacement.fingerprint).await? {
        return Err(CredentialError::Superseded);
    }
    credentials::insert_successor(
        conn,
        pipeline,
        key,
        request_hash,
        predecessor,
        &replacement.value()?,
    )
    .await?;
    credentials::find_renewal(conn, pipeline, key)
        .await?
        .ok_or(CredentialError::RenewalUnavailable)
}
