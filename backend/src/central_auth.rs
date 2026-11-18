//! Forge CI/CD wiring of the shared central-auth bridge.
//!
//! JWKS, current identity and lifetime validation live in
//! `pdlc_auth_core::service_bridge`; this file maps the central identity
//! to a local profile keyed by the immutable central subject.

use crate::auth::AccessClaims;
use pdlc_auth_core::AuthContext;
use pdlc_auth_core::service_bridge::ServiceBridge;
use sqlx::PgPool;
use uuid::Uuid;

/// Env prefix: CICD_AUTH__CENTRAL_{JWKS_URI,ISSUER,TIMEOUT_SECS}.
pub static BRIDGE: ServiceBridge = ServiceBridge::for_application("CICD_AUTH__CENTRAL", "ci-cd");

/// Token kind remains explicit even when synthetic local claims have no local token id.
pub(crate) fn personal_scope_allows(token: &str, scopes: &[String], method: &str) -> bool {
    !pdlc_auth_core::is_personal_token(token)
        || scopes.iter().any(|scope| {
            scope
                == if matches!(method, "GET" | "HEAD" | "OPTIONS") {
                    "ci-cd:read"
                } else {
                    "ci-cd:write"
                }
        })
}

/// One current SDK identity for human, machine and delegated authentication.
pub async fn try_verified_central(
    token: &str,
) -> Result<Option<pdlc_auth_core::service_bridge::VerifiedCentralToken>, crate::api::ApiError> {
    use pdlc_auth_core::service_bridge::VerifiedBridgeError;
    match BRIDGE.try_verified_token(token).await {
        Ok(actor) => Ok(Some(actor)),
        Err(VerifiedBridgeError::NotConfigured | VerifiedBridgeError::NotOurs) => Ok(None),
        Err(VerifiedBridgeError::Forbidden) => Err(crate::api::ApiError::forbidden()),
        Err(VerifiedBridgeError::Unavailable) => Err(crate::api::ApiError::service_unavailable(
            "Central Auth confirmation unavailable",
        )),
        Err(_) => Err(crate::api::ApiError::unauthorized()),
    }
}

/// Delegated effects require an original finite credential, not an untimed root
/// narrowed only by an operation proof. Grant and task binding remain with the caller.
pub(crate) async fn delegated_central(
    token: &str,
) -> Result<(AuthContext, std::time::Instant), crate::api::ApiError> {
    use crate::api::ApiError;
    if !pdlc_auth_core::is_personal_token(token) {
        return Err(ApiError::forbidden());
    }
    let verified = try_verified_central(token)
        .await?
        .ok_or_else(|| ApiError::service_unavailable("Central delegated identity unavailable"))?;
    let until = verified
        .lifetime
        .monotonic_deadline()
        .filter(|_| verified.lifetime.source_expires_at.is_some() && verified.lifetime.is_current())
        .ok_or_else(ApiError::forbidden)?;
    Ok((verified.context, until))
}

/// Resolves only by the immutable central subject; historical usernames stay
/// untouched even when they match a newly created central account.
pub async fn link_central_user(
    pool: &PgPool,
    verified: &pdlc_auth_core::service_bridge::VerifiedCentralToken,
) -> Result<AccessClaims, crate::api::ApiError> {
    if !verified.lifetime.is_current() {
        return Err(crate::api::ApiError::unauthorized());
    }
    let ctx = &verified.context;
    let personal = pdlc_auth_core::is_personal_token(&ctx.token);
    // Reject an unrelated/empty PAT before creating or touching its local user.
    if personal
        && !ctx
            .scopes
            .iter()
            .any(|scope| matches!(scope.as_str(), "ci-cd:read" | "ci-cd:write"))
    {
        return Err(crate::api::ApiError::forbidden());
    }
    if !matches!(
        verified.subject_role.as_deref(),
        Some(
            "member"
                | "user"
                | "operator"
                | "admin"
                | "platform_admin"
                | "platform_operator"
                | "editor"
                | "platform_editor"
        )
    ) || crate::namespace::registered_machine(&ctx.user_id)
        || crate::delegated_credentials::has_grant(ctx)
        || crate::delegated_credentials::configured_subject(&ctx.user_id)
    {
        return Err(crate::api::ApiError::forbidden());
    }
    let email = ctx
        .email
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if email.is_empty() {
        return Err(crate::api::ApiError::unauthorized());
    }
    if ctx.user_id.trim().is_empty() {
        return Err(crate::api::ApiError::unauthorized());
    }
    // An unchanged existing profile is a read; never queue every request behind
    // an unrelated user-row writer through INSERT ON CONFLICT.
    let existing: Option<(Uuid, String, bool)> =
        sqlx::query_as("SELECT id,role,enabled FROM users WHERE central_sub=$1")
            .bind(&ctx.user_id)
            .fetch_optional(pool)
            .await
            .map_err(crate::api::ApiError::internal)?;
    let (user_id, product_role, enabled) = if let Some(profile) = existing {
        profile
    } else {
        let mut tx = pool.begin().await.map_err(crate::api::ApiError::internal)?;
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO users(id,username,role,enabled,central_sub) VALUES($1,$2,'developer',true,$3) ON CONFLICT(central_sub) WHERE central_sub IS NOT NULL DO NOTHING")
            .bind(id).bind(format!("central-{}",id.simple())).bind(&ctx.user_id).execute(&mut *tx).await.map_err(crate::api::ApiError::internal)?;
        let profile: (Uuid, String, bool) =
            sqlx::query_as("SELECT id,role,enabled FROM users WHERE central_sub=$1")
                .bind(&ctx.user_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(crate::api::ApiError::internal)?;
        // A lock wait cannot turn an expired confirmation into committed JIT.
        if !verified.lifetime.is_current() || !profile.2 {
            return Err(crate::api::ApiError::unauthorized());
        }
        tx.commit().await.map_err(crate::api::ApiError::internal)?;
        profile
    };
    if !enabled || !verified.lifetime.is_current() {
        return Err(crate::api::ApiError::unauthorized());
    }
    if product_role == "service_account" || crate::authz::Role::parse(&product_role).is_none() {
        return Err(crate::api::ApiError::forbidden());
    }
    // Historical assignments remain data; only current Auth grants human authority.
    let effective_role = serving_human_role(
        application_policy_required()?,
        ctx.role.as_deref().or(verified.subject_role.as_deref()),
    )
    .to_owned();
    if !verified.lifetime.is_current() {
        return Err(crate::api::ApiError::unauthorized());
    }
    let now = chrono::Utc::now();
    Ok(AccessClaims {
        service_account_name: None,
        sub: user_id,
        sid: ctx
            .session_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        token_id: None,
        token_project_id: None,
        token_scopes: if personal {
            ctx.scopes.iter().cloned().collect()
        } else {
            Vec::new()
        },
        role: effective_role,
        ver: 0,
        iat: now.timestamp(),
        exp: Some(
            verified.lifetime.local_valid_until().ok_or_else(crate::api::ApiError::unauthorized)?,
        ),
    })
}

#[cfg(test)]
mod child_expiry_tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn child_introspection_http_requires_authoritative_expiry_on_same_identity_response() {
        use axum::{Json, Router, http::HeaderMap, http::Uri, routing::get, response::IntoResponse};
        use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering};

        const CHILD_PROCESS: &str = "FORGE_CHILD_INTROSPECTION_TEST_PROCESS";
        const SUBJECT: &str = "00000000-0000-0000-0000-000000000001";
        if std::env::var_os(CHILD_PROCESS).is_some() {
            let token = "sdlc_pat_fixture_valid";
            let current = try_verified_central(token).await.unwrap().unwrap();
            assert_eq!(current.context.user_id, SUBJECT);
            assert_eq!(
                current.context.email.as_deref(),
                Some("fixture@example.invalid")
            );
            assert_eq!(current.context.scopes.len(), 1);
            assert!(current.context.scopes.contains("ci-cd:read"));
            let (identity, until) = delegated_central(token).await.unwrap();
            assert_eq!(identity.user_id, current.context.user_id);
            assert_eq!(identity.email, current.context.email);
            assert_eq!(identity.scopes, current.context.scopes);
            assert_eq!(identity.token, token);
            assert!(until > Instant::now());
            for case in [
                "missing",
                "no_expiry",
                "no_observed",
                "expired",
                "null",
                "malformed",
            ] {
                assert!(
                    delegated_central(&format!("sdlc_pat_fixture_{case}"))
                        .await
                        .is_err(),
                    "{case}"
                );
            }
            let root = try_verified_central("sdlc_pat_fixture_persistent").await.unwrap().unwrap();
            assert_eq!(root.subject_role.as_deref(), Some("service_account"));
            assert_eq!(root.lifetime.source_expires_at, None);
            assert_eq!(root.lifetime.local_valid_until(), None);
            assert_eq!(root.lifetime.monotonic_deadline(), None);
            let clock = crate::git_host::GitDeadline::identity(&root);
            assert!(clock.current());
            assert_eq!(clock.valid_until().unwrap(), None);
            // A real preparation/request proof may narrow this operation, but
            // cannot mutate the underlying root credential into an expiring one.
            let proof = root.confirmation_validity().unwrap();
            assert_eq!(
                clock.cap_until(proof.valid_until).valid_until().unwrap().unwrap().timestamp(),
                proof.valid_until,
            );
            assert_eq!(root.lifetime.local_valid_until(), None);
            assert!(
                delegated_central("sdlc_pat_fixture_persistent")
                    .await
                    .is_err(),
                "Auth delegated child remains finite",
            );
            let dated = try_verified_central("sdlc_pat_fixture_dated_root").await.unwrap().unwrap();
            assert!(dated.lifetime.local_valid_until().is_some());
            assert!(crate::git_host::GitDeadline::identity(&dated).valid_until().unwrap().is_some());
            for case in ["human_no_bound", "root_missing_bound", "revoked_root"] {
                assert!(try_verified_central(&format!("sdlc_pat_fixture_{case}")).await.is_err(), "{case}");
            }
            return;
        }

        let identity_calls = Arc::new(AtomicUsize::new(0));
        let identity_count = identity_calls.clone();
        let router = Router::new()
            .route("/oidc/jwks", get(|| async { Json(json!({"keys":[]})) }))
            .route(
                "/auth/tokens/introspect",
                get(move |uri: Uri, headers: HeaderMap| {
                    let identity_count = identity_count.clone();
                    async move {
                        let mut wire = json!({"sub":SUBJECT,"email":"fixture@example.invalid",
                            "scopes":["ci-cd:read"],"display_name":"Fixture"});
                        assert_eq!(uri.query(), Some("include_lifetime=true"));
                        identity_count.fetch_add(1, Ordering::SeqCst);
                        let observed = chrono::Utc::now();
                        wire["observed_at"] = json!(observed);
                        wire["expires_at"] = json!(observed + chrono::Duration::seconds(30));
                        match headers.get("authorization").unwrap().to_str().unwrap() {
                            "Bearer sdlc_pat_fixture_missing" => {
                                wire.as_object_mut().unwrap().remove("expires_at");
                                wire.as_object_mut().unwrap().remove("observed_at");
                            }
                            "Bearer sdlc_pat_fixture_no_expiry" => {
                                wire.as_object_mut().unwrap().remove("expires_at");
                            }
                            "Bearer sdlc_pat_fixture_no_observed" => {
                                wire.as_object_mut().unwrap().remove("observed_at");
                            }
                            "Bearer sdlc_pat_fixture_expired" => {
                                wire["expires_at"] = json!(observed)
                            }
                            "Bearer sdlc_pat_fixture_null" => {
                                wire["observed_at"] = serde_json::Value::Null
                            }
                            "Bearer sdlc_pat_fixture_malformed" => {
                                wire["expires_at"] = json!("not-a-clock")
                            }
                            "Bearer sdlc_pat_fixture_persistent" => {
                                wire["subject_role"] = json!("service_account");
                                wire["expires_at"] = serde_json::Value::Null;
                            }
                            "Bearer sdlc_pat_fixture_dated_root" => {
                                wire["subject_role"] = json!("service_account");
                            }
                            "Bearer sdlc_pat_fixture_human_no_bound" => {
                                wire["subject_role"] = json!("user");
                                wire["expires_at"] = serde_json::Value::Null;
                            }
                            "Bearer sdlc_pat_fixture_root_missing_bound" => {
                                wire["subject_role"] = json!("service_account");
                                wire.as_object_mut().unwrap().remove("expires_at");
                            }
                            "Bearer sdlc_pat_fixture_revoked_root" => {
                                return axum::http::StatusCode::UNAUTHORIZED.into_response();
                            }
                            "Bearer sdlc_pat_fixture_valid" => (),
                            _ => panic!("unexpected fixture bearer"),
                        }
                        Json(wire).into_response()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let uri = format!(
            "http://{}/oidc/jwks?discard=this",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        // Isolate the SDK's env-configured OnceCell without mutating the test process env.
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "central_auth::child_expiry_tests::child_introspection_http_requires_authoritative_expiry_on_same_identity_response", "--nocapture"])
            .env(CHILD_PROCESS, "1")
            .env("CICD_AUTH__CENTRAL_JWKS_URI", uri)
            .env("CICD_AUTH__CENTRAL_TIMEOUT_SECS", "5")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(30), command.output()).await;
        server.abort();
        let output = output
            .expect("isolated introspection test timed out")
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(identity_calls.load(Ordering::SeqCst), 14);
    }
}

#[cfg(test)]
mod personal_scope_tests {
    use super::*;
    #[test]
    fn synthetic_central_pat_claims_do_not_turn_missing_local_token_id_into_git_write() {
        for token in ["sdlc_pat_synthetic", "pdlc_pat_synthetic"] {
            assert!(personal_scope_allows(token, &["ci-cd:read".into()], "GET"));
            assert!(!personal_scope_allows(
                token,
                &["ci-cd:read".into()],
                "POST"
            ));
            assert!(personal_scope_allows(
                token,
                &["ci-cd:write".into()],
                "POST"
            ));
            assert!(!personal_scope_allows(
                token,
                &["ci-cd:write".into()],
                "GET"
            ));
            assert!(!personal_scope_allows(token, &[], "POST"));
            assert!(!personal_scope_allows(token, &["api:write".into()], "POST"));
        }
        assert!(personal_scope_allows("browser-session", &[], "POST"));
    }
}

/// Keep the installed Auth-v1 serving contract until the operator activates
/// the complete application-access cohort. Never fall back after a required
/// policy denial; the bridge has already verified the live central identity.
fn serving_human_role(application_policy_required: bool, current: Option<&str>) -> &'static str {
    if application_policy_required {
        effective_human_role(current)
    } else {
        // Auth-v1 Forge intentionally admitted verified central humans as product
        // administrators (installed source a85442a7, central_auth.rs:203).
        // This changes no central role, account, grant, token or database row.
        "admin"
    }
}

/// Application assignment and historical product roles never create global administration.
fn effective_human_role(current: Option<&str>) -> &'static str {
    if current == Some("admin") {
        "admin"
    } else {
        "user"
    }
}

/// Independent from space policy; malformed deployment configuration fails closed.
pub(crate) fn application_policy_required() -> Result<bool, crate::api::ApiError> {
    match std::env::var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_REQUIRED") {
        Ok(value) if value == "true" => Ok(true),
        Ok(value) if value == "false" => Ok(false),
        Err(std::env::VarError::NotPresent) => Ok(false),
        _ => Err(crate::api::ApiError::service_unavailable(
            "Invalid application access requirement",
        )),
    }
}

#[cfg(test)]
mod product_role_confirmation_tests {
    use super::*;
    #[test]
    fn installed_auth_v1_and_required_policy_are_separate_serving_contracts() {
        for role in [Some("member"), Some("user"), Some("operator")] {
            assert_eq!(serving_human_role(false, role), "admin");
            assert_eq!(serving_human_role(true, role), "user");
        }
        assert_eq!(serving_human_role(true, Some("admin")), "admin");
        assert_eq!(serving_human_role(true, None), "user");
    }

    #[test]
    fn current_owner_role_is_independent_of_preserved_local_privileges() {
        for role in [
            None,
            Some("user"),
            Some("member"),
            Some("operator"),
            Some("platform_admin"),
            Some("unknown"),
        ] {
            assert_eq!(effective_human_role(role), "user");
        }
        assert_eq!(effective_human_role(Some("admin")), "admin");
    }
}
