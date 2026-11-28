//! Original credential proof shared by HTTP, Git and application commands.

use cicd_app::{auth::AccessClaims, product_token::ConfirmedPersonalToken};
use pdlc_auth_core::service_bridge::{
    ConfirmedSpaceRead, SpaceAdmissionClient, SpaceAdmissionError, VerifiedCentralToken,
};
use pdlc_shared::space_access::{CentralIdentity, SpaceRef};
use std::time::Instant;

#[derive(Debug, thiserror::Error)]
pub(crate) enum IdentityError {
    #[error("original credential does not grant this operation")]
    Forbidden,
    #[error("original credential expired")]
    Unauthorized,
    #[error(transparent)]
    Admission(#[from] SpaceAdmissionError),
}

/// Preserve the authenticated origin in memory; central PATs have no local token ID.
#[derive(Clone)]
pub(crate) struct VerifiedRequestIdentity {
    pub(crate) claims: AccessClaims,
    pub(crate) central: Option<VerifiedCentralToken>,
    pub(crate) product_personal: Option<ConfirmedPersonalToken>,
}
impl VerifiedRequestIdentity {
    pub(crate) fn original_deadline(&self) -> Result<Option<Instant>, IdentityError> {
        if let Some(source) = &self.central {
            if !source.lifetime.is_current() {
                return Err(IdentityError::Forbidden);
            }
            return Ok(source.lifetime.monotonic_deadline());
        }
        if let Some(source) = &self.product_personal {
            if !source.is_current() {
                return Err(IdentityError::Forbidden);
            }
            return Ok(Some(source.owner().monotonic_deadline()));
        }
        Ok(None)
    }
    pub(crate) fn space_identity(&self) -> Result<CentralIdentity, IdentityError> {
        self.original_deadline()?;
        if let Some(source) = &self.central {
            return Ok(CentralIdentity {
                issuer: source.issuer.clone(),
                subject: source.context.user_id.clone(),
            });
        }
        if let Some(source) = &self.product_personal {
            return Ok(CentralIdentity {
                issuer: source.owner().decision.issuer.clone(),
                subject: source.owner().decision.subject.clone(),
            });
        }
        Err(IdentityError::Forbidden)
    }
    pub(crate) async fn confirm_spaces(
        &self,
        client: &SpaceAdmissionClient,
        spaces: &[SpaceRef],
    ) -> Result<ConfirmedSpaceRead, IdentityError> {
        self.original_deadline()?;
        let result = if let Some(source) = &self.central {
            client
                .confirm_many_read(&crate::central_auth::BRIDGE, source, spaces)
                .await
        } else if let Some(source) = &self.product_personal {
            client
                .confirm_owner_many_read(
                    &crate::central_auth::BRIDGE,
                    source.owner(),
                    "ci-cd",
                    spaces,
                )
                .await
        } else {
            return Err(IdentityError::Forbidden);
        };
        result.map_err(IdentityError::from)
    }
    pub(crate) fn require_scope(&self, required: &str) -> Result<(), IdentityError> {
        self.original_deadline()?;
        if let Some(source) = self.central.as_ref() {
            if !source.lifetime.is_current() {
                return Err(IdentityError::Unauthorized);
            }
            let required = if source.is_human() {
                central_application_scope(required)
            } else {
                required
            };
            if source.context.session_id.is_none() && !source.context.has_scope(required) {
                return Err(IdentityError::Forbidden);
            }
        } else {
            // HTTP space adapters ask for the application service scope. Product
            // PATs retain their independent, exact API/Git scope vocabulary.
            let required = if self.product_personal.is_some() {
                match required {
                    "ci-cd:read" => "api:read",
                    "ci-cd:write" => "api:write",
                    other => other,
                }
            } else {
                required
            };
            if !bearer_token_has_scope(&self.claims, required) {
                return Err(IdentityError::Forbidden);
            }
        }
        Ok(())
    }

    /// Reject missing central PAT scopes before HTTP resolves project data.
    pub(crate) fn require_central_pat_scope(&self, required: &str) -> Result<(), IdentityError> {
        if self
            .central
            .as_ref()
            .is_some_and(|source| pdlc_auth_core::is_personal_token(&source.context.token))
        {
            self.require_scope(required)?;
        }
        Ok(())
    }
}

pub(crate) fn bearer_token_has_scope(claims: &AccessClaims, required_scope: &str) -> bool {
    // Only mapped human sessions are unscoped. Central PATs have no local id.
    if claims.token_id.is_none() && claims.token_scopes.is_empty() {
        return true;
    }
    let required_scope = if claims.token_id.is_none() {
        central_application_scope(required_scope)
    } else {
        required_scope
    };
    claims
        .token_scopes
        .iter()
        .any(|scope| scope == required_scope)
}

fn central_application_scope(required: &str) -> &str {
    match required {
        "api:read" | "git:read" => "ci-cd:read",
        "api:write" | "git:write" => "ci-cd:write",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn local_admin_pat_keeps_exact_scopes_and_has_no_central_identity() {
        let identity = VerifiedRequestIdentity {
            claims: AccessClaims {
                sub: Uuid::new_v4(),
                sid: None,
                service_account_name: None,
                token_id: Some(Uuid::new_v4()),
                token_project_id: None,
                token_scopes: vec!["api:read".into()],
                role: "admin".into(),
                ver: 0,
                iat: 1,
                exp: Some(i64::MAX),
            },
            central: None,
            product_personal: None,
        };

        assert!(identity.require_scope("api:read").is_ok());
        assert!(identity.require_central_pat_scope("api:write").is_ok());
        for scope in ["api:write", "git:read", "ci-cd:read"] {
            assert!(matches!(
                identity.require_scope(scope),
                Err(IdentityError::Forbidden)
            ));
        }
        assert!(matches!(
            identity.space_identity(),
            Err(IdentityError::Forbidden)
        ));
    }
}
