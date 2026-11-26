//! Native profile persistence plus the real fresh SDK HTTP verification path.
#[path = "support/git_pr_admission.rs"]
mod git_pr_admission;
#[path = "support/git_scope.rs"]
mod git_scope;
#[path = "support/git_space_admission.rs"]
mod git_space_admission;
#[path = "support/group_drain.rs"]
mod group_drain;
#[path = "support/pull_fixture.rs"]
mod pull_fixture;
#[path = "support/space_owner.rs"]
mod space_owner;
use axum::{Json, Router, routing::{get, post}};
use cicd::central_auth::{link_central_user, try_verified_central};
use pdlc_auth_core::application_access::{
    ApplicationAccessBatchV1, ApplicationAccessDecisionsV1, ApplicationAccessV1, HumanRole,
};
use sqlx::PgPool;
use std::sync::{Arc, RwLock};
use uuid::Uuid;
#[derive(Clone)]
struct Profile {
    subject: Uuid,
    role: String,
    expires_in: i64,
    scopes: Vec<&'static str>,
}
const OWNER_READER_TOKEN: &str = "forge-current-owner-reader-fixture";

fn application_access(issuer: String, subject: Uuid, role: HumanRole) -> ApplicationAccessV1 {
    let observed_at = chrono::Utc::now();
    ApplicationAccessV1 {
        schema_version: 1,
        issuer,
        subject: subject.to_string(),
        role,
        applications: vec!["ci-cd".into()],
        revision: 1,
        enforced: true,
        observed_at,
        expires_at: observed_at + chrono::Duration::seconds(60),
    }
}

async fn assert_current_role_for_each_policy_mode(
    pool: &PgPool,
    app: &Router,
    actor: &pdlc_auth_core::service_bridge::VerifiedCentralToken,
    expected_role: &str,
    expected_status: axum::http::StatusCode,
) {
    use tower::ServiceExt;
    for required in [None, Some("false"), Some("true")] {
        unsafe {
            match required {
                Some(value) => {
                    std::env::set_var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_REQUIRED", value)
                }
                None => std::env::remove_var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_REQUIRED"),
            }
        }
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::get("/api/v1/runners")
                    .header("authorization", format!("Bearer {}", actor.context.token))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(
            status,
            expected_status,
            "application policy mode {required:?} must not grant product administration: {}",
            String::from_utf8_lossy(&body)
        );
        assert_eq!(
            link_central_user(pool, actor).await.unwrap().role,
            expected_role,
            "current Auth role is independent of application policy mode"
        );
    }
}

#[tokio::test]
#[ignore = "requires owned forge_space_test PostgreSQL and isolated test process"]
async fn unified_central_profile_keeps_local_roles_and_rejects_machine_or_expired_identity() {
    let url = std::env::var("FORGE_SHARED_SPACE_TEST_DATABASE_URL").expect("owned test database");
    let root = PgPool::connect(&url).await.unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&root)
        .await
        .unwrap();
    assert_eq!(database, "forge_space_test");
    let schema = format!("forge_role_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&root)
        .await
        .unwrap();
    let own = schema.clone();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(3)
        .after_connect(move |connection, _| {
            let schema = own.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {schema}"))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .unwrap();
    cicd::migrations().await.unwrap().run(&pool).await.unwrap();
    let profile = Arc::new(RwLock::new(Profile {
        subject: Uuid::new_v4(),
        role: "user".into(),
        expires_in: 300,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    }));
    let expected = profile.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let issuer = origin.clone();
    let owner_issuer = origin.clone();
    let runner_owner = Uuid::new_v4();
    let router = Router::new()
        .route("/oidc/jwks", get(|| async { Json(serde_json::json!({"keys": []})) }))
        .route("/auth/tokens/introspect", get(move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
            let profile = expected.read().unwrap().clone();
            let issuer = issuer.clone();
            async move {
                assert!(uri.query().is_none(), "one current introspection contract");
                assert_eq!(headers["authorization"], "Bearer pdlc_pat_fixture_product_roles");
                let observed_at = chrono::Utc::now();
                if profile.role == "service_account"
                    && cicd::namespace::registered_machine(&profile.subject.to_string())
                {
                    return Json(serde_json::json!({
                        "sub": profile.subject, "subject_kind": "service",
                        "scopes": profile.scopes, "observed_at": observed_at, "expires_at": null,
                    }));
                }
                let access = (profile.role != "service_account").then(|| {
                    let role = if profile.role == "admin" { HumanRole::Admin } else { HumanRole::User };
                    application_access(issuer, profile.subject, role)
                });
                Json(serde_json::json!({
                    "sub": profile.subject, "email": "fixture@example.test",
                    "subject_kind": if profile.role == "service_account" { "agent" } else { "human" },
                    "subject_role": profile.role, "scopes": profile.scopes,
                    "observed_at": observed_at,
                    "expires_at": observed_at + chrono::Duration::seconds(profile.expires_in),
                    "application_access": access,
                }))
            }
        }))
        .route(
            "/auth/access/decisions",
            post(move |headers: axum::http::HeaderMap, Json(batch): Json<ApplicationAccessBatchV1>| {
                let issuer = owner_issuer.clone();
                async move {
                    assert_eq!(headers["authorization"], format!("Bearer {OWNER_READER_TOKEN}"));
                    assert_eq!(batch.schema_version, 1);
                    assert_eq!(batch.subjects, vec![runner_owner]);
                    Json(ApplicationAccessDecisionsV1 {
                        schema_version: 1,
                        decisions: vec![application_access(issuer, runner_owner, HumanRole::User)],
                    })
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    unsafe {
        std::env::set_var("CICD_AUTH__CENTRAL_JWKS_URI", format!("{origin}/oidc/jwks"));
        std::env::set_var("CICD_AUTH__CENTRAL_ISSUER", &origin);
        std::env::set_var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_REQUIRED", "true");
        std::env::set_var("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_READER_TOKEN", OWNER_READER_TOKEN);
    }
    profile.write().unwrap().role = "member".into();
    assert!(
        try_verified_central("pdlc_pat_fixture_product_roles").await.is_err(),
        "retired owner role must not authenticate as a current human"
    );
    profile.write().unwrap().role = "user".into();
    let actor = try_verified_central("pdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    let central = profile.read().unwrap().subject;
    let local = Uuid::new_v4();
    sqlx::query("INSERT INTO users(id,username,role,enabled,central_sub) VALUES($1,'Preserved user','viewer',true,$2)").bind(local).bind(central.to_string()).execute(&pool).await.unwrap();
    let role_app = cicd::api::app_with_git_and_auth_secret(
        Some(pool.clone()),
        cicd::git_host::GitConfig::default(),
        Some("fixture-current-role-secret".into()),
    );
    for role in ["viewer", "developer", "maintainer", "admin"] {
        sqlx::query("UPDATE users SET role=$1 WHERE id=$2")
            .bind(role)
            .bind(local)
            .execute(&pool)
            .await
            .unwrap();
        if matches!(role, "admin" | "maintainer") {
            sqlx::query("INSERT INTO forge_confirmed_user_roles(user_id,role,provenance) VALUES($1,$2,'Explicit native role fixture') ON CONFLICT(user_id) DO UPDATE SET role=EXCLUDED.role")
                .bind(local).bind(role).execute(&pool).await.unwrap();
        }
        assert_current_role_for_each_policy_mode(
            &pool,
            &role_app,
            &actor,
            "user",
            axum::http::StatusCode::FORBIDDEN,
        )
        .await;
        let claims = link_central_user(&pool, &actor).await.unwrap();
        assert_eq!(
            claims.sub, local,
            "immutable subject retains the existing random local UUID"
        );
        assert_eq!(
            claims.role, "user",
            "only current central role grants authority; local assignments remain data"
        );
        assert_eq!(
            claims.exp,
            actor.lifetime.local_valid_until(),
            "local claims cannot outlive the original token"
        );
        let stored: (String, String) =
            sqlx::query_as("SELECT username,role FROM users WHERE id=$1")
                .bind(local)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored, ("Preserved user".into(), role.into()));
    }
    let row_lock = pool.begin().await.unwrap();
    let mut row_lock = row_lock;
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
        .bind(local)
        .execute(&mut *row_lock)
        .await
        .unwrap();
    let unchanged = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        link_central_user(&pool, &actor),
    )
    .await
    .expect("existing profile mapping must remain a read")
    .unwrap();
    assert_eq!(unchanged.sub, local);
    row_lock.rollback().await.unwrap();
    // Unknown historical SSO privilege is retained as data, not current authority.
    sqlx::query("DELETE FROM forge_confirmed_user_roles WHERE user_id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(link_central_user(&pool, &actor).await.unwrap().role, "user");
    let stored: String = sqlx::query_scalar("SELECT role FROM users WHERE id=$1")
        .bind(local)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        stored, "admin",
        "do not rewrite unknown assignments to repair authority"
    );
    sqlx::query("INSERT INTO forge_confirmed_user_roles(user_id,role,provenance) VALUES($1,'admin','Explicit preserved assignment')").bind(local).execute(&pool).await.unwrap();
    assert_eq!(link_central_user(&pool, &actor).await.unwrap().role, "user");
    sqlx::query("UPDATE users SET role='viewer' WHERE id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    let markers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM forge_confirmed_user_roles WHERE user_id=$1")
            .bind(local)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(markers, 0, "role changes retire old confirmation");
    // Current central admin grants administration without rewriting local history.
    profile.write().unwrap().role = "admin".into();
    sqlx::query("UPDATE users SET role='viewer' WHERE id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    let platform_admin = try_verified_central("pdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    assert_current_role_for_each_policy_mode(
        &pool,
        &role_app,
        &platform_admin,
        "admin",
        axum::http::StatusCode::OK,
    )
    .await;
    assert_eq!(
        link_central_user(&pool, &platform_admin)
            .await
            .unwrap()
            .role,
        "admin"
    );
    sqlx::query("UPDATE users SET enabled=false WHERE id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        link_central_user(&pool, &platform_admin).await.is_err(),
        "SSO cannot re-enable the local profile"
    );
    let machine = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: machine,
        role: "service_account".into(),
        expires_in: 300,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let machine = try_verified_central("pdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    assert!(link_central_user(&pool, &machine).await.is_err());
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE central_sub=$1")
        .bind(&machine.context.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "machine authentication cannot JIT a human profile");
    let fresh = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: fresh,
        role: "user".into(),
        expires_in: 300,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let fresh = try_verified_central("pdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        link_central_user(&pool, &fresh).await.unwrap().role,
        "user",
        "new shadow profiles do not create a third human role or administration"
    );
    let expired = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: expired,
        role: "user".into(),
        expires_in: 2,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let expired = try_verified_central("pdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    assert!(link_central_user(&pool, &expired).await.is_err());
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE central_sub=$1")
        .bind(&expired.context.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "expired authority cannot create a profile");
    let waiting_subject = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: waiting_subject,
        role: "user".into(),
        expires_in: 2,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let waiting_proof = try_verified_central("pdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    let mut table_lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE users IN SHARE MODE")
        .execute(&mut *table_lock)
        .await
        .unwrap();
    let writer_pool = pool.clone();
    let waiting =
        tokio::spawn(async move { link_central_user(&writer_pool, &waiting_proof).await });
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    table_lock.commit().await.unwrap();
    assert!(
        waiting.await.unwrap().is_err(),
        "expired JIT cannot succeed after its INSERT lock wait"
    );
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE central_sub=$1")
        .bind(waiting_subject.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        n, 0,
        "late JIT INSERT is rolled back, not just hidden by an error response"
    );
    git_scope::verify(&pool, profile.clone()).await;
    space_owner::verify(&pool, profile.clone(), runner_owner).await;
    group_drain::verify(&pool, runner_owner).await;
    server.abort();
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&root)
        .await
        .unwrap();
    root.close().await;
}
