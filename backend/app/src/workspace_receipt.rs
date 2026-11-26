//! The persisted digest and original-request match for SDLC workspace receipts.

use cicd_domain::sdlc_workspace::{WorkspaceOperationReceipt, WorkspaceOperationRequest};
use sha2::{Digest, Sha256};

pub fn request_hash(request: &WorkspaceOperationRequest) -> Result<String, serde_json::Error> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(request)?)))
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
