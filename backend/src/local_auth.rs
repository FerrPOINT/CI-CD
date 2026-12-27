//! Forge-owned credentials for standalone sessions and service accounts.

use crate::{api::ApiError, platform::audit_user};
use cicd_app::auth::{self, AccessClaims, LoginRequest, TokenPair};
use cicd_infra::local_auth::{self as store, OpaqueTokenIdentity, OpaqueTokenKind};
use sqlx::PgPool;

pub(crate) async fn login(
    pool: Option<&PgPool>,
    secret: Option<&str>,
    input: LoginRequest,
) -> Result<(TokenPair, String), ApiError> {
    if std::env::var_os("CICD_AUTH__CENTRAL_JWKS_URI").is_some() {
        return Err(ApiError::forbidden());
    }
    crate::metrics::LOGIN_ATTEMPTS_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pool = pool.ok_or_else(ApiError::unavailable)?;
    let username = input.username.trim();
    let account = store::password_account(pool, username)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::unauthorized)?;
    let accepted =
        account.enabled && auth::verify_password(&account.password_hash, &input.password);
    let action = if accepted {
        "auth.login_success"
    } else {
        "auth.login_failed"
    };
    let _ = audit_user(pool, action, "user", account.id, Some(username), account.id).await;
    if !accepted {
        return Err(ApiError::unauthorized());
    }
    let refresh = auth::new_refresh_token();
    let csrf = auth::new_csrf_token();
    let csrf_hash = auth::hash_token(&csrf);
    let session_id = auth::create_session_with_csrf(
        pool,
        account.id,
        &auth::hash_token(&refresh),
        Some(&csrf_hash),
    )
    .await
    .map_err(ApiError::from)?;
    let mut pair = auth::issue_access_with_secret_version(
        account.id,
        &account.role,
        session_id,
        account.token_version,
        secret.ok_or_else(ApiError::unauthorized)?,
    )
    .map_err(|_| ApiError::unauthorized())?;
    pair.refresh_token = refresh;
    Ok((pair, csrf))
}

pub(crate) async fn bearer_identity(
    pool: &PgPool,
    auth_secret: &str,
    token: &str,
) -> Result<AccessClaims, ApiError> {
    let opaque_kind = opaque_token_kind(token);
    if crate::central_auth::application_policy_required()?
        && !matches!(opaque_kind, Some(OpaqueTokenKind::ServiceAccount))
    {
        return Err(ApiError::forbidden());
    }
    if let Some(kind) = opaque_kind {
        let identity = store::opaque_token_identity(pool, &auth::hash_token(token), kind)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::unauthorized)?;
        return Ok(opaque_claims(
            identity,
            time::OffsetDateTime::now_utc().unix_timestamp(),
        ));
    }

    if std::env::var_os("CICD_AUTH__CENTRAL_JWKS_URI").is_some() {
        return Err(ApiError::unauthorized());
    }
    let mut claims = auth::verify_access_with_secret(token, auth_secret)
        .map_err(|_| ApiError::unauthorized())?;
    let session_id = claims.sid.ok_or_else(ApiError::unauthorized)?;
    let current =
        auth::access_session_user_with_version(pool, session_id, claims.sub, Some(claims.ver))
            .await
            .map_err(|_| ApiError::unauthorized())?;
    claims.role = current.role;
    claims.ver = current.token_version;
    Ok(claims)
}

pub(crate) fn opaque_token_kind(token: &str) -> Option<OpaqueTokenKind> {
    if token.starts_with("forge_sat_") {
        Some(OpaqueTokenKind::ServiceAccount)
    } else if token.starts_with("cicd_") {
        Some(OpaqueTokenKind::StandaloneUser)
    } else {
        None
    }
}

fn opaque_claims(identity: OpaqueTokenIdentity, issued_at: i64) -> AccessClaims {
    AccessClaims {
        sub: identity.subject,
        sid: None,
        token_id: Some(identity.id),
        token_project_id: identity.project_id,
        token_scopes: identity.scopes,
        role: identity.role,
        ver: 0,
        iat: issued_at,
        exp: Some(issued_at + 900),
        service_account_name: identity.service_account_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn opaque_claims_keep_principal_role_and_exact_token_scope() {
        let subject = Uuid::new_v4();
        let token = Uuid::new_v4();
        let project = Uuid::new_v4();
        for (role, service_account_name) in [
            ("developer", None),
            ("service_account", Some("build-machine".to_owned())),
        ] {
            let claims = opaque_claims(
                OpaqueTokenIdentity {
                    id: token,
                    subject,
                    role: role.into(),
                    project_id: Some(project),
                    scopes: vec!["api:read".into()],
                    service_account_name: service_account_name.clone(),
                },
                123,
            );
            assert_eq!(claims.sub, subject);
            assert_eq!(claims.token_id, Some(token));
            assert_eq!(claims.token_project_id, Some(project));
            assert_eq!(claims.token_scopes, ["api:read"]);
            assert_eq!(claims.role, role);
            assert_eq!(claims.service_account_name, service_account_name);
            assert_eq!(claims.sid, None);
            assert_eq!(claims.ver, 0);
            assert_eq!(claims.iat, 123);
            assert_eq!(claims.exp, Some(1023));
        }
    }
}
