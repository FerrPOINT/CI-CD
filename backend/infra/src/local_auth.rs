//! PostgreSQL identities for password login and opaque bearer tokens.

use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(FromRow)]
pub struct PasswordAccount {
    pub id: Uuid,
    pub role: String,
    pub enabled: bool,
    pub token_version: i64,
    pub password_hash: String,
}

pub async fn password_account(
    pool: &PgPool,
    username: &str,
) -> Result<Option<PasswordAccount>, sqlx::Error> {
    sqlx::query_as(
        "SELECT u.id, u.role, u.enabled, u.token_version, c.password_hash FROM users u \
         JOIN user_credentials c ON c.user_id = u.id WHERE u.username = $1",
    )
    .bind(username)
    .fetch_optional(pool)
    .await
}

pub enum OpaqueTokenKind {
    ServiceAccount,
    StandaloneUser,
}

#[derive(FromRow)]
pub struct OpaqueTokenIdentity {
    pub id: Uuid,
    pub subject: Uuid,
    pub role: String,
    pub project_id: Option<Uuid>,
    pub scopes: Vec<String>,
    pub service_account_name: Option<String>,
}

pub async fn opaque_token_identity(
    pool: &PgPool,
    hash: &str,
    kind: OpaqueTokenKind,
) -> Result<Option<OpaqueTokenIdentity>, sqlx::Error> {
    let query = match kind {
        OpaqueTokenKind::ServiceAccount => {
            "SELECT t.id, sa.id AS subject, 'service_account' AS role, t.project_id, t.scopes, \
                    sa.name AS service_account_name \
             FROM api_tokens t JOIN service_accounts sa ON sa.id = t.service_account_id \
             WHERE t.token_hash = $1 AND t.principal_type = 'service_account' \
               AND sa.enabled AND t.revoked_at IS NULL \
               AND (t.expires_at IS NULL OR t.expires_at > now())"
        }
        OpaqueTokenKind::StandaloneUser => {
            "SELECT t.id, u.id AS subject, u.role, t.project_id, t.scopes, \
                    NULL::text AS service_account_name \
             FROM api_tokens t JOIN users u ON u.id = t.user_id \
             WHERE t.token_hash = $1 AND u.enabled \
               AND t.revoked_at IS NULL \
               AND (t.expires_at IS NULL OR t.expires_at > now())"
        }
    };
    let identity = sqlx::query_as::<_, OpaqueTokenIdentity>(query)
        .bind(hash)
        .fetch_optional(pool)
        .await?;
    if let Some(identity) = &identity {
        let _ = sqlx::query("UPDATE api_tokens SET last_used_at = now() WHERE id = $1")
            .bind(identity.id)
            .execute(pool)
            .await;
    }
    Ok(identity)
}
