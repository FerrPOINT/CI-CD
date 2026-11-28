//! Bearer credential selection and verification shared by HTTP and Git.

use crate::{api::ApiError, central_auth, local_auth, request_identity::VerifiedRequestIdentity};
use cicd_infra::local_auth::OpaqueTokenKind;
use pdlc_auth_core::service_bridge::VerifiedCentralToken;
use sqlx::PgPool;

pub(crate) enum BearerCredential<'a> {
    Central(Box<VerifiedCentralToken>),
    ProductPersonal(&'a str),
    Local(&'a str),
}

impl<'a> BearerCredential<'a> {
    pub(crate) async fn classify(token: &'a str) -> Result<Self, ApiError> {
        match local_auth::opaque_token_kind(token) {
            Some(OpaqueTokenKind::StandaloneUser)
                if central_auth::application_policy_required()? =>
            {
                return Ok(Self::ProductPersonal(token));
            }
            Some(_) => return Ok(Self::Local(token)),
            None => {}
        }
        Ok(match central_auth::try_verified_central(token).await? {
            Some(verified) => Self::Central(Box::new(verified)),
            None => Self::Local(token),
        })
    }

    pub(crate) async fn verify(
        self,
        pool: &PgPool,
        auth_secret: &str,
    ) -> Result<VerifiedRequestIdentity, ApiError> {
        match self {
            Self::Central(verified) => Ok(VerifiedRequestIdentity {
                claims: central_auth::link_central_user(pool, &verified).await?,
                central: Some(*verified),
                product_personal: None,
            }),
            Self::ProductPersonal(token) => {
                let source = crate::product_tokens::authenticate(pool, token).await?;
                Ok(VerifiedRequestIdentity {
                    claims: source.claims().clone(),
                    central: None,
                    product_personal: Some(source),
                })
            }
            Self::Local(token) => Ok(VerifiedRequestIdentity {
                claims: local_auth::bearer_identity(pool, auth_secret, token).await?,
                central: None,
                product_personal: None,
            }),
        }
    }
}

pub(crate) async fn authenticate_bearer(
    pool: &PgPool,
    auth_secret: &str,
    token: &str,
) -> Result<VerifiedRequestIdentity, ApiError> {
    BearerCredential::classify(token)
        .await?
        .verify(pool, auth_secret)
        .await
}
