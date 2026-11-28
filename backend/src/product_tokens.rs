//! Product credential storage and the restricted central owner reader are distinct.
use crate::api::ApiError;
use cicd_app::product_token::{ConfirmedPersonalToken, ProductTokenError};
use pdlc_auth_core::application_access_client::{ApplicationAccessClient, ApplicationAccessError};
use sqlx::PgPool;
use std::time::Duration;

static READER: tokio::sync::OnceCell<ApplicationAccessClient> = tokio::sync::OnceCell::const_new();

#[derive(Debug, thiserror::Error)]
pub(crate) enum OwnerReadError {
    #[error("current owner admission denied")]
    Forbidden,
    #[error("Current owner reader not configured")]
    NotConfigured,
    #[error("Current owner reader invalid")]
    InvalidReader,
    #[error("Current owner admission unavailable")]
    Unavailable,
}

pub(crate) async fn reader() -> Result<&'static ApplicationAccessClient, OwnerReadError> {
    READER
        .get_or_try_init(|| async {
            let issuer = std::env::var("CICD_AUTH__CENTRAL_ISSUER")
                .map_err(|_| OwnerReadError::NotConfigured)?;
            let jwks_uri = std::env::var("CICD_AUTH__CENTRAL_JWKS_URI")
                .map_err(|_| OwnerReadError::NotConfigured)?;
            let credential = std::env::var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_READER_TOKEN")
                .map_err(|_| OwnerReadError::NotConfigured)?;
            ApplicationAccessClient::new(&issuer, &jwks_uri, credential, Duration::from_secs(5))
                .map_err(|_| OwnerReadError::InvalidReader)
        })
        .await
}
fn store_error(error: ProductTokenError) -> ApiError {
    match error {
        ProductTokenError::Invalid => ApiError::unauthorized(),
        ProductTokenError::Denied => ApiError::forbidden(),
        ProductTokenError::Storage(error) => ApiError::internal(error),
    }
}
pub(crate) async fn authenticate(
    pool: &PgPool,
    token: &str,
) -> Result<ConfirmedPersonalToken, ApiError> {
    let local = cicd_app::product_token::lookup(pool, token)
        .await
        .map_err(store_error)?;
    let owner = current_owner(local.owner()).await?;
    local.confirm(owner).map_err(store_error)
}
/// Identity/admission read only. The caller must independently prove credential
/// custody and its immutable owner before using this result for an operation.
pub(crate) async fn current_owner(
    subject: uuid::Uuid,
) -> Result<pdlc_auth_core::application_access::VerifiedApplicationAccess, OwnerReadError> {
    if subject.is_nil() {
        return Err(OwnerReadError::Forbidden);
    }
    let mut owners = reader()
        .await?
        .resolve(&[subject])
        .await
        .map_err(|error| match error {
            ApplicationAccessError::Forbidden => OwnerReadError::Forbidden,
            _ => OwnerReadError::Unavailable,
        })?;
    owners.remove(&subject).ok_or(OwnerReadError::Forbidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unknown_owner_is_denied_before_reader_configuration() {
        assert!(matches!(
            current_owner(uuid::Uuid::nil()).await,
            Err(OwnerReadError::Forbidden)
        ));
    }
}
