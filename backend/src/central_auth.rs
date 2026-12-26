//! Forge CI/CD wiring of the shared central-auth bridge.
//!
//! JWKS, current identity and lifetime validation live in
//! `pdlc_auth_core::service_bridge`; this file maps the central identity
//! to a local profile keyed by the immutable central subject.

use cicd_app::auth::AccessClaims;
use pdlc_auth_core::AuthContext;
use pdlc_auth_core::service_bridge::{ServiceBridge, VerifiedSubjectKind};
use sqlx::PgPool;
use uuid::Uuid;

/// Env prefix: CICD_AUTH__CENTRAL_{JWKS_URI,ISSUER,TIMEOUT_SECS}.
pub static BRIDGE: ServiceBridge = ServiceBridge::for_application("CICD_AUTH__CENTRAL", "ci-cd");

#[derive(Debug, thiserror::Error)]
pub enum VerificationError {
    #[error("Central Auth denied the requested identity")]
    Forbidden,
    #[error("Central Auth confirmation unavailable")]
    Unavailable,
    #[error("Central Auth did not verify the credential")]
    Unauthorized,
    #[error("Central delegated identity unavailable")]
    DelegatedUnavailable,
}

/// One current SDK identity for human, machine and delegated authentication.
pub async fn try_verified_central(
    token: &str,
) -> Result<Option<pdlc_auth_core::service_bridge::VerifiedCentralToken>, VerificationError> {
    use pdlc_auth_core::service_bridge::VerifiedBridgeError;
    match BRIDGE.try_verified_token(token).await {
        Ok(actor) => Ok(Some(actor)),
        Err(VerifiedBridgeError::NotConfigured | VerifiedBridgeError::NotOurs) => Ok(None),
        Err(VerifiedBridgeError::Forbidden) => Err(VerificationError::Forbidden),
        Err(VerifiedBridgeError::Unavailable) => Err(VerificationError::Unavailable),
        Err(_) => Err(VerificationError::Unauthorized),
    }
}

/// Delegated effects require an original finite credential, not an untimed root
/// narrowed only by an operation proof. Grant and task binding remain with the caller.
pub(crate) async fn delegated_central(
    token: &str,
) -> Result<(AuthContext, std::time::Instant), VerificationError> {
    if !pdlc_auth_core::is_personal_token(token) {
        return Err(VerificationError::Forbidden);
    }
    let verified = try_verified_central(token)
        .await?
        .ok_or(VerificationError::DelegatedUnavailable)?;
    if verified.subject_kind != VerifiedSubjectKind::Agent {
        return Err(VerificationError::Forbidden);
    }
    let until = verified
        .lifetime
        .monotonic_deadline()
        .filter(|_| verified.lifetime.source_expires_at.is_some() && verified.lifetime.is_current())
        .ok_or(VerificationError::Forbidden)?;
    Ok((verified.context, until))
}

/// Resolves only by the immutable central subject; historical usernames stay
/// untouched even when they match a newly created central account.
pub async fn link_central_user(
    pool: &PgPool,
    verified: &pdlc_auth_core::service_bridge::VerifiedCentralToken,
) -> Result<AccessClaims, crate::api::ApiError> {
    let ctx = &verified.context;
    if !verified.is_human()
        || crate::namespace::registered_machine(&ctx.user_id)
        || crate::delegated_credentials::has_grant(ctx)
        || crate::delegated_credentials::configured_subject(&ctx.user_id)
    {
        return Err(crate::api::ApiError::forbidden());
    }
    if !verified.lifetime.is_current() {
        return Err(crate::api::ApiError::unauthorized());
    }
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
    if product_role == "service_account" || cicd_app::Role::parse(&product_role).is_none() {
        return Err(crate::api::ApiError::forbidden());
    }
    // Historical assignments remain data; only current Auth grants human authority.
    let effective_role =
        effective_human_role(ctx.role.as_deref().or(verified.subject_role.as_deref())).to_owned();
    if !verified.lifetime.is_current() {
        return Err(crate::api::ApiError::unauthorized());
    }
    let now = time::OffsetDateTime::now_utc();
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
        iat: now.unix_timestamp(),
        exp: Some(
            verified
                .lifetime
                .local_valid_until()
                .ok_or_else(crate::api::ApiError::unauthorized)?,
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
        use axum::{
            Json, Router, http::HeaderMap, http::Uri, response::IntoResponse, routing::get,
        };
        use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering};

        const CHILD_PROCESS: &str = "FORGE_CHILD_INTROSPECTION_TEST_PROCESS";
        const SUBJECT: &str = "00000000-0000-0000-0000-000000000001";
        if std::env::var_os(CHILD_PROCESS).is_some() {
            let token = "pdlc_pat_fixture_valid";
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
                "finite_service",
            ] {
                assert!(
                    delegated_central(&format!("pdlc_pat_fixture_{case}"))
                        .await
                        .is_err(),
                    "{case}"
                );
            }
            let root = try_verified_central("pdlc_pat_fixture_persistent")
                .await
                .unwrap()
                .unwrap();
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
                clock
                    .cap_until(proof.valid_until)
                    .valid_until()
                    .unwrap()
                    .unwrap()
                    .unix_timestamp(),
                proof.valid_until,
            );
            assert_eq!(root.lifetime.local_valid_until(), None);
            assert!(
                delegated_central("pdlc_pat_fixture_persistent")
                    .await
                    .is_err(),
                "Auth delegated child remains finite",
            );
            let dated = try_verified_central("pdlc_pat_fixture_dated_root")
                .await
                .unwrap()
                .unwrap();
            assert!(dated.lifetime.local_valid_until().is_some());
            assert!(
                crate::git_host::GitDeadline::identity(&dated)
                    .valid_until()
                    .unwrap()
                    .is_some()
            );
            for case in ["human_no_bound", "root_missing_bound", "revoked_root"] {
                assert!(
                    try_verified_central(&format!("pdlc_pat_fixture_{case}"))
                        .await
                        .is_err(),
                    "{case}"
                );
            }
            use crate::authentication::BearerCredential;
            use tower::ServiceExt;
            assert!(matches!(
                BearerCredential::classify("forge_sat_fixture")
                    .await
                    .unwrap(),
                BearerCredential::Local("forge_sat_fixture")
            ));
            assert!(matches!(
                BearerCredential::classify("cicd_fixture").await.unwrap(),
                BearerCredential::Local("cicd_fixture")
                    | BearerCredential::ProductPersonal("cicd_fixture")
            ));
            for (mode, denied) in [("read", "write"), ("write", "read")] {
                let source = try_verified_central(&format!("pdlc_pat_fixture_human_{mode}"))
                    .await
                    .unwrap()
                    .unwrap();
                let identity = crate::request_identity::VerifiedRequestIdentity {
                    claims: AccessClaims {
                        sub: SUBJECT.parse().unwrap(),
                        sid: None,
                        service_account_name: None,
                        token_id: None,
                        token_project_id: None,
                        token_scopes: source.context.scopes.iter().cloned().collect(),
                        role: "user".into(),
                        ver: 0,
                        iat: 1,
                        exp: source.lifetime.local_valid_until(),
                    },
                    central: Some(source),
                    product_personal: None,
                };
                assert!(
                    identity
                        .require_central_pat_scope(&format!("api:{mode}"))
                        .is_ok()
                );
                assert!(
                    identity
                        .require_central_pat_scope(&format!("api:{denied}"))
                        .is_err()
                );
                assert!(identity.require_scope(&format!("git:{mode}")).is_ok());
                assert!(identity.require_scope(&format!("git:{denied}")).is_err());
            }
            let pool = sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://fixture@127.0.0.1/forge")
                .unwrap();
            let secret = "fixture-secret";
            assert!(matches!(
                crate::authentication::authenticate_bearer(&pool, secret, token).await,
                Err(error) if error.status == axum::http::StatusCode::FORBIDDEN
            ));
            let app = crate::api::app_with_auth_secret(Some(pool), Some(secret.to_owned()));
            for (authorization, status) in [
                (
                    "bearer  pdlc_pat_fixture_valid ",
                    axum::http::StatusCode::FORBIDDEN,
                ),
                ("bearer cicd_fixture", axum::http::StatusCode::UNAUTHORIZED),
                (
                    "bearer forge_sat_fixture",
                    axum::http::StatusCode::UNAUTHORIZED,
                ),
            ] {
                let request = axum::http::Request::builder()
                    .uri("/api/v1/projects")
                    .header("authorization", authorization)
                    .body(axum::body::Body::empty())
                    .unwrap();
                assert_eq!(app.clone().oneshot(request).await.unwrap().status(), status);
            }
            let repository = "00000000-0000-0000-0000-000000000003";
            let request = axum::http::Request::builder()
                .uri(format!(
                    "/api/v1/background/runs/{SUBJECT}/repositories/{repository}/blob?branch=refs%2Fheads%2Fmain&path=README.md"
                ))
                .header("authorization", "Bearer pdlc_pat_fixture_background")
                .body(axum::body::Body::empty())
                .unwrap();
            let response = crate::api::app(None).oneshot(request).await.unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(error["error"]["code"], "authority_expired");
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
                        let mut wire = json!({"sub":SUBJECT,"subject_kind":"agent","email":"fixture@example.invalid",
                            "subject_role":"service_account","scopes":["ci-cd:read"],"display_name":"Fixture"});
                        assert!(uri.query().is_none());
                        identity_count.fetch_add(1, Ordering::SeqCst);
                        let observed = time::OffsetDateTime::now_utc();
                        wire["observed_at"] = json!(observed.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"));
                        wire["expires_at"] = json!((observed + time::Duration::seconds(30)).format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"));
                        match headers.get("authorization").unwrap().to_str().unwrap() {
                            "Bearer pdlc_pat_fixture_missing" => {
                                wire.as_object_mut().unwrap().remove("expires_at");
                                wire.as_object_mut().unwrap().remove("observed_at");
                            }
                            "Bearer pdlc_pat_fixture_no_expiry" => {
                                wire.as_object_mut().unwrap().remove("expires_at");
                            }
                            "Bearer pdlc_pat_fixture_no_observed" => {
                                wire.as_object_mut().unwrap().remove("observed_at");
                            }
                            "Bearer pdlc_pat_fixture_expired" => {
                                wire["expires_at"] = json!(observed.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"))
                            }
                            "Bearer pdlc_pat_fixture_null" => {
                                wire["observed_at"] = serde_json::Value::Null
                            }
                            "Bearer pdlc_pat_fixture_malformed" => {
                                wire["expires_at"] = json!("not-a-clock")
                            }
                            "Bearer pdlc_pat_fixture_persistent" => {
                                wire["expires_at"] = serde_json::Value::Null;
                            }
                            "Bearer pdlc_pat_fixture_dated_root" => (),
                            "Bearer pdlc_pat_fixture_background" => {
                                wire["scopes"] = json!(["ci-cd:background:read"]);
                                wire["expires_at"] = json!((observed + time::Duration::seconds(1)).format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"));
                            }
                            "Bearer pdlc_pat_fixture_human_no_bound" => {
                                wire["subject_kind"] = json!("human");
                                wire["subject_role"] = json!("user");
                                wire["expires_at"] = serde_json::Value::Null;
                            }
                            "Bearer pdlc_pat_fixture_human_read" => {
                                wire["subject_kind"] = json!("human");
                                wire["subject_role"] = json!("user");
                            }
                            "Bearer pdlc_pat_fixture_human_write" => {
                                wire["subject_kind"] = json!("human");
                                wire["subject_role"] = json!("user");
                                wire["scopes"] = json!(["ci-cd:write"]);
                            }
                            "Bearer pdlc_pat_fixture_root_missing_bound" => {
                                wire.as_object_mut().unwrap().remove("expires_at");
                            }
                            "Bearer pdlc_pat_fixture_finite_service" => {
                                wire["subject_kind"] = json!("service");
                                let fields = wire.as_object_mut().unwrap();
                                for field in ["email", "display_name", "subject_role"] {
                                    fields.remove(field);
                                }
                            }
                            "Bearer pdlc_pat_fixture_revoked_root" => {
                                return axum::http::StatusCode::UNAUTHORIZED.into_response();
                            }
                            "Bearer pdlc_pat_fixture_valid" => (),
                            _ => panic!("unexpected fixture bearer"),
                        }
                        Json(wire).into_response()
                    }
                }),
            )
            .route(
                "/internal/background/v1/runs/{run}",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    axum::http::StatusCode::NOT_FOUND
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let uri = format!("{root}/oidc/jwks?discard=this");
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        // Isolate the SDK's env-configured OnceCell without mutating the test process env.
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "central_auth::child_expiry_tests::child_introspection_http_requires_authoritative_expiry_on_same_identity_response", "--nocapture"])
            .env(CHILD_PROCESS, "1")
            .env("CICD_AUTH__CENTRAL_JWKS_URI", uri)
            .env("CICD_AUTH__CENTRAL_TIMEOUT_SECS", "5")
            .env("CICD_BACKGROUND__FLEET_URL", &root)
            .env("CICD_BACKGROUND__FLEET_READER_TOKEN", "fixture-reader")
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
        // Eighteen original checks plus two human PAT scope checks.
        assert_eq!(identity_calls.load(Ordering::SeqCst), 20);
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

#[derive(Debug, thiserror::Error)]
#[error("Invalid application access requirement")]
pub(crate) struct InvalidApplicationPolicy;

/// Independent from space policy; malformed deployment configuration fails closed.
pub(crate) fn application_policy_required() -> Result<bool, InvalidApplicationPolicy> {
    match std::env::var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_REQUIRED") {
        Ok(value) if value == "true" => Ok(true),
        Ok(value) if value == "false" => Ok(false),
        Err(std::env::VarError::NotPresent) => Ok(false),
        _ => Err(InvalidApplicationPolicy),
    }
}

#[cfg(test)]
mod product_role_confirmation_tests {
    use super::*;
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
