//! The persisted digest and original-request match for SDLC workspace receipts.

use cicd_domain::sdlc_workspace::{
    WorkspaceOperationMismatch, WorkspaceOperationReceipt, WorkspaceOperationRequest,
};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceOperationError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("project")]
    MissingProject,
    #[error("workspace operation")]
    MissingReceipt,
    #[error("forbidden")]
    Forbidden,
    #[error("database is unavailable")]
    Unavailable,
    #[error("SDLC workspace machine subject is not configured")]
    UnconfiguredOwner,
    #[error("bounded physical source observation timed out")]
    ObservationTimeout,
    #[error(transparent)]
    Mismatch(#[from] WorkspaceOperationMismatch),
    #[error(transparent)]
    Serialization(#[from] serde_json::Error),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub fn request_hash(request: &WorkspaceOperationRequest) -> Result<String, serde_json::Error> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(request)?)
    ))
}

pub fn matches_original_request(
    receipt: &WorkspaceOperationReceipt,
    original: Option<&WorkspaceOperationRequest>,
) -> Result<bool, serde_json::Error> {
    if original != Some(&receipt.request) {
        return Ok(false);
    }
    Ok(receipt.request_hash == request_hash(&receipt.request)?)
}
