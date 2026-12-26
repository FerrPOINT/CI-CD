//! Real-DB integration tests (TEST_PLAN §real-DB level).
//!
//! Requires a running test-compose PostgreSQL:
//!   docker compose -f backend/docker-compose.test.yml up -d postgres-test
//!   CICD_TEST_DATABASE_URL=postgres://forge_owner:...@postgres-test:5432/forge_test_cicd
//! Every test gets its own PostgreSQL schema: `test_pool()` creates a
//! UUID-named schema, runs the full migration chain inside it and pins the
//! pool `search_path` to it, so tests are fully isolated and can run in
//! parallel. The disposable test database is removed after the suite.

#![cfg(feature = "integration")]

#[path = "support/pull_fixture.rs"]
mod pull_fixture;

#[path = "support/pipeline_recipe_fixture.rs"]
mod pipeline_recipe_fixture;
#[path = "support/pipeline_reports.rs"]
mod pipeline_reports;

#[path = "support/runner_dispatch_grant.rs"]
mod runner_dispatch_grant;

use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use base64::Engine;
use pdlc_shared::space_lifecycle::DesiredSpaceState;
use pipeline_recipe_fixture::{commit_pipeline_recipe, run_git};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use std::str::FromStr;
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;
#[path = "support/fixture_cleanup.rs"]
mod fixture_cleanup;
#[path = "support/repository_sync.rs"]
mod repository_sync;

#[cfg(unix)]
#[path = "support/repository_sync_auth.rs"]
mod repository_sync_auth;

#[path = "support/sdlc_workspace.rs"]
mod sdlc_workspace;

#[cfg(unix)]
#[path = "support/task_pipeline_http.rs"]
mod task_pipeline_http;

#[path = "support/task_pipeline_migration.rs"]
mod task_pipeline_migration;

#[path = "support/current_repository_name.rs"]
mod current_repository_name;

#[path = "support/current_space_group_migration.rs"]
mod current_space_group_migration;
#[path = "support/repository_browsing.rs"]
mod repository_browsing;

#[path = "support/space_group_fixture.rs"]
mod space_group_fixture;

#[path = "support/task_credential_successor_migration.rs"]
mod task_credential_successor_migration;

#[cfg(unix)]
#[path = "support/git_sat_receive.rs"]
mod git_sat_receive;

#[cfg(unix)]
#[path = "support/pull_merge_fencing.rs"]
mod pull_merge_fencing;

#[path = "support/unified_cicd.rs"]
mod unified_cicd;

#[cfg(unix)]
#[path = "support/git_platform_pat.rs"]
mod git_platform_pat;

type CanceledExternalLeaseState = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<time::OffsetDateTime>,
    Option<time::OffsetDateTime>,
);

type RequeuedExternalLeaseState = (
    String,
    String,
    String,
    Option<Uuid>,
    Option<time::OffsetDateTime>,
    String,
    Option<String>,
);

type NotificationPolicyState = (
    Uuid,
    String,
    String,
    bool,
    i32,
    i32,
    i32,
    String,
    Vec<String>,
);

async fn test_pool() -> sqlx::PgPool {
    pull_fixture::configure_fixture_environment();
    test_pool_in_schema(&format!("it_{}", Uuid::new_v4().simple())).await
}

/// Connects with `search_path` pinned to a fresh per-test schema and runs the
/// full migration chain inside it. Each test is isolated; the test database
/// owner removes the database after the suite.
async fn test_pool_in_schema(schema: &str) -> sqlx::PgPool {
    let url = std::env::var("CICD_TEST_DATABASE_URL")
        .expect("CICD_TEST_DATABASE_URL must point at the test-compose PostgreSQL");

    // Create the schema from an admin connection.
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connect to test database for schema setup");
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await
        .expect("drop stale test schema");
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .expect("create test schema");
    admin.close().await;

    // Connect with search_path pinned to the per-test schema.
    let options = sqlx::postgres::PgConnectOptions::from_str(&url)
        .expect("parse test database URL")
        .options([("search_path", schema)]);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .expect("connect to test schema");

    // Apply migrations (idempotent; also validates the migration chain).
    cicd::migrations()
        .await
        .expect("load migrations")
        .run(&pool)
        .await
        .expect("run migrations");

    pool
}

async fn authenticated_app(pool: sqlx::PgPool) -> axum::Router {
    authenticated_app_with_git(pool, cicd::git_host::GitConfig::default()).await
}

async fn authenticated_app_with_git(
    pool: sqlx::PgPool,
    git: cicd::git_host::GitConfig,
) -> axum::Router {
    authenticated_app_with_running(pool, git, None).await
}

async fn authenticated_app_with_running(
    pool: sqlx::PgPool,
    git: cicd::git_host::GitConfig,
    running: Option<cicd::runner::RunningJobs>,
) -> axum::Router {
    let user_id = Uuid::new_v4();
    let username = format!("it-api-user-{}", user_id.simple());
    let password = "IntegrationPass1!";
    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert API test user");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(cicd_app::auth::hash_password(password).expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert API test credential");

    let config = cicd::config::RuntimeConfig::from_env_for_app()
        .expect("valid integration config")
        .with_auth_secret(Some(format!("api-test-secret-{user_id}")));
    let app = cicd::api::app_with_git_and_config(Some(pool), git, running, config)
        .expect("build authenticated integration router");
    let token = login_access_token(app.clone(), &username, password).await;
    let authorization = axum::http::HeaderValue::from_str(&format!("Bearer {token}"))
        .expect("valid API test token");
    app.layer(axum::middleware::from_fn(
        move |mut request: Request<Body>, next: axum::middleware::Next| {
            let authorization = authorization.clone();
            async move {
                if !request
                    .headers()
                    .contains_key(axum::http::header::AUTHORIZATION)
                {
                    request
                        .headers_mut()
                        .insert(axum::http::header::AUTHORIZATION, authorization);
                }
                next.run(request).await
            }
        },
    ))
}

#[tokio::test]
async fn migrations_apply_and_reapply_idempotently() {
    let pool = test_pool().await;
    // Second run must be a no-op.
    cicd::migrations()
        .await
        .expect("load migrations")
        .run(&pool)
        .await
        .expect("re-run migrations idempotently");
}

#[tokio::test]
async fn readiness_reports_database_and_migrations() {
    let pool = test_pool().await;
    let app = cicd::api::app(Some(pool));
    let response = app
        .oneshot(
            Request::get("/api/v1/readiness")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response_json(response).await;
    assert_eq!(body["status"], "ready");
    assert_eq!(body["service"], "cicd");
    assert_eq!(body["database"], "ok");
    assert_eq!(body["migrations"]["status"], "ok");
    assert!(
        body["migrations"]["latest_required_version"]
            .as_i64()
            .unwrap()
            >= 16
    );
    assert_eq!(
        body["migrations"]["latest_applied_version"],
        body["migrations"]["latest_required_version"]
    );
    assert_eq!(
        body["migrations"]["pending_versions"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        body["migrations"]["checksum_mismatches"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn manual_runner_inventory_registers_lists_and_deletes_without_heartbeat_access() {
    let pool = test_pool().await;
    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runners")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"name":" inventory-qa ","tags":["linux"]}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let created = response_json(response).await;
    assert_eq!(created["name"], "inventory-qa");
    assert_eq!(created["status"], "offline");
    assert!(created["last_seen_at"].is_null());

    let runner_id = created["id"].as_str().expect("runner id");
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runners/{runner_id}/heartbeat"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"status":"online"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = app
        .clone()
        .oneshot(Request::get("/api/v1/runners").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listed = response_json(response).await;
    let unchanged = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|runner| runner["id"] == runner_id)
        .expect("registered runner remains in inventory");
    assert_eq!(unchanged["status"], "offline");
    assert!(unchanged["last_seen_at"].is_null());

    let path = format!("/api/v1/runners/{runner_id}");
    let response = app
        .clone()
        .oneshot(Request::delete(path.as_str()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response_json(response).await["deleted"], runner_id);
    let response = app
        .oneshot(Request::delete(path.as_str()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let audit: Vec<(String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT action, actor, identity_refs FROM audit_log
         WHERE resource_type = 'runner' AND resource_id = $1 ORDER BY action",
    )
    .bind(Uuid::parse_str(runner_id).unwrap())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].0, "runner.deleted");
    assert_eq!(audit[1].0, "runner.registered");
    assert_eq!(audit[0].1, audit[1].1);
    for (_, actor, refs) in audit {
        assert_eq!(
            refs,
            serde_json::json!([{"kind":"local_user_id","alias":actor}])
        );
    }
}

#[tokio::test]
async fn runner_list_applies_search_and_status_before_limit_and_offset() {
    let pool = test_pool().await;
    sqlx::query(
        "INSERT INTO runners(id,name,tags,status) VALUES
         ($1,'Alpha',ARRAY['linux'],'offline'),
         ($2,'Beta',ARRAY['linux'],'online'),
         ($3,'Delta',ARRAY['linux'],'offline'),
         ($4,'Gamma',ARRAY['windows'],'offline')",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap();
    let app = authenticated_app(pool).await;
    for (offset, expected) in [(0, Some("Alpha")), (1, Some("Delta")), (2, None)] {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/api/v1/runners?q=LINUX&status=offline&limit=1&offset={offset}"
                ))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response_json(response).await;
        assert_eq!(body["total"], 2);
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), usize::from(expected.is_some()));
        assert_eq!(items.first().and_then(|row| row["name"].as_str()), expected);
    }
}

#[tokio::test]
async fn authenticated_requests_reach_body_and_header_validation() {
    let pool = test_pool().await;
    let user_id = Uuid::new_v4();
    let username = format!("it-validation-{}", user_id.simple());
    let password = "IntegrationPass1!";
    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert validation user");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(cicd_app::auth::hash_password(password).expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert validation credential");

    let app =
        cicd::api::app_with_auth_secret(Some(pool), Some(format!("validation-secret-{user_id}")));
    let token = login_access_token(app.clone(), &username, password).await;
    let project_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();

    let empty_patch = app
        .clone()
        .oneshot(
            Request::patch(format!("/api/v1/projects/{project_id}"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(empty_patch.status(), StatusCode::BAD_REQUEST);

    let invalid_idempotency_key = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", "not-a-uuid")
                .body(Body::from(r#"{"git_ref":"main"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_idempotency_key.status(), StatusCode::BAD_REQUEST);

    let oversized_log = app
        .oneshot(
            Request::post(format!("/api/v1/jobs/{job_id}/logs"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"message":"{}"}}"#,
                    "x".repeat(1024 * 1024)
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized_log.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn metrics_count_recent_terminal_jobs_by_finished_at() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-metrics-{}", project_id.simple()))
        .bind("https://example.invalid/metrics.git")
        .execute(&pool)
        .await
        .expect("insert metrics project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, finished_at) \
         VALUES ($1, $2, 'main', 'failed', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert metrics pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'metrics', 0, 'failed')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert metrics stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, finished_at) VALUES \
         ($1, $2, 'recent-failure', 'alpine', 'false', 0, 'failed', now()), \
         ($3, $2, 'recent-success', 'alpine', 'true', 1, 'success', now()), \
         ($4, $2, 'old-failure', 'alpine', 'false', 2, 'failed', now() - interval '25 hours')",
    )
    .bind(Uuid::new_v4())
    .bind(stage_id)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .expect("insert terminal metric jobs");

    for enabled in [false, true] {
        let mut runtime = cicd::config::RuntimeConfig::test_default();
        runtime.runner.embedded_enabled = enabled;
        let git = runtime.git.to_git_config();
        let router =
            cicd::api::app_with_git_and_config(Some(pool.clone()), git, None, runtime).unwrap();
        let response = router
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        let expected = format!("forge_runner_embedded_enabled {}", u8::from(enabled));
        assert!(text.lines().any(|line| line == expected));
    }

    assert_eq!(
        cicd::metrics::JOBS_FAILED_24H.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(
        cicd::metrics::JOBS_SUCCEEDED_24H.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

#[tokio::test]
async fn job_log_append_serializes_concurrent_attempt_writes() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-log-race-{}", namespace.simple()))
        .bind("https://example.invalid/log-race.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) \
         VALUES ($1, $2, 'main', 'running')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, started_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo test', 0, 'running', now())",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'race-test', now())",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");

    let first_pool = pool.clone();
    let second_pool = pool.clone();
    let first = tokio::spawn(async move {
        cicd::store::append_job_log(&first_pool, job_id, attempt_id, "stdout").await
    });
    let second = tokio::spawn(async move {
        cicd::store::append_job_log(&second_pool, job_id, attempt_id, "stderr").await
    });
    let mut records = [
        first.await.expect("first task join").expect("first append"),
        second
            .await
            .expect("second task join")
            .expect("second append"),
    ];
    records.sort_by_key(|record| record.sequence);

    assert_eq!(records[0].sequence, 1);
    assert_eq!(records[1].sequence, 2);
    let sequences: Vec<i32> =
        sqlx::query_scalar("SELECT sequence FROM job_logs WHERE attempt_id = $1 ORDER BY sequence")
            .bind(attempt_id)
            .fetch_all(&pool)
            .await
            .expect("fetch log sequences");
    assert_eq!(sequences, vec![1, 2]);

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn project_crud_roundtrip() {
    let pool = test_pool().await;
    let app = authenticated_app(pool.clone()).await;
    let create = || {
        Request::post("/api/v1/projects")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"name":"it-project-crud","repository_url":"https://example.invalid/repo.git"}"#,
            ))
            .unwrap()
    };

    sqlx::raw_sql(
        "CREATE FUNCTION reject_creator_membership() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'fixture membership failure'; END; $$; \
         CREATE TRIGGER reject_creator_membership BEFORE INSERT ON project_memberships \
         FOR EACH ROW EXECUTE FUNCTION reject_creator_membership();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let response = app.clone().oneshot(create()).await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let persisted: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE name = 'it-project-crud')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        !persisted,
        "failed creator grant must roll back the project"
    );

    sqlx::raw_sql(
        "DROP TRIGGER reject_creator_membership ON project_memberships; \
         DROP FUNCTION reject_creator_membership();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let response = app.clone().oneshot(create()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let project = response_json(response).await;
    assert_eq!(project["name"], "it-project-crud");
    assert_eq!(project["default_branch"], "main");
    let project_id = project["id"].as_str().unwrap();
    let role: String =
        sqlx::query_scalar("SELECT role FROM project_memberships WHERE project_id = $1")
            .bind(Uuid::parse_str(project_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(role, "maintainer");

    let path = format!("/api/v1/projects/{project_id}");
    let response = app
        .clone()
        .oneshot(Request::get(path.as_str()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response_json(response).await, project);

    let response = app
        .clone()
        .oneshot(
            Request::patch(path.as_str())
                .header("content-type", "application/json")
                .body(Body::from(r#"{"name":"renamed","max_running_jobs":2}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let updated = response_json(response).await;
    assert_eq!(updated["name"], "renamed");
    assert_eq!(updated["max_running_jobs"], 2);
    assert_eq!(updated["repository_url"], project["repository_url"]);

    let response = app
        .clone()
        .oneshot(Request::delete(path.as_str()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response_json(response).await["deleted"], project_id);
    let response = app
        .oneshot(Request::get(path.as_str()).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn auth_tables_and_sessions_work() {
    let pool = test_pool().await;
    let user_id = Uuid::new_v4();
    let username = format!("it-user-{}", user_id.simple());

    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert user");

    let hash = cicd_app::auth::hash_password("IntegrationPass1!").expect("hash password");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(&hash)
        .execute(&pool)
        .await
        .expect("insert credential");
    assert!(cicd_app::auth::verify_password(&hash, "IntegrationPass1!"));

    // Session lifecycle: create -> valid -> rotate revokes old.
    let refresh = cicd_app::auth::new_refresh_token();
    let stored = cicd_app::auth::hash_token(&refresh);
    let session_id = cicd_app::auth::create_session(&pool, user_id, &stored)
        .await
        .expect("create session");
    let su = cicd_app::auth::session_user(&pool, &stored)
        .await
        .expect("session user");
    assert_eq!(su.user_id, user_id);
    assert!(
        cicd_app::auth::access_session_user(&pool, session_id, user_id)
            .await
            .is_ok()
    );

    let (_uid, new_session_id, new_token) = cicd_app::auth::rotate_session(&pool, &stored)
        .await
        .expect("rotate session");
    assert!(cicd_app::auth::session_user(&pool, &stored).await.is_err());
    assert!(
        cicd_app::auth::access_session_user(&pool, session_id, user_id)
            .await
            .is_err()
    );
    let new_stored = cicd_app::auth::hash_token(&new_token);
    assert!(
        cicd_app::auth::session_user(&pool, &new_stored)
            .await
            .is_ok()
    );
    assert!(
        cicd_app::auth::access_session_user(&pool, new_session_id, user_id)
            .await
            .is_ok()
    );

    let (_uid, second_session_id, second_token) =
        cicd_app::auth::rotate_session(&pool, &new_stored)
            .await
            .expect("rotate session a second time");
    assert!(
        cicd_app::auth::session_user(&pool, &new_stored)
            .await
            .is_err()
    );
    let second_stored = cicd_app::auth::hash_token(&second_token);
    assert!(
        cicd_app::auth::session_user(&pool, &second_stored)
            .await
            .is_ok()
    );
    assert!(
        cicd_app::auth::access_session_user(&pool, second_session_id, user_id)
            .await
            .is_ok()
    );

    let revoked = cicd_app::auth::revoke_session(&pool, &second_stored)
        .await
        .expect("revoke session");
    assert_eq!(revoked, Some(user_id));
    assert!(
        cicd_app::auth::session_user(&pool, &second_stored)
            .await
            .is_err()
    );
    assert!(
        cicd_app::auth::access_session_user(&pool, second_session_id, user_id)
            .await
            .is_err()
    );
    let revoked_again = cicd_app::auth::revoke_session(&pool, &second_stored)
        .await
        .expect("revoke session idempotently");
    assert_eq!(revoked_again, None);

    let disabled_refresh = cicd_app::auth::new_refresh_token();
    let disabled_stored = cicd_app::auth::hash_token(&disabled_refresh);
    cicd_app::auth::create_session(&pool, user_id, &disabled_stored)
        .await
        .expect("create live session before disabling user");

    // Disabled user cannot authenticate even with a live session.
    sqlx::query("UPDATE users SET enabled = false WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("disable user");
    assert!(
        cicd_app::auth::session_user(&pool, &disabled_stored)
            .await
            .is_err()
    );

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("cleanup user");
}

#[tokio::test]
async fn auth_logout_endpoint_revokes_refresh_session() {
    let pool = test_pool().await;
    let user_id = Uuid::new_v4();
    let username = format!("it-logout-user-{}", user_id.simple());
    let refresh = cicd_app::auth::new_refresh_token();
    let stored = cicd_app::auth::hash_token(&refresh);

    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert user");
    cicd_app::auth::create_session(&pool, user_id, &stored)
        .await
        .expect("create session");

    let app = cicd::api::app(Some(pool.clone()));
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/logout")
                .header("content-type", "application/json")
                .body(Body::from(format!(r#"{{"refresh_token":"{refresh}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response_json(response).await;
    assert_eq!(body["revoked"], true);
    assert!(cicd_app::auth::session_user(&pool, &stored).await.is_err());

    let replay = app
        .oneshot(
            Request::post("/api/v1/auth/logout")
                .header("content-type", "application/json")
                .body(Body::from(format!(r#"{{"refresh_token":"{refresh}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    let body = response_json(replay).await;
    assert_eq!(body["revoked"], false);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("cleanup user");
}

#[tokio::test]
async fn auth_cookie_refresh_requires_csrf_and_rotates_session() {
    let pool = test_pool().await;
    let user_id = Uuid::new_v4();
    let username = format!("it-cookie-user-{}", user_id.simple());
    let password = "IntegrationPass1!";

    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert user");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(cicd_app::auth::hash_password(password).expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert credential");

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("cookie-secret-{user_id}")),
    );
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","password":"{password}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let login_headers = response.headers().clone();
    let login_body = response_json(response).await;
    let refresh_cookie = set_cookie_value(&login_headers, "forge_refresh");
    let csrf_cookie = set_cookie_value(&login_headers, "forge_csrf");
    assert_eq!(
        login_body["refresh_token"].as_str(),
        Some(refresh_cookie.as_str())
    );
    assert_set_cookie_contains(&login_headers, "forge_refresh", "HttpOnly");
    assert_set_cookie_contains(&login_headers, "forge_refresh", "SameSite=Lax");
    assert_set_cookie_contains(&login_headers, "forge_csrf", "SameSite=Lax");
    assert_set_cookie_lacks(&login_headers, "forge_csrf", "HttpOnly");

    let refresh_cookie_header = format!("forge_refresh={refresh_cookie}; forge_csrf={csrf_cookie}");
    let rejected = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .header("cookie", &refresh_cookie_header)
                .body(Body::from(r#"{"refresh_token":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);

    let refreshed = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .header("cookie", &refresh_cookie_header)
                .header("x-csrf-token", &csrf_cookie)
                .body(Body::from(r#"{"refresh_token":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    let refreshed_headers = refreshed.headers().clone();
    let refreshed_body = response_json(refreshed).await;
    let new_refresh_cookie = set_cookie_value(&refreshed_headers, "forge_refresh");
    let new_csrf_cookie = set_cookie_value(&refreshed_headers, "forge_csrf");
    assert_eq!(
        refreshed_body["refresh_token"].as_str(),
        Some(new_refresh_cookie.as_str())
    );
    assert_ne!(new_refresh_cookie, refresh_cookie);
    assert_ne!(new_csrf_cookie, csrf_cookie);
    assert!(
        cicd_app::auth::session_user(&pool, &cicd_app::auth::hash_token(&refresh_cookie))
            .await
            .is_err()
    );
    assert!(
        cicd_app::auth::session_user(&pool, &cicd_app::auth::hash_token(&new_refresh_cookie))
            .await
            .is_ok()
    );

    let logout_cookie_header =
        format!("forge_refresh={new_refresh_cookie}; forge_csrf={new_csrf_cookie}");
    let logout = app
        .oneshot(
            Request::post("/api/v1/auth/logout")
                .header("content-type", "application/json")
                .header("cookie", logout_cookie_header)
                .header("x-csrf-token", &new_csrf_cookie)
                .body(Body::from(r#"{"refresh_token":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::OK);
    let logout_headers = logout.headers().clone();
    let logout_body = response_json(logout).await;
    assert_eq!(logout_body["revoked"], true);
    assert_set_cookie_contains(&logout_headers, "forge_refresh", "Max-Age=0");
    assert_set_cookie_contains(&logout_headers, "forge_csrf", "Max-Age=0");
    assert!(
        cicd_app::auth::session_user(&pool, &cicd_app::auth::hash_token(&new_refresh_cookie))
            .await
            .is_err()
    );

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("cleanup user");
}

#[tokio::test]
async fn auth_cookie_refresh_reuse_revokes_family_and_access_token() {
    let pool = test_pool().await;
    let user_id = Uuid::new_v4();
    let username = format!("it-refresh-reuse-user-{}", user_id.simple());
    let password = "IntegrationPass1!";

    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert user");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(cicd_app::auth::hash_password(password).expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert credential");

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("reuse-secret-{user_id}")),
    );
    let login = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","password":"{password}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let login_headers = login.headers().clone();
    let old_refresh_cookie = set_cookie_value(&login_headers, "forge_refresh");
    let old_csrf_cookie = set_cookie_value(&login_headers, "forge_csrf");
    let old_cookie_header =
        format!("forge_refresh={old_refresh_cookie}; forge_csrf={old_csrf_cookie}");

    let refreshed = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .header("cookie", &old_cookie_header)
                .header("x-csrf-token", &old_csrf_cookie)
                .body(Body::from(r#"{"refresh_token":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    let refreshed_headers = refreshed.headers().clone();
    let refreshed_body = response_json(refreshed).await;
    let current_refresh_cookie = set_cookie_value(&refreshed_headers, "forge_refresh");
    let current_access_token = refreshed_body["access_token"]
        .as_str()
        .expect("access token")
        .to_owned();
    assert!(
        cicd_app::auth::session_user(&pool, &cicd_app::auth::hash_token(&current_refresh_cookie))
            .await
            .is_ok()
    );

    let reuse = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .header("cookie", &old_cookie_header)
                .header("x-csrf-token", &old_csrf_cookie)
                .body(Body::from(r#"{"refresh_token":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reuse.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cicd_app::auth::session_user(&pool, &cicd_app::auth::hash_token(&current_refresh_cookie))
            .await
            .is_err()
    );

    let blocked = app
        .clone()
        .oneshot(
            Request::get("/api/v1/users")
                .header("authorization", format!("Bearer {current_access_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::UNAUTHORIZED);
    let token_version: i64 = sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .expect("fetch token version");
    assert_eq!(token_version, 1);

    let repeated_reuse = app
        .oneshot(
            Request::post("/api/v1/auth/refresh")
                .header("content-type", "application/json")
                .header("cookie", old_cookie_header)
                .header("x-csrf-token", old_csrf_cookie)
                .body(Body::from(r#"{"refresh_token":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(repeated_reuse.status(), StatusCode::UNAUTHORIZED);
    let token_version_after_repeat: i64 =
        sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&pool)
            .await
            .expect("fetch token version after repeat");
    assert_eq!(token_version_after_repeat, 1);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("cleanup user");
}

#[tokio::test]
async fn access_token_is_bound_to_active_session() {
    let pool = test_pool().await;
    let user_id = Uuid::new_v4();
    let username = format!("it-session-bound-user-{}", user_id.simple());
    let password = "IntegrationPass1!";
    let password_hash = cicd_app::auth::hash_password(password).expect("hash password");

    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(user_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert user");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(&password_hash)
        .execute(&pool)
        .await
        .expect("insert credential");

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("integration-secret-{user_id}")),
    );
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","password":"{password}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response_json(response).await;
    let access_token = body["access_token"]
        .as_str()
        .expect("access token")
        .to_owned();
    let refresh_token = body["refresh_token"]
        .as_str()
        .expect("refresh token")
        .to_owned();

    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/users")
                .header("authorization", format!("Bearer {access_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    sqlx::query("UPDATE users SET role = 'viewer' WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("downgrade user role");
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/users")
                .header("authorization", format!("Bearer {access_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/logout")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"refresh_token":"{refresh_token}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::get("/api/v1/users")
                .header("authorization", format!("Bearer {access_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("cleanup user");
}

#[tokio::test]
async fn scoped_api_tokens_limit_project_routes_and_soft_revoke() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let admin_id = Uuid::new_v4();
    let username = format!("it-token-admin-{}", admin_id.simple());
    let password = "IntegrationPass1!";
    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    let repo_a = format!("it-token-a-{}", namespace.simple());
    let repo_b = format!("it-token-b-{}", namespace.simple());

    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(admin_id)
        .bind(&username)
        .execute(&pool)
        .await
        .expect("insert token admin");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(admin_id)
        .bind(cicd_app::auth::hash_password(password).expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert token admin credential");
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url) VALUES \
         ($1, $2, $3), ($4, $5, $6)",
    )
    .bind(project_a)
    .bind(format!("it-token-project-a-{}", namespace.simple()))
    .bind(format!("http://127.0.0.1:22802/git/{repo_a}.git"))
    .bind(project_b)
    .bind(format!("it-token-project-b-{}", namespace.simple()))
    .bind(format!("http://127.0.0.1:22802/git/{repo_b}.git"))
    .execute(&pool)
    .await
    .expect("insert scoped token projects");

    // Historical URL tails no longer establish repository ownership. Register
    // exact catalog identities so this remains a foreign-project PAT test.
    let repository_a = Uuid::new_v4();
    let repository_b = Uuid::new_v4();
    for (project, repository, name) in [
        (project_a, repository_a, &repo_a),
        (project_b, repository_b, &repo_b),
    ] {
        sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
            .bind(repository)
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE projects SET repository_id=$2 WHERE id=$1")
            .bind(project)
            .bind(repository)
            .execute(&pool)
            .await
            .unwrap();
    }

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("scoped-token-secret-{namespace}")),
    );
    let admin_access = login_access_token(app.clone(), &username, password).await;

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/api-tokens")
                .header("authorization", format!("Bearer {admin_access}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"name":"missing-project"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/api-tokens")
                .header("authorization", format!("Bearer {admin_access}"))
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"name":"project-a-read","project_id":"{project_a}","scopes":["api:read"],"expires_in_days":7}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let created = response_json(response).await;
    assert_eq!(created["project_id"], project_a.to_string());
    assert_eq!(created["scopes"][0], "api:read");
    assert!(created["expires_at"].is_string());
    assert!(created["revoked_at"].is_null());
    let token_id = created["id"].as_str().expect("token id").to_string();
    let pat = created["value"].as_str().expect("token value").to_string();

    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/projects")
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let projects = response_json(response).await;
    assert_eq!(projects.as_array().expect("projects array").len(), 1);
    assert_eq!(projects[0]["id"], project_a.to_string());

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/projects/{project_a}"))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/projects/{project_b}"))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::patch(format!("/api/v1/projects/{project_a}"))
                .header("authorization", format!("Bearer {pat}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_branch":"release"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/repos/{repo_b}/refs"))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let releases = format!("/api/v1/repos/{repo_a}/releases");
    let tag = format!("{releases}/v1");
    let release_request = |method, uri: &str, token: &str, body| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(body)
            .unwrap()
    };
    for (method, uri, status) in [
        ("GET", releases.as_str(), StatusCode::OK),
        ("GET", tag.as_str(), StatusCode::NOT_FOUND),
        ("POST", releases.as_str(), StatusCode::FORBIDDEN),
        ("PUT", tag.as_str(), StatusCode::FORBIDDEN),
        ("DELETE", tag.as_str(), StatusCode::FORBIDDEN),
    ] {
        let response = app
            .clone()
            .oneshot(release_request(
                method,
                uri,
                &pat,
                Body::from(r#"{"tag_name":"v1","name":"Release"}"#),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{method} {uri}");
    }
    let response = app
        .clone()
        .oneshot(release_request(
            "GET",
            &format!("/api/v1/repos/{repo_b}/releases"),
            &pat,
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    for (tag_name, name) in [(" ", "Release"), ("v1", " ")] {
        let input = serde_json::json!({"tag_name":tag_name,"name":name});
        let response = app
            .clone()
            .oneshot(release_request(
                "POST",
                &releases,
                &admin_access,
                Body::from(input.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let mut versions = Vec::new();
    for (method, uri, name, prerelease) in [
        ("POST", &releases, "Initial", true),
        ("PUT", &tag, "Updated", false),
    ] {
        let input = serde_json::json!({"tag_name":" v1 ","name":format!(" {name} "),"prerelease":prerelease});
        let response = app
            .clone()
            .oneshot(release_request(
                method,
                uri,
                &admin_access,
                Body::from(input.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let saved = response_json(response).await;
        assert_eq!(saved["tag_name"], "v1");
        assert_eq!(saved["name"], name);
        assert_eq!(saved["prerelease"], prerelease);
        assert_eq!(saved["created_by"], admin_id.to_string());
        versions.push(saved);
    }
    assert_eq!(versions[0]["id"], versions[1]["id"]);
    assert_eq!(versions[0]["created_at"], versions[1]["created_at"]);
    let response = app
        .clone()
        .oneshot(release_request("GET", &releases, &pat, Body::empty()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await,
        serde_json::json!({"items": [versions[1]], "total": 1})
    );
    let response = app
        .clone()
        .oneshot(release_request(
            "DELETE",
            &tag,
            &admin_access,
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response_json(response).await["deleted"], versions[1]["id"]);
    let response = app
        .clone()
        .oneshot(release_request("GET", &tag, &pat, Body::empty()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/v1/api-tokens/{token_id}"))
                .header("authorization", format!("Bearer {admin_access}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::get(format!("/api/v1/projects/{project_a}"))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(admin_id)
        .execute(&pool)
        .await
        .expect("cleanup token admin");
    fixture_cleanup::projects(&pool).await;
    for table in ["repository_pr_counters"] {
        sqlx::query(&format!(
            "DELETE FROM {table} WHERE repository_id = ANY($1)"
        ))
        .bind([repository_a, repository_b])
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM repository_catalog WHERE id = ANY($1)")
        .bind([repository_a, repository_b])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM repositories WHERE id = ANY($1)")
        .bind([repository_a, repository_b])
        .execute(&pool)
        .await
        .unwrap();
}

async fn seed_current_execution_plan(pool: &sqlx::PgPool, pipeline_id: Uuid, job_key: &str) {
    let raw_plan = format!("version: 1\njobs:\n  {job_key}:\n    commands: [echo ok]\n");
    let plan = serde_json::json!({"format": "v1-dag", "version": 1, "jobs": [{"key": job_key}]});
    sqlx::query(
        "INSERT INTO pipeline_plans (pipeline_id, config_source, parser_version, git_ref, config_sha256, plan_sha256, raw_config, plan)
         VALUES ($1, 'repository', 'forge-dsl/1.0.0', 'main', $2, $3, $4, $5)",
    )
    .bind(pipeline_id)
    .bind(format!("{:x}", Sha256::digest(&raw_plan)))
    .bind(format!("{:x}", Sha256::digest(serde_json::to_vec(&plan).unwrap())))
    .bind(raw_plan)
    .bind(plan)
    .execute(pool)
    .await
    .expect("insert the current execution plan for the job fixture");
}

#[tokio::test]
async fn external_runner_protocol_claims_acknowledges_renews_and_completes_job() {
    let pool = test_pool().await;
    fixture_cleanup::projects(&pool).await;

    let namespace = Uuid::new_v4();
    let registration_token = format!("registration-{}", namespace.simple());
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let project_name = format!("it-runner-protocol-{}", namespace.simple());
    let previous_secrets_key = std::env::var("CICD_SECRETS_KEY").ok();
    let previous_artifacts_dir = std::env::var("CICD_ARTIFACTS_DIR").ok();
    let secrets_key = base64::engine::general_purpose::STANDARD.encode([7_u8; 32]);
    let artifact_root = std::env::temp_dir().join(format!("forge-runner-artifacts-{namespace}"));
    std::fs::create_dir_all(&artifact_root).expect("create runner artifact root");

    // SAFETY: only the runner protocol integration test reads this process env.
    unsafe {
        std::env::set_var("CICD_RUNNER_REGISTRATION_TOKEN", &registration_token);
        std::env::set_var("CICD_SECRETS_KEY", secrets_key);
        std::env::set_var("CICD_ARTIFACTS_DIR", &artifact_root);
    }

    let git_root = tempfile::tempdir().unwrap();
    let repository_id = Uuid::new_v4();
    let primary_repo = format!("runner-{namespace}");
    let other_repo = format!("other-{namespace}");
    for (id, name) in [
        (repository_id, &primary_repo),
        (Uuid::new_v4(), &other_repo),
    ] {
        assert!(
            tokio::process::Command::new("git")
                .args(["init", "--bare", "--quiet"])
                .arg(git_root.path().join(format!("{name}.git")))
                .status()
                .await
                .unwrap()
                .success()
        );
        sqlx::query("INSERT INTO repositories (id, name, visibility) VALUES ($1, $2, 'private')")
            .bind(id)
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    let app = cicd::api::app_with_git_and_auth_secret(
        Some(pool.clone()),
        cicd::git_host::GitConfig {
            root: git_root.path().to_owned(),
            internal_token: None,
        },
        Some(format!("runner-protocol-secret-{namespace}")),
    );

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/register")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({
                    "protocolVersion": 1,
                    "registrationToken": "wrong-token",
                    "name": format!("runner-wrong-{}", namespace.simple()),
                    "tags": ["linux", "docker"],
                    "capabilities": {"executorKinds": ["docker"], "os": "linux", "arch": "amd64"}
                }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/register")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({
                    "protocolVersion": 1,
                    "registrationToken": registration_token,
                    "name": format!("runner-{}", namespace.simple()),
                    "tags": ["linux", "docker"],
                    "capabilities": {"executorKinds": ["docker"], "os": "linux", "arch": "amd64"}
                }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let registered = response_json(response).await;
    let runner_id = Uuid::parse_str(registered["runnerId"].as_str().unwrap()).unwrap();
    let credential = registered["credential"].as_str().unwrap().to_owned();
    assert!(credential.starts_with("cicd_runner_"));
    assert_eq!(registered["protocolVersion"], 1);
    assert_eq!(registered["pollWaitMaxSeconds"], 30);

    let (stored_hash, token_hint): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT credential_hash, token_hint FROM runners WHERE id = $1")
            .bind(runner_id)
            .fetch_one(&pool)
            .await
            .expect("fetch runner credential metadata");
    assert!(stored_hash.is_some());
    assert_ne!(stored_hash.as_deref(), Some(credential.as_str()));
    assert!(
        token_hint
            .as_deref()
            .is_some_and(|hint| hint.contains("..."))
    );

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/heartbeat")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({
                    "protocolVersion": 1,
                    "status": "online",
                    "capacity": {"totalSlots": 2, "busySlots": 0},
                    "tags": ["linux", "docker"],
                    "capabilities": {"executorKinds": ["docker"], "os": "linux", "arch": "amd64"},
                    "activeLeaseIds": []
                }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let (runner_status, draining, total_slots, busy_slots): (
        String,
        bool,
        Option<i32>,
        Option<i32>,
    ) = sqlx::query_as(
        "SELECT status, draining, capacity_total_slots, capacity_busy_slots FROM runners WHERE id = $1",
    )
    .bind(runner_id)
    .fetch_one(&pool)
    .await
    .expect("fetch runner heartbeat state");
    assert_eq!(runner_status, "online");
    assert!(!draining);
    assert_eq!(total_slots, Some(2));
    assert_eq!(busy_slots, Some(0));

    sqlx::query(
        "INSERT INTO projects (id, name, repository_url, repository_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(project_id)
    .bind(&project_name)
    .bind(format!("http://forge.invalid/git/{primary_repo}.git"))
    .bind(repository_id)
    .execute(&pool)
    .await
    .expect("insert project");
    let webhook_id = Uuid::new_v4();
    let grant_path = format!("/api/v1/runners/{runner_id}/dispatch-grant");
    let project_grant_path = format!("{grant_path}?project_id={project_id}");
    let response = authenticated_app(pool.clone())
        .await
        .oneshot(
            Request::put(&grant_path)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"project_id":project_id,"allow_commands":true}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await["project_id"],
        project_id.to_string()
    );
    let sibling_project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(sibling_project)
        .bind(format!("runner sibling {sibling_project}"))
        .bind("https://example.invalid/sibling.git")
        .execute(&pool)
        .await
        .expect("insert sibling project");
    let sibling_grant_path = format!("{grant_path}?project_id={sibling_project}");
    let admin = authenticated_app(pool.clone()).await;
    let response = admin
        .clone()
        .oneshot(
            Request::put(&grant_path)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": sibling_project,
                        "allow_commands": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for (path, expected) in [
        (&project_grant_path, project_id),
        (&sibling_grant_path, sibling_project),
    ] {
        let response = admin
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response_json(response).await["project_id"],
            expected.to_string()
        );
    }
    sqlx::query(
        "INSERT INTO webhooks (id, project_id, url, events)
         VALUES ($1, $2, 'https://example.invalid/runner-complete', ARRAY['pipeline.success'])",
    )
    .bind(webhook_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert terminal event webhook");
    let secret_app = authenticated_app(pool.clone()).await;
    for (key, value) in [
        ("DEPLOY_TOKEN", "super-secret-token"),
        ("OTHER_SECRET", "do-not-release"),
    ] {
        let response = secret_app
            .clone()
            .oneshot(
                Request::post(format!("/api/v1/projects/{project_id}/secrets"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "key": key,
                            "value": value
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, created_at) \
         VALUES ($1, $2, 'main', 'queued', '2000-01-01T00:00:00Z')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, timeout_seconds) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', ARRAY['docker','linux'], ARRAY['DEPLOY_TOKEN'], ARRAY['target/release/app.tar.gz'], 0, 'queued', 30)",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    sqlx::query(
        "INSERT INTO job_queue (id, job_id, attempt_id, pipeline_id, stage_id, state, priority, required_tags) \
         VALUES ($1, $2, $3, $4, $5, 'queued', 100, ARRAY['docker','linux'])",
    )
    .bind(Uuid::new_v4())
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert protocol queue row");

    sqlx::query("UPDATE pipelines SET variables=$2 WHERE id=$1")
        .bind(pipeline_id)
        .bind(serde_json::json!({"release-name": "literal $HOME; echo unchanged", "count": 7}))
        .execute(&pool)
        .await
        .unwrap();

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/work:poll")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "capacity": {"freeSlots": 1},
                        "tags": ["linux"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let queue_still_waiting: String =
        sqlx::query_scalar("SELECT state FROM job_queue WHERE attempt_id = $1")
            .bind(attempt_id)
            .fetch_one(&pool)
            .await
            .expect("fetch queue state after incompatible poll");
    assert_eq!(queue_still_waiting, "queued");

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/work:poll")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "capacity": {"freeSlots": 1},
                        "tags": ["linux", "docker"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let queue_still_waiting: String =
        sqlx::query_scalar("SELECT state FROM job_queue WHERE attempt_id = $1")
            .bind(attempt_id)
            .fetch_one(&pool)
            .await
            .expect("fetch queue state after incompatible executor poll");
    assert_eq!(queue_still_waiting, "queued");

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/heartbeat")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "status": "online",
                        "capacity": {"totalSlots": 2, "busySlots": 0},
                        "tags": ["linux", "docker"],
                        "capabilities": {"executorKinds": ["shell"], "os": "linux", "arch": "amd64"},
                        "activeLeaseIds": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    // An older otherwise compatible runner must leave variable-bearing work queued.
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/work:poll")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1, "capacity": {"freeSlots": 1},
                        "tags": ["linux", "docker"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let queued: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=$1")
        .bind(job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(queued, "queued");
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/heartbeat")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1, "status": "online",
                        "capacity": {"totalSlots": 2, "busySlots": 0},
                        "tags": ["linux", "docker"], "activeLeaseIds": [],
                        "capabilities": {"executorKinds": ["shell"], "pipelineVariables": true}
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/work:poll")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "capacity": {"freeSlots": 1},
                        "tags": ["linux", "docker"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let offer = response_json(response).await;
    assert_eq!(offer["protocolVersion"], 1);
    assert_eq!(offer["fencingToken"], 1);
    assert_eq!(offer["attempt"]["id"], attempt_id.to_string());
    assert_eq!(offer["attempt"]["jobId"], job_id.to_string());
    assert_eq!(offer["attempt"]["jobKey"], "compile");
    assert_eq!(
        offer["attempt"]["environment"],
        serde_json::json!({
            "CICD_VAR_RELEASE_NAME": "literal $HOME; echo unchanged", "CICD_VAR_COUNT": "7"
        })
    );
    assert_eq!(offer["attempt"]["executor"], "shell");
    assert_eq!(offer["attempt"]["commands"][0], "echo ok");
    assert_eq!(
        offer["attempt"]["secrets"],
        serde_json::json!(["DEPLOY_TOKEN"])
    );
    assert_eq!(
        offer["attempt"]["artifacts"],
        serde_json::json!(["target/release/app.tar.gz"])
    );
    assert_eq!(offer["attempt"]["timeoutSeconds"], 30);
    assert_eq!(offer["attempt"]["workspace"]["checkout"], true);
    assert_eq!(
        offer["attempt"]["workspace"]["checkoutUrl"],
        format!("/git/{primary_repo}.git")
    );
    let lease_id = Uuid::parse_str(offer["leaseId"].as_str().unwrap()).unwrap();
    let lease_token = offer["leaseToken"].as_str().unwrap().to_owned();
    let admin = authenticated_app(pool.clone()).await;
    let response = admin
        .clone()
        .oneshot(
            Request::delete(&project_grant_path)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = admin
        .clone()
        .oneshot(
            Request::get(&project_grant_path)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = admin
        .oneshot(
            Request::get(&sibling_grant_path)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await["project_id"],
        sibling_project.to_string()
    );
    let runner_artifact_body = b"runner artifact bytes".to_vec();
    let checkout_request = |repo: &str, service: &str, fence: &str| {
        Request::get(format!("/git/{repo}.git/info/refs?service={service}"))
            .header("authorization", format!("Bearer {credential}"))
            .header("x-runner-lease-id", lease_id.to_string())
            .header("x-lease-token", &lease_token)
            .header("x-fencing-token", fence)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(checkout_request(&primary_repo, "git-upload-pack", "1"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/secrets:resolve"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "secretNames": ["DEPLOY_TOKEN"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/complete"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "attemptId": attempt_id,
                        "outcome": "success",
                        "finishedAt": time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/artifacts"))
                .header("authorization", format!("Bearer {credential}"))
                .header("x-runner-protocol-version", "1")
                .header("x-lease-token", &lease_token)
                .header("x-fencing-token", "1")
                .header("x-attempt-id", attempt_id.to_string())
                .header("x-artifact-path", "target/release/app.tar.gz")
                .header("x-artifact-name", "runner-report.txt")
                .header("content-type", "text/plain")
                .body(Body::from(runner_artifact_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let (
        job_status,
        attempt_status,
        pipeline_status,
        lease_runner,
        lease_hash_present,
        queue_state,
        queue_lease_matches,
    ): (String, String, String, Option<Uuid>, bool, String, bool) = sqlx::query_as(
        "SELECT j.status, a.status, p.status, l.runner_id, l.lease_token_hash IS NOT NULL, \
                q.state, q.lease_id = l.id \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_leases l ON l.attempt_id = a.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("fetch claimed state");
    assert_eq!(job_status, "running");
    assert_eq!(attempt_status, "running");
    assert_eq!(pipeline_status, "running");
    assert_eq!(lease_runner, Some(runner_id));
    assert!(lease_hash_present);
    assert_eq!(queue_state, "leased");
    assert!(queue_lease_matches);

    for endpoint in ["ack", "renew"] {
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/api/v1/runner/leases/{lease_id}/{endpoint}"))
                    .header("authorization", format!("Bearer {credential}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "protocolVersion": 1,
                            "leaseToken": lease_token,
                            "fencingToken": 1
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response_json(response).await;
        assert_eq!(body["protocolVersion"], 1);
        assert_eq!(body["cancelRequested"], false);
    }

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/runner/leases/{lease_id}/control"))
                .header("authorization", format!("Bearer {credential}"))
                .header("x-runner-protocol-version", "1")
                .header("x-lease-token", &lease_token)
                .header("x-fencing-token", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for (repo, service, fence, expected_status) in [
        (&primary_repo, "git-upload-pack", "1", StatusCode::OK),
        (&other_repo, "git-upload-pack", "1", StatusCode::FORBIDDEN),
        (
            &primary_repo,
            "git-receive-pack",
            "1",
            StatusCode::FORBIDDEN,
        ),
        (&primary_repo, "git-upload-pack", "2", StatusCode::FORBIDDEN),
    ] {
        assert_eq!(
            app.clone()
                .oneshot(checkout_request(repo, service, fence))
                .await
                .unwrap()
                .status(),
            expected_status
        );
    }
    let control = response_json(response).await;
    assert_eq!(control["protocolVersion"], 1);
    assert_eq!(control["cancelRequested"], false);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/secrets:resolve"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "secretNames": ["OTHER_SECRET"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/secrets:resolve"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "secretNames": [" DEPLOY_TOKEN ", "DEPLOY_TOKEN"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    let resolved_secrets = response_json(response).await;
    assert_eq!(resolved_secrets["protocolVersion"], 1);
    assert!(resolved_secrets["expiresAt"].as_str().is_some());
    assert_eq!(
        resolved_secrets["items"],
        serde_json::json!([{
            "name": "DEPLOY_TOKEN",
            "injection": "env",
            "value": "super-secret-token"
        }])
    );

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/logs"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "attemptId": attempt_id,
                        "lines": [
                            {"stream": "stdout", "message": "compile started\n"},
                            {"stream": "stderr", "message": "warning: cached dependency"}
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let appended_logs = response_json(response).await;
    assert_eq!(appended_logs["accepted"], 2);
    assert_eq!(appended_logs["nextAfter"], 2);

    let log_messages: Vec<String> =
        sqlx::query_scalar("SELECT message FROM job_logs WHERE attempt_id = $1 ORDER BY sequence")
            .bind(attempt_id)
            .fetch_all(&pool)
            .await
            .expect("fetch runner protocol logs");
    assert_eq!(
        log_messages,
        vec![
            "[stdout] compile started".to_string(),
            "[stderr] warning: cached dependency".to_string()
        ]
    );

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/artifacts"))
                .header("authorization", format!("Bearer {credential}"))
                .header("x-runner-protocol-version", "1")
                .header("x-lease-token", &lease_token)
                .header("x-fencing-token", "1")
                .header("x-attempt-id", attempt_id.to_string())
                .header("x-artifact-path", "reports/undeclared.txt")
                .header("x-artifact-name", "runner-report.txt")
                .header("content-type", "text/plain")
                .body(Body::from(runner_artifact_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/artifacts"))
                .header("authorization", format!("Bearer {credential}"))
                .header("x-runner-protocol-version", "1")
                .header("x-lease-token", &lease_token)
                .header("x-fencing-token", "1")
                .header("x-attempt-id", attempt_id.to_string())
                .header("x-artifact-path", "target/release/app.tar.gz")
                .header("x-artifact-name", "runner-report.txt")
                .header("content-type", "text/plain")
                .body(Body::from(runner_artifact_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let uploaded_artifact = response_json(response).await;
    let artifact_id = Uuid::parse_str(uploaded_artifact["id"].as_str().unwrap()).unwrap();
    assert_eq!(uploaded_artifact["job_id"], job_id.to_string());
    assert_eq!(uploaded_artifact["attempt_id"], attempt_id.to_string());
    assert_eq!(uploaded_artifact["name"], "runner-report.txt");
    assert_eq!(uploaded_artifact["content_type"], "text/plain");
    assert_eq!(
        uploaded_artifact["size_bytes"],
        runner_artifact_body.len() as i64
    );
    assert_eq!(
        uploaded_artifact["sha256"],
        format!("{:x}", Sha256::digest(&runner_artifact_body))
    );

    let response = secret_app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/artifacts/{artifact_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read runner artifact body");
    assert_eq!(bytes.as_ref(), runner_artifact_body.as_slice());

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/renew"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 2
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let completion = serde_json::json!({
        "protocolVersion": 1,
        "leaseToken": lease_token,
        "fencingToken": 1,
        "attemptId": attempt_id,
        "outcome": "success",
        "exitCode": 0,
        "finishedAt": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")
    })
    .to_string();
    let complete_request = || {
        Request::post(format!("/api/v1/runner/leases/{lease_id}/complete"))
            .header("authorization", format!("Bearer {credential}"))
            .header("content-type", "application/json")
            .body(Body::from(completion.clone()))
            .unwrap()
    };
    let response = app.clone().oneshot(complete_request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let completed = response_json(response).await;
    assert_eq!(completed["accepted"], true);
    assert_eq!(completed["terminalStatus"], "success");

    let (
        job_status,
        attempt_status,
        lease_status,
        terminal_status,
        pipeline_status,
        queue_state,
        queue_completed_at,
    ): (
        String,
        String,
        String,
        Option<String>,
        String,
        String,
        Option<time::OffsetDateTime>,
    ) = sqlx::query_as(
        "SELECT j.status, a.status, l.lease_status, l.terminal_status, p.status, \
                q.state, q.completed_at \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_leases l ON l.attempt_id = a.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("fetch completed state");
    assert_eq!(job_status, "success");
    assert_eq!(attempt_status, "success");
    assert_eq!(lease_status, "completed");
    assert_eq!(terminal_status.as_deref(), Some("success"));
    assert_eq!(pipeline_status, "success");
    assert_eq!(queue_state, "completed");
    assert!(queue_completed_at.is_some());
    let repeated = app.clone().oneshot(complete_request()).await.unwrap();
    assert_eq!(repeated.status(), StatusCode::CONFLICT);
    let (events, deliveries): (i64, i64) = sqlx::query_as(
        "WITH terminal AS (
             SELECT id FROM domain_events
             WHERE aggregate_type = 'pipeline' AND aggregate_id = $1 AND event_type = 'pipeline.success'
         )
         SELECT (SELECT count(*) FROM terminal),
                (SELECT count(*) FROM outbox_messages
                 WHERE event_id IN (SELECT id FROM terminal)
                   AND subscription_id = $2 AND channel = 'webhook')",
    )
    .bind(pipeline_id)
    .bind(format!("webhook:{webhook_id}"))
    .fetch_one(&pool)
    .await
    .expect("fetch terminal pipeline event and delivery counts");
    assert_eq!((events, deliveries), (1, 1));
    assert_eq!(
        app.clone()
            .oneshot(checkout_request(&primary_repo, "git-upload-pack", "1"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/logs"))
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "attemptId": attempt_id,
                        "lines": [{"stream": "stdout", "message": "too late"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    fixture_cleanup::projects(&pool).await;
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup protocol runner");
    unsafe {
        std::env::remove_var("CICD_RUNNER_REGISTRATION_TOKEN");
        match previous_secrets_key {
            Some(value) => std::env::set_var("CICD_SECRETS_KEY", value),
            None => std::env::remove_var("CICD_SECRETS_KEY"),
        }
        match previous_artifacts_dir {
            Some(value) => std::env::set_var("CICD_ARTIFACTS_DIR", value),
            None => std::env::remove_var("CICD_ARTIFACTS_DIR"),
        }
    }
    let _ = std::fs::remove_dir_all(&artifact_root);
}

#[tokio::test]
async fn runner_terminal_receipt_is_owned_durable_and_does_not_acknowledge_expiry() {
    let pool = test_pool().await;
    let project = Uuid::new_v4();
    let pipeline = Uuid::new_v4();
    let stage = Uuid::new_v4();
    let job = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let runner = Uuid::new_v4();
    let foreign_runner = Uuid::new_v4();
    for (id, credential) in [
        (runner, "receipt-owner-fixture"),
        (foreign_runner, "receipt-foreign-fixture"),
    ] {
        sqlx::query("INSERT INTO runners(id,name,credential_hash,credential_expires_at) VALUES($1,$2,$3,now()+interval '1 hour')")
            .bind(id).bind(format!("receipt-{id}"))
            .bind(cicd_app::auth::hash_token(credential)).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,$2,'https://example.invalid/source.git')")
        .bind(project).bind(format!("receipt-{project}")).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipelines(id,project_id,git_ref,status) VALUES($1,$2,'main','running')",
    )
    .bind(pipeline)
    .bind(project)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO stages(id,pipeline_id,name,position,status) VALUES($1,$2,'test',0,'running')",
    )
    .bind(stage)
    .bind(pipeline)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO jobs(id,stage_id,name,image,command,position,status) VALUES($1,$2,'test','unused','true',0,'running')")
        .bind(job).bind(stage).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger) VALUES($1,$2,1,'running','initial')")
        .bind(attempt).bind(job).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO job_leases(id,job_id,attempt_id,runner_id,runner_name,generation,lease_expires_at,acknowledged_at,lease_token_hash) VALUES($1,$2,$3,$4,'receipt-owner',1,now()+interval '1 minute',now(),$5)")
        .bind(lease).bind(job).bind(attempt).bind(runner)
        .bind(cicd_app::auth::hash_token("receipt-lease-fixture"))
        .execute(&pool).await.unwrap();
    let app = cicd::api::app_with_auth_secret(Some(pool.clone()), None);
    let url = format!("/api/v1/runner/leases/{lease}/receipt");
    for (credential, expected) in [
        ("invalid-fixture", StatusCode::UNAUTHORIZED),
        ("receipt-foreign-fixture", StatusCode::NOT_FOUND),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(&url)
                    .header("authorization", format!("Bearer {credential}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let request = || {
        Request::get(&url)
            .header("authorization", "Bearer receipt-owner-fixture")
            .body(Body::empty())
            .unwrap()
    };
    let response = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let receipt = response_json(response).await;
    assert_eq!(receipt["terminalAcknowledged"], false);
    assert_eq!(receipt["completedAt"], serde_json::Value::Null);
    // A terminal row alone is not an accepted runner completion.
    assert!(
        sqlx::query("UPDATE job_leases SET completion_received_at=now() WHERE id=$1")
            .bind(lease)
            .execute(&pool)
            .await
            .is_err()
    );
    let completed = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease}/complete"))
                .header("authorization", "Bearer receipt-owner-fixture")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1, "leaseToken": "receipt-lease-fixture",
                        "fencingToken": 1, "attemptId": attempt, "outcome": "success",
                        "finishedAt": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(completed.status(), StatusCode::OK);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT completion_received_at IS NOT NULL FROM job_leases WHERE id=$1"
        )
        .bind(lease)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let receipt = response_json(app.clone().oneshot(request()).await.unwrap()).await;
    assert_eq!(receipt["leaseId"], lease.to_string());
    assert_eq!(receipt["attemptId"], attempt.to_string());
    assert_eq!(receipt["fencingToken"], 1);
    assert_eq!(receipt["terminalAcknowledged"], true);
    assert_eq!(receipt.as_object().unwrap().len(), 8);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new([
        std::sync::atomic::AtomicUsize::new(0),
        std::sync::atomic::AtomicUsize::new(0),
        std::sync::atomic::AtomicUsize::new(0),
    ]);
    let observed_requests = requests.clone();
    let served = app.clone().layer(axum::middleware::from_fn(
        move |request: Request<Body>, next: axum::middleware::Next| {
            let requests = observed_requests.clone();
            async move {
                let path = request.uri().path();
                let index = if path.ends_with("/receipt") {
                    Some(0)
                } else if path.ends_with("/complete") {
                    Some(1)
                } else if path.ends_with("/work:poll") {
                    Some(2)
                } else {
                    None
                };
                if let Some(index) = index {
                    requests[index].fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                next.run(request).await
            }
        },
    ));
    let server = tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let curl = tokio::process::Command::new("curl")
        .args([
            "-fsS",
            "--max-time",
            "5",
            "-H",
            "Authorization: Bearer receipt-owner-fixture",
            &format!("http://{address}{url}"),
        ])
        .output()
        .await
        .unwrap();
    assert!(curl.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&curl.stdout).unwrap(),
        receipt
    );
    // The restarted binary must resolve a retained completion through the real API.
    let root = std::env::temp_dir().join(format!("forge-receipt-restart-{}", Uuid::new_v4()));
    let workspace =
        cicd::runner_workspace::OwnedWorkspace::create(&root, attempt, lease, 1).unwrap();
    workspace.create_empty_checkout().unwrap();
    workspace.record_completion("success").unwrap();
    let run_binary = |mode: &str, keep: bool| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forge-runner"));
        command
            .kill_on_drop(true)
            .args(["--api-url", &format!("http://{address}"), "--work-dir"])
            .arg(&root)
            .arg(mode)
            .env("CICD_RUNNER_CREDENTIAL", "receipt-owner-fixture")
            .env_remove("CICD_RUNNER_REGISTRATION_TOKEN")
            .env_remove("CICD_RUNNER_KEEP_WORKSPACE")
            .env_remove("CICD_RUNNER_ONCE");
        if keep {
            command.arg("--keep-workspace");
        }
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(10), command.output())
                .await
                .expect("bounded runner restart")
                .expect("run actual forge-runner")
        }
    };
    let recovered = run_binary("--reconcile-workspaces", true).await;
    assert!(recovered.status.success());
    assert!(workspace.checkout().exists());
    assert!(cicd::runner_workspace::OwnedWorkspace::inventory(&root).unwrap()[0].acknowledged);
    assert!(
        run_binary("--reconcile-workspaces", false)
            .await
            .status
            .success()
    );
    assert!(
        cicd::runner_workspace::OwnedWorkspace::inventory(&root)
            .unwrap()
            .is_empty()
    );
    assert_eq!(requests[0].load(std::sync::atomic::Ordering::SeqCst), 3);
    // A subsequent job attempt does not replace the original lease receipt.
    sqlx::query("UPDATE jobs SET status='queued' WHERE id=$1")
        .bind(job)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        response_json(app.clone().oneshot(request()).await.unwrap()).await,
        receipt
    );
    // Exercise mismatch while the authenticated completion discriminator is present.
    assert!(
        sqlx::query("UPDATE job_leases SET terminal_status=NULL WHERE id=$1")
            .bind(lease)
            .execute(&pool)
            .await
            .is_err()
    );
    sqlx::query("UPDATE execution_attempts SET status='failed' WHERE id=$1")
        .bind(attempt)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        response_json(app.clone().oneshot(request()).await.unwrap()).await["terminalAcknowledged"],
        false
    );
    sqlx::query("UPDATE execution_attempts SET status='success' WHERE id=$1")
        .bind(attempt)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        response_json(app.clone().oneshot(request()).await.unwrap()).await,
        receipt
    );
    sqlx::query(
        "UPDATE job_leases SET lease_status='expired',completion_received_at=NULL WHERE id=$1",
    )
    .bind(lease)
    .execute(&pool)
    .await
    .unwrap();
    let expired = response_json(app.clone().oneshot(request()).await.unwrap()).await;
    assert_eq!(expired["terminalAcknowledged"], false);
    // Cancellation followed by actual expiry reconciliation has terminal metadata,
    // but does not prove that the runner stopped and submitted completion.
    sqlx::query("UPDATE jobs SET status='running',finished_at=NULL WHERE id=$1")
        .bind(job)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE execution_attempts SET status='running',finished_at=NULL WHERE id=$1")
        .bind(attempt)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE job_leases SET lease_status='active',terminal_status=NULL,completed_at=NULL,cancel_requested_at=now(),lease_expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(lease).execute(&pool).await.unwrap();
    assert_eq!(
        cicd::runner::reconcile_expired_leases(&pool).await.unwrap(),
        1
    );
    let cancelled = response_json(app.clone().oneshot(request()).await.unwrap()).await;
    assert_eq!(cancelled["leaseStatus"], "canceled");
    assert_eq!(cancelled["terminalStatus"], "canceled");
    assert!(!cancelled["completedAt"].is_null());
    assert_eq!(cancelled["terminalAcknowledged"], false);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT completion_received_at IS NULL FROM job_leases WHERE id=$1"
        )
        .bind(lease)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let retained =
        cicd::runner_workspace::OwnedWorkspace::create(&root, attempt, lease, 1).unwrap();
    retained.create_empty_checkout().unwrap();
    retained.record_completion("success").unwrap();
    retained.acknowledge_completion("success").unwrap();
    // A stale local ACK must not authorize cleanup or polling after server expiry.
    for mode in ["--once", "--reconcile-workspaces"] {
        assert!(!run_binary(mode, false).await.status.success());
        assert!(retained.checkout().exists());
    }
    sqlx::query("UPDATE runners SET disabled_at=now() WHERE id=$1")
        .bind(runner)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        app.oneshot(request()).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for mode in ["--once", "--reconcile-workspaces"] {
        assert!(!run_binary(mode, false).await.status.success());
        assert!(retained.checkout().exists());
    }
    assert_eq!(requests[0].load(std::sync::atomic::Ordering::SeqCst), 7);
    assert_eq!(requests[1].load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(requests[2].load(std::sync::atomic::Ordering::SeqCst), 0);
    server.abort();
    let _ = server.await;
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn external_runner_long_poll_wakes_when_work_is_enqueued() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let credential = format!("credential-{}", namespace.simple());
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, credential_expires_at, capabilities, heartbeat_payload) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now(), $3, now() + interval '1 day', $4, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-long-poll-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&credential))
    .bind(serde_json::json!({"executorKinds": ["shell"]}))
    .execute(&pool)
    .await
    .expect("insert runner");

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-runner-long-poll-{}", namespace.simple()))
        .bind("https://example.invalid/long-poll.git")
        .execute(&pool)
        .await
        .expect("insert project");
    runner_dispatch_grant::grant(&pool, runner_id, project_id, true, &[], &[]).await;
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs \
         (id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, timeout_seconds, manual) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', ARRAY['linux'], ARRAY[]::text[], ARRAY[]::text[], 0, 'queued', 30, true)",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert initially manual job");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("runner-long-poll-secret-{namespace}")),
    );
    let poll_app = app.clone();
    let poll_credential = credential.clone();
    let mut poll = tokio::spawn(async move {
        poll_app
            .oneshot(
                Request::post("/api/v1/runner/work:poll")
                    .header("authorization", format!("Bearer {poll_credential}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "protocolVersion": 1,
                            "capacity": {"freeSlots": 1},
                            "waitSeconds": 5,
                            "tags": ["linux"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
    });

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !poll.is_finished(),
        "poll returned before work was enqueued"
    );

    sqlx::query("UPDATE jobs SET manual = false WHERE id = $1")
        .bind(job_id)
        .execute(&pool)
        .await
        .expect("release manual gate");
    let enqueued = cicd::store::enqueue_job_attempt(&pool, job_id, attempt_id)
        .await
        .expect("enqueue released job");
    assert_eq!(enqueued, 1);

    let response = tokio::time::timeout(std::time::Duration::from_secs(2), &mut poll)
        .await
        .expect("long poll should wake after enqueue")
        .expect("poll task should complete");
    assert_eq!(response.status(), StatusCode::OK);
    let offer = response_json(response).await;
    assert_eq!(offer["attempt"]["id"], attempt_id.to_string());
    assert_eq!(offer["attempt"]["jobId"], job_id.to_string());

    fixture_cleanup::projects(&pool).await;
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup long poll runner");
}

#[tokio::test]
async fn external_runner_long_poll_wakes_from_postgres_notify() {
    let pool = test_pool().await;
    // The notify writer must share the same search_path as the test pool so
    // it sees (and triggers) the same rows.
    let notify_schema: String = sqlx::query_scalar("SELECT current_setting('search_path')")
        .fetch_one(&pool)
        .await
        .expect("read test schema name");
    let notify_url = std::env::var("CICD_TEST_DATABASE_URL")
        .expect("CICD_TEST_DATABASE_URL must point at the test-compose PostgreSQL");
    let notify_options = sqlx::postgres::PgConnectOptions::from_str(&notify_url)
        .expect("parse notify URL")
        .options([("search_path", notify_schema.as_str())]);
    let notify_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(notify_options)
        .await
        .expect("connect notify writer pool");
    let namespace = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let credential = format!("credential-{}", namespace.simple());
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let queue_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, credential_expires_at, capabilities, heartbeat_payload) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now(), $3, now() + interval '1 day', $4, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-pg-notify-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&credential))
    .bind(serde_json::json!({"executorKinds": ["shell"]}))
    .execute(&pool)
    .await
    .expect("insert runner");

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-runner-pg-notify-{}", namespace.simple()))
        .bind("https://example.invalid/pg-notify.git")
        .execute(&pool)
        .await
        .expect("insert project");
    runner_dispatch_grant::grant(&pool, runner_id, project_id, true, &[], &[]).await;
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs \
         (id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, timeout_seconds, manual) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', ARRAY['linux'], ARRAY[]::text[], ARRAY[]::text[], 0, 'queued', 30, true)",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert initially manual job");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");

    let listener = cicd::dispatch_signal::spawn_ready_runner_work_listener(pool.clone())
        .await
        .expect("runner work listener should subscribe before notifications");
    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("runner-pg-notify-secret-{namespace}")),
    );
    let poll_app = app.clone();
    let poll_credential = credential.clone();
    let mut poll = tokio::spawn(async move {
        poll_app
            .oneshot(
                Request::post("/api/v1/runner/work:poll")
                    .header("authorization", format!("Bearer {poll_credential}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "protocolVersion": 1,
                            "capacity": {"freeSlots": 1},
                            "waitSeconds": 5,
                            "tags": ["linux"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
    });

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !poll.is_finished(),
        "poll returned before cross-process notification"
    );

    let mut tx = notify_pool.begin().await.expect("start notify tx");
    sqlx::query("UPDATE jobs SET manual = false WHERE id = $1")
        .bind(job_id)
        .execute(&mut *tx)
        .await
        .expect("release manual gate from notify writer");
    sqlx::query(
        "INSERT INTO job_queue (id, job_id, attempt_id, pipeline_id, stage_id, state, priority, required_tags) \
         VALUES ($1, $2, $3, $4, $5, 'queued', 0, ARRAY['linux'])",
    )
    .bind(queue_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .execute(&mut *tx)
    .await
    .expect("insert queue row from notify writer");
    tx.commit().await.expect("commit notify tx");

    let response = tokio::time::timeout(std::time::Duration::from_secs(2), &mut poll)
        .await
        .expect("long poll should wake from postgres notify")
        .expect("poll task should complete");
    assert_eq!(response.status(), StatusCode::OK);
    let offer = response_json(response).await;
    assert_eq!(offer["attempt"]["id"], attempt_id.to_string());
    assert_eq!(offer["attempt"]["jobId"], job_id.to_string());

    listener.abort();
    let _ = listener.await;
    notify_pool.close().await;
    fixture_cleanup::projects(&pool).await;
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup pg notify runner");
}

#[tokio::test]
async fn git_smart_http_uses_project_membership_when_auth_enabled() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let private_repo = format!("it_private_{}", namespace.simple());
    let lookalike_repo = private_repo.replace('_', "x");
    let public_repo = format!("it-public-{}", namespace.simple());
    let root = std::env::temp_dir().join(format!("forge-git-auth-{namespace}"));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("create git root");
    for repo in [&private_repo, &public_repo] {
        let status = tokio::process::Command::new("git")
            .args(["init", "--bare", "--quiet"])
            .arg(root.join(format!("{repo}.git")))
            .status()
            .await
            .expect("init bare repo");
        assert!(status.success());
    }

    let private_repository_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO repositories (id, name, visibility) VALUES \
         ($1, $2, 'private'), ($3, $4, 'public')",
    )
    .bind(private_repository_id)
    .bind(&private_repo)
    .bind(Uuid::new_v4())
    .bind(&public_repo)
    .execute(&pool)
    .await
    .expect("insert repositories");
    let project_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url, repository_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(project_id)
    .bind(format!("it-git-project-{}", namespace.simple()))
    .bind(format!("http://127.0.0.1:22802/git/{private_repo}.git"))
    .bind(private_repository_id)
    .execute(&pool)
    .await
    .expect("insert project");
    let lookalike_project_id = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(lookalike_project_id)
        .bind(format!("it-git-lookalike-{}", namespace.simple()))
        .bind(format!("http://127.0.0.1:22802/git/{lookalike_repo}.git"))
        .execute(&pool)
        .await
        .expect("insert lookalike project");

    let developer_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    let outsider_id = Uuid::new_v4();
    let password = "IntegrationPass1!";
    for (user_id, username, role, membership_project_id) in [
        (
            developer_id,
            format!("it-git-dev-{}", developer_id.simple()),
            "developer",
            project_id,
        ),
        (
            viewer_id,
            format!("it-git-viewer-{}", viewer_id.simple()),
            "viewer",
            project_id,
        ),
        (
            outsider_id,
            format!("it-git-outsider-{}", outsider_id.simple()),
            "developer",
            lookalike_project_id,
        ),
    ] {
        sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, $3)")
            .bind(user_id)
            .bind(&username)
            .bind(role)
            .execute(&pool)
            .await
            .expect("insert git user");
        sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
            .bind(user_id)
            .bind(cicd_app::auth::hash_password(password).expect("hash password"))
            .execute(&pool)
            .await
            .expect("insert git credential");
        sqlx::query(
            "INSERT INTO project_memberships (project_id, user_id, role) VALUES ($1, $2, $3)",
        )
        .bind(membership_project_id)
        .bind(user_id)
        .bind(role)
        .execute(&pool)
        .await
        .expect("insert git membership");
    }

    let app = cicd::api::app_with_git_and_auth_secret(
        Some(pool.clone()),
        cicd::git_host::GitConfig {
            root: root.clone(),
            internal_token: None,
        },
        Some(format!("git-auth-secret-{namespace}")),
    );
    let developer_access = login_access_token(
        app.clone(),
        &format!("it-git-dev-{}", developer_id.simple()),
        password,
    )
    .await;
    let viewer_access = login_access_token(
        app.clone(),
        &format!("it-git-viewer-{}", viewer_id.simple()),
        password,
    )
    .await;
    let outsider_access = login_access_token(
        app.clone(),
        &format!("it-git-outsider-{}", outsider_id.simple()),
        password,
    )
    .await;
    let read_only_pat = format!(
        "cicd_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    sqlx::query(
        "INSERT INTO api_tokens \
         (id, name, token_hash, token_hint, user_id, project_id, scopes, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, now() + interval '1 day')",
    )
    .bind(Uuid::new_v4())
    .bind("git-read-only")
    .bind(cicd_app::auth::hash_token(&read_only_pat))
    .bind("cicd_pat...test")
    .bind(developer_id)
    .bind(project_id)
    .bind(vec!["git:read".to_string()])
    .execute(&pool)
    .await
    .expect("insert read-only PAT");
    let viewer_basic =
        base64::engine::general_purpose::STANDARD.encode(format!("git:{viewer_access}"));
    let developer_basic =
        base64::engine::general_purpose::STANDARD.encode(format!("git:{developer_access}"));

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-upload-pack"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()["www-authenticate"],
        "Basic realm=\"Forge Git\""
    );
    let denied_rpc = app
        .clone()
        .oneshot(
            Request::post(format!("/git/{private_repo}.git/git-upload-pack"))
                .header("content-type", "application/x-git-upload-pack-request")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied_rpc.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        denied_rpc.headers()["www-authenticate"],
        "Basic realm=\"Forge Git\""
    );

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{public_repo}.git/info/refs?service=git-upload-pack"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{public_repo}.git/info/refs?service=git-receive-pack"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-upload-pack"
            ))
            .header("authorization", format!("Basic {viewer_basic}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-upload-pack"
            ))
            .header("authorization", format!("Bearer {viewer_access}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-receive-pack"
            ))
            .header("authorization", format!("Bearer {outsider_access}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-receive-pack"
            ))
            .header("authorization", format!("Basic {viewer_basic}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-upload-pack"
            ))
            .header("authorization", format!("Bearer {read_only_pat}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-receive-pack"
            ))
            .header("authorization", format!("Bearer {read_only_pat}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .oneshot(
            Request::get(format!(
                "/git/{private_repo}.git/info/refs?service=git-receive-pack"
            ))
            .header("authorization", format!("Basic {developer_basic}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let legacy_token = format!("legacy-git-token-{namespace}");
    let obsolete_header_app = cicd::api::app_with_git_and_auth_secret(
        Some(pool.clone()),
        cicd::git_host::GitConfig {
            root: root.clone(),
            internal_token: None,
        },
        Some(format!("git-auth-secret-{namespace}")),
    );
    for (header, value) in [
        ("x-git-token", legacy_token.clone()),
        (
            "authorization",
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(format!("operator:{legacy_token}"))
            ),
        ),
    ] {
        let response = obsolete_header_app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/git/{private_repo}.git/info/refs?service=git-receive-pack"
                ))
                .header(header, value)
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "a shared Git secret is not an authenticated principal"
        );
    }

    let trusted_app = cicd::api::app_with_git_and_auth_secret(
        Some(pool.clone()),
        cicd::git_host::GitConfig {
            root: root.clone(),
            internal_token: None,
        },
        None,
    );
    let response = trusted_app
        .oneshot(
            Request::get("/git/missing-repo.git/info/refs?service=git-upload-pack")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    sqlx::query("DELETE FROM users WHERE id = ANY($1)")
        .bind([developer_id, viewer_id, outsider_id])
        .execute(&pool)
        .await
        .expect("cleanup git users");
    fixture_cleanup::projects(&pool).await;
    for statement in [
        "DELETE FROM repository_pr_counters WHERE repository_id IN (SELECT id FROM repository_catalog WHERE storage_name=ANY($1))",
        "DELETE FROM repository_catalog WHERE storage_name=ANY($1)",
    ] {
        sqlx::query(statement)
            .bind(&[private_repo.clone(), public_repo.clone()])
            .execute(&pool)
            .await
            .expect("cleanup standalone Git identity fixtures");
    }
    sqlx::query("DELETE FROM repositories WHERE name = ANY($1)")
        .bind(&[private_repo, public_repo])
        .execute(&pool)
        .await
        .expect("cleanup git repositories");
    let _ = tokio::fs::remove_dir_all(&root).await;
}

async fn pipeline_recipe_project(
    pool: &sqlx::PgPool,
    recipe: &str,
) -> (
    tempfile::TempDir,
    Uuid,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let root = tempfile::tempdir().expect("owned Git fixture");
    let (project_id, worktree, bare_repo) =
        pipeline_recipe_fixture::project(pool, root.path(), recipe).await;
    (root, project_id, worktree, bare_repo)
}

#[tokio::test]
async fn pipeline_trigger_replays_same_idempotency_key() {
    let pool = test_pool().await;
    let (root, project_id, worktree, bare_repo) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  build:\n    commands: [echo build]\n  test:\n    needs: [build]\n    commands: [echo test]\n",
    ).await;
    let app = authenticated_app_with_git(
        pool.clone(),
        cicd::git_host::GitConfig {
            root: root.path().to_owned(),
            ..Default::default()
        },
    )
    .await;
    let key = Uuid::new_v4().to_string();
    let body = r#"{"git_ref":"main","variables":{"deploy_env":"staging"}}"#;
    let first = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", &key)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert!(first.headers().get("idempotency-replayed").is_none());
    let first_body = response_json(first).await;
    let pipeline_id = first_body["pipeline"]["id"]
        .as_str()
        .expect("pipeline id")
        .to_owned();
    let plan = &first_body["plan"];
    assert_eq!(plan["config_source"], "repository");
    assert_eq!(plan["parser_version"], "forge-dsl/1.0.0");
    assert_eq!(plan["git_ref"], "main");
    assert_eq!(plan["plan"]["format"], "v1-dag");
    assert_eq!(plan["plan"]["jobs"].as_array().unwrap().len(), 2);
    assert_eq!(plan["plan"]["dependencies"].as_array().unwrap().len(), 1);
    assert_eq!(plan["plan_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(plan["config_sha256"].as_str().unwrap().len(), 64);

    commit_pipeline_recipe(&worktree, "stages: []\n").await;
    run_git(
        &[
            "-C",
            worktree.to_str().unwrap(),
            "push",
            "--quiet",
            bare_repo.to_str().unwrap(),
            "main",
        ],
        None,
    )
    .await;
    let refused = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", Uuid::new_v4().to_string())
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let replay = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", &key)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(
        replay.headers().get("idempotency-replayed").unwrap(),
        "true"
    );
    let replay_body = response_json(replay).await;
    assert_eq!(replay_body["pipeline"]["id"], pipeline_id);
    assert_eq!(
        replay_body["plan"]["plan_sha256"],
        first_body["plan"]["plan_sha256"]
    );

    let conflict = app
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", &key)
                .body(Body::from(r#"{"git_ref":"release"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let pipeline_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipelines WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("count pipelines");
    assert_eq!(pipeline_count, 1);

    let trigger_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipeline_triggers WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("count trigger records");
    assert_eq!(trigger_count, 1);

    let pipeline_uuid = Uuid::parse_str(&pipeline_id).expect("pipeline uuid");
    let plan_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipeline_plans WHERE pipeline_id = $1")
            .bind(pipeline_uuid)
            .fetch_one(&pool)
            .await
            .expect("count pipeline plans");
    assert_eq!(plan_count, 1);

    let (job_count, queue_count): (i64, i64) = sqlx::query_as(
        "SELECT count(DISTINCT j.id), count(DISTINCT q.id) \
         FROM jobs j \
         JOIN stages s ON s.id = j.stage_id \
         LEFT JOIN job_queue q ON q.job_id = j.id AND q.state = 'queued' \
         WHERE s.pipeline_id = $1",
    )
    .bind(pipeline_uuid)
    .fetch_one(&pool)
    .await
    .expect("count triggered job queue rows");
    assert_eq!(queue_count, job_count);

    let mut immutability_tx = pool.begin().await.expect("begin immutability check");
    sqlx::query("SET LOCAL statement_timeout = '2s'")
        .execute(&mut *immutability_tx)
        .await
        .expect("set statement timeout");
    let update_result = sqlx::query(
        "UPDATE pipeline_plans SET plan_sha256 = repeat('0', 64) WHERE pipeline_id = $1",
    )
    .bind(pipeline_uuid)
    .execute(&mut *immutability_tx)
    .await;
    assert!(update_result.is_err(), "pipeline plan must be immutable");
    immutability_tx
        .rollback()
        .await
        .expect("rollback immutability check");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn pipeline_trigger_rejects_invalid_timeout_without_persisting_jobs() {
    let pool = test_pool().await;
    let (root, project_id, _, _) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  valid:\n    commands: [echo ok]\n  check:\n    commands: [echo ok]\n    timeout: private-duration-value\n",
    )
    .await;
    let app = authenticated_app_with_git(
        pool.clone(),
        cicd::git_host::GitConfig {
            root: root.path().to_owned(),
            ..Default::default()
        },
    )
    .await;
    let response = app
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", Uuid::new_v4().to_string())
                .body(Body::from(r#"{"git_ref":"main"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response_json(response).await;
    assert_eq!(
        body["error"]["message"],
        ".forge-ci.yml v1 jobs.check.timeout must use a positive duration with unit s, m, h, or d"
    );
    let serialized = body.to_string();
    assert!(!serialized.contains("private-duration-value"));
    let counts: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM pipelines), (SELECT count(*) FROM stages), \
         (SELECT count(*) FROM jobs), (SELECT count(*) FROM pipeline_plans), \
         (SELECT count(*) FROM job_queue), (SELECT count(*) FROM pipeline_triggers)",
    )
    .fetch_one(&pool)
    .await
    .expect("read persisted pipeline state after refusal");
    assert_eq!(counts, (0, 0, 0, 0, 0, 0));
    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn pipeline_trigger_reads_v1_dag_config_from_bare_repository() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let repo_name = format!("it_v1_dag_{}", namespace.simple());
    let root = std::env::temp_dir().join(format!("forge-v1-dag-{namespace}"));
    let bare_repo = root.join(format!("{repo_name}.git"));
    let worktree = root.join("worktree");
    tokio::fs::create_dir_all(&root)
        .await
        .expect("create git root");

    run_git(&["init", "--bare", "--quiet"], Some(&bare_repo)).await;
    run_git(&["init", "--quiet"], Some(&worktree)).await;
    run_git(
        &[
            "-C",
            worktree.to_str().unwrap(),
            "config",
            "user.email",
            "ci@example.invalid",
        ],
        None,
    )
    .await;
    run_git(
        &[
            "-C",
            worktree.to_str().unwrap(),
            "config",
            "user.name",
            "Forge CI",
        ],
        None,
    )
    .await;
    tokio::fs::write(
        worktree.join(".forge-ci.yml"),
        r#"
version: 1
defaults:
  image: alpine:3.21
  tags: [linux, docker]
jobs:
  build:
    commands: ["cargo build --release"]
  lint:
    commands: ["cargo fmt --check"]
    allow_failure: true
    manual: true
  test:
    needs: [build, lint]
    image: rust:1.86
    timeout: 45m
    tags: [linux]
    secrets: [DEPLOY_TOKEN]
    artifacts:
      paths: [target/release/app.tar.gz, reports/junit.xml]
    commands:
      - cargo test
      - cargo clippy --all-targets
"#,
    )
    .await
    .expect("write v1 pipeline config");
    run_git(
        &["-C", worktree.to_str().unwrap(), "add", ".forge-ci.yml"],
        None,
    )
    .await;
    run_git(
        &[
            "-C",
            worktree.to_str().unwrap(),
            "commit",
            "--quiet",
            "-m",
            "initial",
        ],
        None,
    )
    .await;
    run_git(
        &["-C", worktree.to_str().unwrap(), "branch", "-M", "main"],
        None,
    )
    .await;
    run_git(
        &[
            "-C",
            worktree.to_str().unwrap(),
            "remote",
            "add",
            "origin",
            bare_repo.to_str().unwrap(),
        ],
        None,
    )
    .await;
    run_git(
        &[
            "-C",
            worktree.to_str().unwrap(),
            "push",
            "--quiet",
            "origin",
            "main",
        ],
        None,
    )
    .await;

    let repository_id = Uuid::new_v4();
    sqlx::query("INSERT INTO repositories (id, name) VALUES ($1, $2)")
        .bind(repository_id)
        .bind(&repo_name)
        .execute(&pool)
        .await
        .expect("register existing bare repository identity");

    let project_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url, repository_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(project_id)
    .bind(format!("it-v1-dag-{}", namespace.simple()))
    .bind(format!("http://127.0.0.1/git/{repo_name}.git"))
    .bind(repository_id)
    .execute(&pool)
    .await
    .expect("insert project");

    let app = authenticated_app_with_git(
        pool.clone(),
        cicd::git_host::GitConfig {
            root: root.clone(),
            ..Default::default()
        },
    )
    .await;
    let response = app
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/pipelines"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"git_ref":"main"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response_json(response).await;
    let pipeline_id = Uuid::parse_str(body["pipeline"]["id"].as_str().unwrap()).unwrap();

    let plan = &body["plan"];
    assert_eq!(plan["config_source"], "repository");
    assert_eq!(plan["parser_version"], "forge-dsl/1.0.0");
    assert_eq!(plan["git_ref"], "main");
    assert_eq!(plan["resolved_commit_sha"].as_str().unwrap().len(), 40);
    assert_eq!(plan["plan"]["format"], "v1-dag");
    assert_eq!(plan["plan"]["version"], 1);
    assert_eq!(plan["plan"]["jobs"].as_array().unwrap().len(), 3);
    assert_eq!(plan["plan"]["jobs"][0]["manual"], false);
    assert_eq!(plan["plan"]["jobs"][1]["manual"], true);
    assert_eq!(plan["plan"]["dependencies"].as_array().unwrap().len(), 2);
    assert_eq!(plan["plan"]["dependencies"][0]["from"], "build");
    assert_eq!(plan["plan"]["dependencies"][0]["to"], "test");
    assert_eq!(plan["plan"]["dependencies"][1]["from"], "lint");
    assert_eq!(plan["plan"]["dependencies"][1]["to"], "test");
    assert_eq!(plan["plan_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(plan["config_sha256"].as_str().unwrap().len(), 64);

    let stages = body["stages"].as_array().unwrap();
    assert_eq!(stages.len(), 2);
    assert_eq!(stages[0]["name"], "dag-0");
    assert_eq!(stages[1]["name"], "dag-1");
    assert_eq!(
        stages[0]["jobs"][0]["required_tags"],
        serde_json::json!(["docker", "linux"])
    );
    assert_eq!(
        stages[1]["jobs"][0]["required_tags"],
        serde_json::json!(["linux"])
    );
    assert_eq!(
        stages[1]["jobs"][0]["required_secrets"],
        serde_json::json!(["DEPLOY_TOKEN"])
    );
    assert_eq!(
        stages[1]["jobs"][0]["artifact_paths"],
        serde_json::json!(["reports/junit.xml", "target/release/app.tar.gz"])
    );
    let planned_test_job = plan["plan"]["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["key"].as_str() == Some("test"))
        .expect("test job in plan snapshot");
    assert_eq!(
        planned_test_job["artifact_paths"],
        serde_json::json!(["reports/junit.xml", "target/release/app.tar.gz"])
    );
    assert_eq!(
        stages[0]["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| job["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["build", "lint"]
    );
    assert_eq!(stages[1]["jobs"][0]["name"], "test");

    let persisted_jobs = sqlx::query_as::<_, (String, Option<i32>, bool, String, Vec<String>, Vec<String>, Vec<String>, Option<Vec<String>>, bool)>(
        "SELECT j.name, j.timeout_seconds, j.allow_failure, j.command, j.required_tags, j.required_secrets, j.artifact_paths, q.required_tags, j.manual \
         FROM jobs j JOIN stages s ON s.id = j.stage_id \
         LEFT JOIN job_queue q ON q.job_id = j.id \
         WHERE s.pipeline_id = $1 ORDER BY s.position, j.position",
    )
    .bind(pipeline_id)
    .fetch_all(&pool)
    .await
    .expect("select persisted v1 jobs");
    assert_eq!(persisted_jobs[0].0, "build");
    assert_eq!(persisted_jobs[0].1, None);
    assert!(!persisted_jobs[0].2);
    assert!(!persisted_jobs[0].8);
    assert_eq!(
        persisted_jobs[0].4,
        vec!["docker".to_string(), "linux".to_string()]
    );
    assert_eq!(persisted_jobs[0].5, Vec::<String>::new());
    assert_eq!(persisted_jobs[0].6, Vec::<String>::new());
    assert_eq!(
        persisted_jobs[0].7,
        Some(vec!["docker".to_string(), "linux".to_string()])
    );
    assert_eq!(persisted_jobs[1].0, "lint");
    assert!(persisted_jobs[1].2);
    assert!(persisted_jobs[1].8);
    assert_eq!(persisted_jobs[1].7, None);
    assert_eq!(
        persisted_jobs[1].4,
        vec!["docker".to_string(), "linux".to_string()]
    );
    assert_eq!(persisted_jobs[2].0, "test");
    assert_eq!(persisted_jobs[2].1, Some(2700));
    assert_eq!(persisted_jobs[2].4, vec!["linux".to_string()]);
    assert_eq!(persisted_jobs[2].5, vec!["DEPLOY_TOKEN".to_string()]);
    assert_eq!(
        persisted_jobs[2].6,
        vec![
            "reports/junit.xml".to_string(),
            "target/release/app.tar.gz".to_string()
        ]
    );
    assert_eq!(persisted_jobs[2].7, Some(vec!["linux".to_string()]));
    assert_eq!(
        persisted_jobs[2].3,
        "set -e\ncargo test\ncargo clippy --all-targets"
    );

    fixture_cleanup::projects(&pool).await;
    let _ = tokio::fs::remove_dir_all(&root).await;
}

#[tokio::test]
async fn artifact_download_rejects_storage_paths_outside_artifact_root() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let artifact_id = Uuid::new_v4();
    let project_name = format!("it-artifact-containment-{}", project_id.simple());
    let artifact_root = std::env::temp_dir().join(format!("forge-artifacts-{project_id}"));
    let inside_path = artifact_root.join(format!("{artifact_id}.bin"));
    let outside_path = std::env::temp_dir().join(format!("forge-outside-{artifact_id}.txt"));

    std::fs::create_dir_all(&artifact_root).expect("create artifact root");
    std::fs::write(&inside_path, b"inside artifact").expect("write inside artifact");
    std::fs::write(&outside_path, b"outside artifact root").expect("write outside artifact");
    // SAFETY: this integration test is the only artifact-route test and uses
    // a unique directory; other integration tests do not read this variable.
    unsafe {
        std::env::set_var("CICD_ARTIFACTS_DIR", &artifact_root);
    }

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/repo.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status) VALUES \
         ($1, $2, 'compile', 'alpine:3.21', 'echo ok', 0, 'queued')",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");

    let app = authenticated_app(pool.clone()).await;
    let uploaded_body = b"uploaded artifact bytes".to_vec();
    let uploaded_sha256 = format!("{:x}", Sha256::digest(&uploaded_body));
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/jobs/{job_id}/artifacts"))
                .header("x-artifact-name", "build.log")
                .header("content-type", "text/plain")
                .body(Body::from(uploaded_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let uploaded = response_json(response).await;
    assert_eq!(uploaded["sha256"].as_str(), Some(uploaded_sha256.as_str()));
    assert_eq!(
        uploaded["size_bytes"].as_i64(),
        Some(uploaded_body.len() as i64)
    );
    let uploaded_id = Uuid::parse_str(uploaded["id"].as_str().unwrap()).unwrap();
    let uploaded_path: String =
        sqlx::query_scalar("SELECT storage_path FROM artifacts WHERE id = $1")
            .bind(uploaded_id)
            .fetch_one(&pool)
            .await
            .expect("uploaded artifact storage path");
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/artifacts/{uploaded_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read uploaded artifact body");
    assert_eq!(bytes.as_ref(), uploaded_body.as_slice());

    std::fs::write(uploaded_path, b"corrupt artifact").expect("corrupt uploaded artifact");
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/artifacts/{uploaded_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let inside_sha256 = format!("{:x}", Sha256::digest(b"inside artifact"));
    sqlx::query(
        "INSERT INTO artifacts \
         (id, job_id, attempt_id, name, storage_path, content_type, sha256, size_bytes) \
         VALUES ($1, $2, $3, 'report.txt', $4, 'text/plain', $5, 15)",
    )
    .bind(artifact_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(inside_path.to_string_lossy().as_ref())
    .bind(inside_sha256)
    .execute(&pool)
    .await
    .expect("insert artifact");

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/artifacts/{artifact_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read artifact body");
    assert_eq!(bytes.as_ref(), b"inside artifact");

    sqlx::query("UPDATE artifacts SET storage_path = $2 WHERE id = $1")
        .bind(artifact_id)
        .bind(outside_path.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("forge artifact metadata");
    let response = app
        .oneshot(
            Request::get(format!("/api/v1/artifacts/{artifact_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    fixture_cleanup::projects(&pool).await;
    let _ = std::fs::remove_dir_all(&artifact_root);
    let _ = std::fs::remove_file(&outside_path);
}

#[tokio::test]
async fn artifact_retention_expires_download_and_purges_file() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let project_name = format!("it-artifact-retention-{}", project_id.simple());
    let artifact_root =
        std::env::temp_dir().join(format!("forge-artifacts-retention-{project_id}"));
    let previous_artifacts_dir = std::env::var("CICD_ARTIFACTS_DIR").ok();
    let previous_retention_days = std::env::var("CICD_ARTIFACT_RETENTION_DAYS").ok();

    std::fs::create_dir_all(&artifact_root).expect("create artifact root");
    // SAFETY: CI runs this integration file with --test-threads=1; this test
    // restores the process-wide artifact env after its isolated scenario.
    unsafe {
        std::env::set_var("CICD_ARTIFACTS_DIR", &artifact_root);
        std::env::set_var("CICD_ARTIFACT_RETENTION_DAYS", "1");
    }

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/repo.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status) VALUES \
         ($1, $2, 'compile', 'alpine:3.21', 'echo ok', 0, 'queued')",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/jobs/{job_id}/artifacts"))
                .header("x-artifact-name", "retained.log")
                .header("content-type", "text/plain")
                .body(Body::from("retained artifact"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let uploaded = response_json(response).await;
    let artifact_id = Uuid::parse_str(uploaded["id"].as_str().unwrap()).unwrap();
    assert!(uploaded["expires_at"].as_str().is_some());
    assert!(uploaded["purged_at"].is_null());

    let storage_path: String =
        sqlx::query_scalar("SELECT storage_path FROM artifacts WHERE id = $1")
            .bind(artifact_id)
            .fetch_one(&pool)
            .await
            .expect("artifact storage path");
    assert!(std::path::Path::new(&storage_path).exists());

    sqlx::query(
        "UPDATE artifacts \
         SET expires_at = now() + interval '30 days' \
         WHERE id <> $1 AND purged_at IS NULL",
    )
    .bind(artifact_id)
    .execute(&pool)
    .await
    .expect("keep unrelated artifacts out of purge batch");

    sqlx::query("UPDATE artifacts SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(artifact_id)
        .execute(&pool)
        .await
        .expect("expire artifact");

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/artifacts/{artifact_id}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let purged = cicd::platform::purge_expired_artifacts(&pool, 10)
        .await
        .expect("purge expired artifacts");
    assert_eq!(purged, 1);
    assert!(!std::path::Path::new(&storage_path).exists());

    let purged_at: Option<time::OffsetDateTime> =
        sqlx::query_scalar("SELECT purged_at FROM artifacts WHERE id = $1")
            .bind(artifact_id)
            .fetch_one(&pool)
            .await
            .expect("purged_at");
    assert!(purged_at.is_some());
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM audit_log WHERE action = 'artifact.purged' AND resource_id = $1",
    )
    .bind(artifact_id)
    .fetch_one(&pool)
    .await
    .expect("artifact purge audit count");
    assert_eq!(audit_count, 1);

    let response = app
        .oneshot(
            Request::get(format!("/api/v1/jobs/{job_id}/artifacts"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listed = response_json(response).await;
    let artifact_id_text = artifact_id.to_string();
    assert_eq!(listed["total"], 1);
    assert_eq!(
        listed["items"][0]["id"].as_str(),
        Some(artifact_id_text.as_str())
    );
    assert!(listed["items"][0]["purged_at"].as_str().is_some());

    fixture_cleanup::projects(&pool).await;
    let _ = std::fs::remove_dir_all(&artifact_root);
    unsafe {
        match previous_artifacts_dir {
            Some(value) => std::env::set_var("CICD_ARTIFACTS_DIR", value),
            None => std::env::remove_var("CICD_ARTIFACTS_DIR"),
        }
        match previous_retention_days {
            Some(value) => std::env::set_var("CICD_ARTIFACT_RETENTION_DAYS", value),
            None => std::env::remove_var("CICD_ARTIFACT_RETENTION_DAYS"),
        }
    }
}

#[tokio::test]
async fn project_membership_writes_keep_a_maintainer_under_concurrent_changes() {
    let pool = test_pool().await;
    let app = authenticated_app(pool.clone()).await;
    let project = app
        .clone()
        .oneshot(
            Request::post("/api/v1/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"name":"membership-guard","repository_url":"https://example.invalid/guard.git"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(project.status(), StatusCode::OK);
    let project = Uuid::parse_str(response_json(project).await["id"].as_str().unwrap()).unwrap();
    let first: Uuid = sqlx::query_scalar(
        "SELECT user_id FROM project_memberships WHERE project_id = $1 AND role = 'maintainer'",
    )
    .bind(project)
    .fetch_one(&pool)
    .await
    .unwrap();
    let second = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO users (id, username, role) VALUES ($1, 'second-maintainer', 'maintainer')",
    )
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();

    let memberships = format!("/api/v1/projects/{project}/memberships");
    let set_role = |user, role| {
        Request::post(memberships.as_str())
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({"user_id": user, "role": role}).to_string(),
            ))
            .unwrap()
    };
    let remove = |user| {
        Request::delete(format!("{memberships}/{user}"))
            .body(Body::empty())
            .unwrap()
    };
    for request in [set_role(first, "developer"), remove(first)] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = response_json(response).await;
        assert_eq!(body["error"]["code"], "conflict");
        assert_eq!(
            body["error"]["message"],
            "project must keep at least one maintainer"
        );
    }
    assert_eq!(
        app.clone()
            .oneshot(set_role(second, "maintainer"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (remove_response, demote_response) = tokio::join!(
        app.clone().oneshot(remove(first)),
        app.oneshot(set_role(second, "developer")),
    );
    let mut statuses = [
        remove_response.unwrap().status(),
        demote_response.unwrap().status(),
    ];
    statuses.sort_by_key(|status| status.as_u16());
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);

    let maintainers: Vec<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM project_memberships WHERE project_id = $1 AND role = 'maintainer'",
    )
    .bind(project)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(matches!(maintainers.as_slice(), [id] if *id == first || *id == second));
}

#[tokio::test]
async fn project_memberships_enforce_project_roles_and_cascade() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let maintainer_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    let project_name = format!("it-rbac-{}", project_id.simple());
    let maintainer_name = format!("it-maintainer-{}", maintainer_id.simple());
    let viewer_name = format!("it-viewer-{}", viewer_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/repo.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO users (id, username, role) VALUES \
         ($1, $2, 'maintainer'), ($3, $4, 'viewer')",
    )
    .bind(maintainer_id)
    .bind(&maintainer_name)
    .bind(viewer_id)
    .bind(&viewer_name)
    .execute(&pool)
    .await
    .expect("insert users");

    sqlx::query(
        "INSERT INTO project_memberships (project_id, user_id, role) VALUES \
         ($1, $2, 'maintainer'), ($1, $3, 'viewer')",
    )
    .bind(project_id)
    .bind(maintainer_id)
    .bind(viewer_id)
    .execute(&pool)
    .await
    .expect("insert memberships");

    let invalid_role = sqlx::query(
        "INSERT INTO project_memberships (project_id, user_id, role) VALUES ($1, $2, 'admin')",
    )
    .bind(project_id)
    .bind(maintainer_id)
    .execute(&pool)
    .await;
    assert!(invalid_role.is_err(), "admin is not a project role");

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(viewer_id)
        .execute(&pool)
        .await
        .expect("delete viewer");
    let viewer_memberships: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project_memberships WHERE user_id = $1")
            .bind(viewer_id)
            .fetch_one(&pool)
            .await
            .expect("count viewer memberships");
    assert_eq!(viewer_memberships, 0);

    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(project_id)
        .execute(&pool)
        .await
        .expect("delete project");
    let remaining_memberships: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project_memberships WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("count project memberships");
    assert_eq!(remaining_memberships, 0);
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(maintainer_id)
        .execute(&pool)
        .await
        .expect("cleanup maintainer");
}

#[tokio::test]
async fn job_retry_preserves_attempt_logs_and_appends_to_new_attempt() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let first_attempt_id = Uuid::new_v4();
    let project_name = format!("it-attempts-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/repo.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, finished_at) \
         VALUES ($1, $2, 'main', 'failed', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'failed')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, finished_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo old', 0, 'failed', now())",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, finished_at) \
         VALUES ($1, $2, 1, 'failed', 'initial', now())",
    )
    .bind(first_attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert first attempt");
    sqlx::query(
        "INSERT INTO job_logs (job_id, attempt_id, sequence, message) VALUES ($1, $2, 1, 'old failure')",
    )
    .bind(job_id)
    .bind(first_attempt_id)
    .execute(&pool)
    .await
    .expect("insert old log");

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/jobs/{job_id}/retry"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let attempts: Vec<(Uuid, i32, String)> = sqlx::query_as(
        "SELECT id, attempt_no, status FROM execution_attempts WHERE job_id = $1 ORDER BY attempt_no",
    )
    .bind(job_id)
    .fetch_all(&pool)
    .await
    .expect("select attempts");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0], (first_attempt_id, 1, "failed".to_owned()));
    assert_eq!(attempts[1].1, 2);
    assert_eq!(attempts[1].2, "queued");
    let second_attempt_id = attempts[1].0;
    let retry_queue_state: String =
        sqlx::query_scalar("SELECT state FROM job_queue WHERE attempt_id = $1")
            .bind(second_attempt_id)
            .fetch_one(&pool)
            .await
            .expect("select retry queue state");
    assert_eq!(retry_queue_state, "queued");

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/jobs/{job_id}/attempts/{first_attempt_id}/logs/page"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let old_logs = response_json(response).await;
    assert_eq!(old_logs["total"], 1);
    assert_eq!(old_logs["items"].as_array().unwrap().len(), 1);
    assert_eq!(old_logs["items"][0]["message"], "old failure");

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/jobs/{job_id}/logs/page"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let newest_logs = response_json(response).await;
    assert_eq!(newest_logs["total"], 0);
    assert!(newest_logs["items"].as_array().unwrap().is_empty());

    let response = app
        .oneshot(
            Request::post(format!("/api/v1/jobs/{job_id}/logs"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"message":"new attempt log"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let new_log = response_json(response).await;
    assert_eq!(new_log["attempt_id"], second_attempt_id.to_string());
    assert_eq!(new_log["sequence"], 1);

    let counts: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT attempt_id, count(*) FROM job_logs WHERE job_id = $1 GROUP BY attempt_id ORDER BY attempt_id",
    )
    .bind(job_id)
    .fetch_all(&pool)
    .await
    .expect("count logs");
    assert_eq!(counts.len(), 2);
    assert!(
        counts
            .iter()
            .any(|(id, count)| *id == first_attempt_id && *count == 1)
    );
    assert!(
        counts
            .iter()
            .any(|(id, count)| *id == second_attempt_id && *count == 1)
    );

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn retry_waits_for_embedded_execution_reservation_release() {
    let pool = test_pool().await;
    let running: cicd::runner::RunningJobs = Default::default();
    let app = authenticated_app_with_running(
        pool.clone(),
        cicd::git_host::GitConfig::default(),
        Some(running.clone()),
    )
    .await;
    for endpoint in ["job", "pipeline"] {
        let project = Uuid::new_v4();
        let pipeline = Uuid::new_v4();
        let stage = Uuid::new_v4();
        let job = Uuid::new_v4();
        let sibling = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let lease = Uuid::new_v4();
        sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,$2,'https://example.invalid/retry.git')")
            .bind(project).bind(format!("embedded-retry-{project}"))
            .execute(&pool).await.expect("insert project");
        sqlx::query("INSERT INTO pipelines(id,project_id,git_ref,status,finished_at) VALUES($1,$2,'main','failed',now())")
            .bind(pipeline).bind(project).execute(&pool).await.expect("insert pipeline");
        seed_current_execution_plan(&pool, pipeline, &format!("job-{job}")).await;
        sqlx::query("INSERT INTO stages(id,pipeline_id,name,position,status) VALUES($1,$2,'build',0,'failed')")
            .bind(stage).bind(pipeline).execute(&pool).await.expect("insert stage");
        for (id, position, status) in [(job, 0, "canceled"), (sibling, 1, "running")] {
            sqlx::query("INSERT INTO jobs(id,stage_id,name,image,command,position,status) VALUES($1,$2,$3,'alpine:3.21','true',$4,$5)")
                .bind(id).bind(stage).bind(format!("job-{id}")).bind(position).bind(status)
                .execute(&pool).await.expect("insert job");
        }
        sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger,finished_at) VALUES($1,$2,1,'canceled','initial',now())")
            .bind(attempt).bind(job).execute(&pool).await.expect("insert canceled attempt");
        sqlx::query("INSERT INTO job_leases(id,job_id,attempt_id,runner_name,lease_status,generation,lease_expires_at,completed_at,terminal_status) VALUES($1,$2,$3,'embedded','canceled',1,now(),now(),'canceled')")
            .bind(lease).bind(job).bind(attempt).execute(&pool).await.expect("insert closed embedded lease");
        let original_lease: serde_json::Value =
            sqlx::query_scalar("SELECT to_jsonb(l) FROM job_leases l WHERE id=$1")
                .bind(lease)
                .fetch_one(&pool)
                .await
                .expect("read original lease");
        let path = if endpoint == "job" {
            format!("/api/v1/jobs/{job}/retry")
        } else {
            format!("/api/v1/pipelines/{pipeline}/retry")
        };
        use cicd::runner::ExecutionReservation;
        let other = ExecutionReservation::Native {
            attempt: Uuid::new_v4(),
            child_pid: None,
        };
        running.lock().await.insert(sibling, other);
        for reservation in [
            ExecutionReservation::Preparing,
            ExecutionReservation::Native {
                attempt,
                child_pid: None,
            },
        ] {
            running.lock().await.insert(job, reservation);
            let response = app
                .clone()
                .oneshot(Request::post(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::CONFLICT,
                "{endpoint}: embedded reservation {reservation:?} must block retry"
            );
            let counts: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM execution_attempts WHERE job_id=$1),(SELECT count(*) FROM job_queue WHERE job_id=$1)")
                .bind(job).fetch_one(&pool).await.expect("read retry effects");
            assert_eq!(
                counts,
                (1, 0),
                "denied retry must not append or enqueue an attempt"
            );
            let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=$1")
                .bind(job)
                .fetch_one(&pool)
                .await
                .expect("read original status");
            assert_eq!(status, "canceled");
            let unchanged_lease: serde_json::Value =
                sqlx::query_scalar("SELECT to_jsonb(l) FROM job_leases l WHERE id=$1")
                    .bind(lease)
                    .fetch_one(&pool)
                    .await
                    .expect("read retained lease");
            assert_eq!(unchanged_lease, original_lease);
        }
        running.lock().await.remove(&job);
        // Hold the pipeline row to prove retry keeps the reservation mutex
        // while waiting for its DB publication, matching cancellation's order.
        let mut fence = pool.begin().await.expect("hold pipeline publication");
        sqlx::query("SELECT id FROM pipelines WHERE id=$1 FOR UPDATE")
            .bind(pipeline)
            .execute(&mut *fence)
            .await
            .expect("lock pipeline");
        let response = tokio::spawn(
            app.clone()
                .oneshot(Request::post(&path).body(Body::empty()).unwrap()),
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if running.try_lock().is_err() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("retry must acquire reservation mutex before pipeline lock");
        assert!(!response.is_finished(), "publication is still fenced");
        fence.commit().await.expect("release pipeline publication");
        let response = tokio::time::timeout(std::time::Duration::from_secs(5), response)
            .await
            .expect("retry completes after publication fence release")
            .expect("retry task")
            .expect("retry response");
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "unrelated running job must not block retry"
        );
        let counts: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM execution_attempts WHERE job_id=$1),(SELECT count(*) FROM job_queue WHERE job_id=$1 AND state='queued')")
            .bind(job).fetch_one(&pool).await.expect("read accepted retry effects");
        assert_eq!(counts, (2, 1));
        assert_eq!(running.lock().await.get(&sibling), Some(&other));
        let sibling_status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=$1")
            .bind(sibling)
            .fetch_one(&pool)
            .await
            .expect("read sibling status");
        assert_eq!(sibling_status, "running");
        running.lock().await.remove(&sibling);
    }
}

#[tokio::test]
async fn manual_job_start_materializes_queue_row() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let project_name = format!("it-manual-queue-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/manual-queue.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) \
         VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    seed_current_execution_plan(&pool, pipeline_id, "deploy-prod").await;
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'deploy', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, manual) \
         VALUES ($1, $2, 'deploy-prod', 'alpine:3.21', 'echo deploy', 0, 'queued', true)",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert manual job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert manual attempt");

    let initially_queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM job_queue WHERE attempt_id = $1")
            .bind(attempt_id)
            .fetch_one(&pool)
            .await
            .expect("count initial queue rows");
    assert_eq!(initially_queued, 0);

    let app = authenticated_app(pool.clone()).await;
    let start = || {
        Request::post(format!("/api/v1/jobs/{job_id}/start"))
            .body(Body::empty())
            .unwrap()
    };
    let (first, second) = tokio::join!(app.clone().oneshot(start()), app.oneshot(start()));
    let mut statuses = [first.unwrap().status(), second.unwrap().status()];
    statuses.sort_by_key(StatusCode::as_u16);
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);

    let (manual, queue_state, queue_completed_at): (bool, String, Option<time::OffsetDateTime>) =
        sqlx::query_as(
            "SELECT j.manual, q.state, q.completed_at \
         FROM jobs j \
         JOIN job_queue q ON q.job_id = j.id \
         WHERE j.id = $1 AND q.attempt_id = $2",
        )
        .bind(job_id)
        .bind(attempt_id)
        .fetch_one(&pool)
        .await
        .expect("fetch manual queue state");
    assert!(!manual);
    assert_eq!(queue_state, "queued");
    assert!(queue_completed_at.is_none());

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn job_log_page_is_bounded_and_searchable() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let other_attempt_id = Uuid::new_v4();
    let project_name = format!("it-log-page-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/log-page.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'running')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo test', 0, 'running')",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'initial', now())",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    for (sequence, message) in [
        (1, "compile started"),
        (2, "unit error: expected status"),
        (3, "compile finished (100%)"),
    ] {
        sqlx::query(
            "INSERT INTO job_logs (job_id, attempt_id, sequence, message) VALUES ($1, $2, $3, $4)",
        )
        .bind(job_id)
        .bind(attempt_id)
        .bind(sequence)
        .bind(message)
        .execute(&pool)
        .await
        .expect("insert log");
    }

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page?limit=2"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let first_page = response_json(response).await;
    assert_eq!(first_page["items"].as_array().unwrap().len(), 2);
    assert_eq!(first_page["items"][0]["sequence"], 1);
    assert_eq!(first_page["items"][1]["sequence"], 2);
    assert_eq!(first_page["next_after"], 2);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page?limit=2&after=2"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let second_page = response_json(response).await;
    assert_eq!(second_page["items"].as_array().unwrap().len(), 1);
    assert_eq!(second_page["items"][0]["sequence"], 3);
    assert!(second_page["next_after"].is_null());

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/jobs/{job_id}/logs/page?limit=10&q=ERROR"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let search_page = response_json(response).await;
    assert_eq!(search_page["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        search_page["items"][0]["message"],
        "unit error: expected status"
    );

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/jobs/{job_id}/logs/page?limit=10&q=100%25"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let literal_search = response_json(response).await;
    assert_eq!(literal_search["total"], 1);
    assert_eq!(literal_search["items"][0]["sequence"], 3);

    // K4.2: tail window via `before` returns the newest rows below the cursor
    // in ascending order, with total + has_more_before diagnostics.
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page?limit=2&before=4&after=-1"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let tail_page = response_json(response).await;
    assert_eq!(tail_page["items"].as_array().unwrap().len(), 2);
    // Tail window returns the rows adjacent to the cursor (newest below it).
    assert_eq!(tail_page["items"][0]["sequence"], 2);
    assert_eq!(tail_page["items"][1]["sequence"], 3);
    assert_eq!(tail_page["total"], 3);
    assert_eq!(tail_page["has_more_before"], true);
    // next_after doubles as the backward cursor for the next tail window.
    assert_eq!(tail_page["next_after"], 2);

    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page?limit=5&before=4"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let full_tail = response_json(response).await;
    assert_eq!(full_tail["items"].as_array().unwrap().len(), 3);
    assert_eq!(full_tail["has_more_before"], false);

    // Forward pages now carry total too.
    assert_eq!(first_page["total"], 3);

    let response = app
        .oneshot(
            Request::get(format!(
                "/api/v1/jobs/{job_id}/attempts/{other_attempt_id}/logs/page?limit=2"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn cancel_pipeline_marks_open_attempts_canceled() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let running_job_id = Uuid::new_v4();
    let queued_job_id = Uuid::new_v4();
    let running_attempt_id = Uuid::new_v4();
    let queued_attempt_id = Uuid::new_v4();
    let running_lease_id = Uuid::new_v4();
    let project_name = format!("it-cancel-attempts-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/repo.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, started_at) \
         VALUES ($1, $2, 'main', 'running', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, started_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'sleep 30', 0, 'running', now())",
    )
    .bind(running_job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert running job");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status) \
         VALUES ($1, $2, 'lint', 'alpine:3.21', 'echo lint', 1, 'queued')",
    )
    .bind(queued_job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert queued job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'initial', now())",
    )
    .bind(running_attempt_id)
    .bind(running_job_id)
    .execute(&pool)
    .await
    .expect("insert running attempt");
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_name, lease_status, generation, lease_expires_at, embedded_dispatch) \
         VALUES ($1, $2, $3, 'embedded', 'active', 1, now() + interval '10 minutes', 'docker')",
    )
    .bind(running_lease_id)
    .bind(running_job_id)
    .bind(running_attempt_id)
    .execute(&pool)
    .await
    .expect("insert active lease");
    let mut queued_tx = pool.begin().await.expect("begin queued queue setup");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(queued_attempt_id)
    .bind(queued_job_id)
    .execute(&mut *queued_tx)
    .await
    .expect("insert queued attempt");
    sqlx::query(
        "INSERT INTO job_queue \
         (id, job_id, attempt_id, pipeline_id, stage_id, state, leased_at, lease_id) \
         VALUES ($1, $2, $3, $4, $5, 'leased', now(), $6)",
    )
    .bind(Uuid::new_v4())
    .bind(running_job_id)
    .bind(running_attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .bind(running_lease_id)
    .execute(&pool)
    .await
    .expect("insert leased queue row");
    sqlx::query(
        "INSERT INTO job_queue (id, job_id, attempt_id, pipeline_id, stage_id, state, not_before) \
         VALUES ($1, $2, $3, $4, $5, 'queued', now() + interval '1 day')",
    )
    .bind(Uuid::new_v4())
    .bind(queued_job_id)
    .bind(queued_attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .execute(&mut *queued_tx)
    .await
    .expect("insert queued queue row");
    queued_tx.commit().await.expect("commit queued queue setup");

    let app = authenticated_app(pool.clone()).await;
    let cancel = || {
        Request::post(format!("/api/v1/pipelines/{pipeline_id}/cancel"))
            .body(Body::empty())
            .unwrap()
    };
    let state = || async {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT jsonb_build_array(
                (SELECT to_jsonb(p) FROM pipelines p WHERE p.id=$1),
                (SELECT to_jsonb(s) FROM stages s WHERE s.id=$2),
                (SELECT jsonb_agg(j ORDER BY j.id) FROM jobs j WHERE j.stage_id=$2),
                (SELECT jsonb_agg(a ORDER BY a.id) FROM execution_attempts a WHERE a.id IN ($3,$4)),
                (SELECT to_jsonb(l) FROM job_leases l WHERE l.id=$5),
                (SELECT jsonb_agg(q ORDER BY q.id) FROM job_queue q WHERE q.pipeline_id=$1)
            )",
        )
        .bind(pipeline_id)
        .bind(stage_id)
        .bind(running_attempt_id)
        .bind(queued_attempt_id)
        .bind(running_lease_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = state().await;

    let mut claiming = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM job_queue WHERE attempt_id=$1 FOR UPDATE")
        .bind(queued_attempt_id)
        .execute(&mut *claiming)
        .await
        .unwrap();
    let busy = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        app.clone().oneshot(cancel()),
    )
    .await
    .expect("cancel finishes while another transaction owns the queue row")
    .unwrap();
    assert_eq!(busy.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(busy).await["error"]["message"],
        "pipeline execution is busy"
    );
    assert_eq!(state().await, before);
    claiming.rollback().await.unwrap();

    sqlx::query(
        "CREATE FUNCTION fail_test_stage_cancel() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             RAISE EXCEPTION 'injected stage cancellation failure';
         END;
         $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_test_stage_cancel BEFORE UPDATE ON stages
         FOR EACH ROW WHEN (NEW.status='canceled') EXECUTE FUNCTION fail_test_stage_cancel()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let failed = app.clone().oneshot(cancel()).await.unwrap();
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(state().await, before);
    sqlx::query("DROP TRIGGER fail_test_stage_cancel ON stages")
        .execute(&pool)
        .await
        .unwrap();

    let response = app.clone().oneshot(cancel()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let accepted = state().await;
    assert_eq!(
        app.oneshot(cancel()).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        state().await,
        accepted,
        "a repeated cancel must be read-only"
    );

    let open_attempts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM execution_attempts \
         WHERE id IN ($1, $2) AND status IN ('queued','running')",
    )
    .bind(running_attempt_id)
    .bind(queued_attempt_id)
    .fetch_one(&pool)
    .await
    .expect("count open attempts");
    assert_eq!(open_attempts, 0);

    let canceled_attempts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM execution_attempts \
         WHERE id IN ($1, $2) AND status = 'canceled' AND finished_at IS NOT NULL",
    )
    .bind(running_attempt_id)
    .bind(queued_attempt_id)
    .fetch_one(&pool)
    .await
    .expect("count canceled attempts");
    assert_eq!(canceled_attempts, 2);

    let canceled_jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE id IN ($1, $2) AND status = 'canceled'",
    )
    .bind(running_job_id)
    .bind(queued_job_id)
    .fetch_one(&pool)
    .await
    .expect("count canceled jobs");
    assert_eq!(canceled_jobs, 2);

    sqlx::query("UPDATE job_leases SET lease_expires_at=now() WHERE id=$1")
        .bind(running_lease_id)
        .execute(&pool)
        .await
        .unwrap();
    cicd::runner::reconcile_expired_leases(&pool).await.unwrap();
    let awaiting_native_stop: bool = sqlx::query_scalar(
        "SELECT lease_status='active' AND cancel_requested_at IS NOT NULL
           AND terminal_status IS NULL AND completed_at IS NULL AND completion_received_at IS NULL
         FROM job_leases WHERE id=$1",
    )
    .bind(running_lease_id)
    .fetch_one(&pool)
    .await
    .expect("fetch cancellation custody");
    assert!(
        awaiting_native_stop,
        "lease expiry is not native stop proof"
    );

    let canceled_queue_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) \
         FROM job_queue \
         WHERE attempt_id IN ($1, $2) AND state = 'canceled' AND completed_at IS NOT NULL",
    )
    .bind(running_attempt_id)
    .bind(queued_attempt_id)
    .fetch_one(&pool)
    .await
    .expect("count canceled queue rows");
    assert_eq!(canceled_queue_rows, 2);

    // A replacement without the original executor may confirm only a lease
    // whose dispatch was never authorized.
    let pending_lease_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO job_leases
         (id, job_id, attempt_id, runner_name, generation, lease_expires_at, cancel_requested_at, embedded_dispatch)
         VALUES ($1,$2,$3,'embedded',1,now(),now(),'pending')",
    )
    .bind(pending_lease_id)
    .bind(queued_job_id)
    .bind(queued_attempt_id)
    .execute(&pool)
    .await
    .unwrap();
    let mut config = cicd::runner::RuntimeRunnerConfig::from_config(
        &cicd::config::RuntimeConfig::test_default(),
    );
    config.mode = cicd::config::RunnerMode::HostShell;
    let worker = tokio::spawn(cicd::runner::supervisor_loop_with_config(
        pool.clone(),
        Default::default(),
        config,
    ));
    let confirmed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let done = sqlx::query_scalar::<_, bool>(
                "SELECT lease_status='canceled' AND completion_received_at IS NOT NULL
                 FROM job_leases WHERE id=$1",
            )
            .bind(pending_lease_id)
            .fetch_one(&pool)
            .await
            .unwrap();
            if done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await;
    worker.abort();
    let _ = worker.await;
    assert!(
        confirmed.is_ok(),
        "never-authorized dispatch was not closed"
    );
    assert_eq!(
        state().await[4]["completion_received_at"],
        serde_json::Value::Null,
        "Docker dispatch must still wait for native stop proof"
    );

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn cancel_pipeline_signals_external_runner_until_confirmed() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let lease_id = Uuid::new_v4();
    let project_name = format!("it-external-cancel-{}", namespace.simple());
    let runner_credential = format!("cicd_runner_{}", namespace.simple());
    let lease_token = format!("lease-{}", namespace.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/repo.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, started_at) \
         VALUES ($1, $2, 'main', 'running', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, started_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'sleep 30', 0, 'running', now())",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'runner', now())",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, token_hint, credential_expires_at, capabilities) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now(), $3, 'cancel-test', now() + interval '1 day', '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&runner_credential))
    .execute(&pool)
    .await
    .expect("insert runner");
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_id, runner_name, lease_status, generation, lease_expires_at, \
          lease_token_hash, ack_deadline, acknowledged_at, runner_protocol_version) \
         VALUES ($1, $2, $3, $4, 'external', 'active', 1, now() + interval '10 minutes', \
                 $5, now() + interval '30 seconds', now(), 1)",
    )
    .bind(lease_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(runner_id)
    .bind(cicd_app::auth::hash_token(&lease_token))
    .execute(&pool)
    .await
    .expect("insert external lease");
    sqlx::query(
        "INSERT INTO job_queue \
         (id, job_id, attempt_id, pipeline_id, stage_id, state, leased_at, lease_id) \
         VALUES ($1, $2, $3, $4, $5, 'leased', now(), $6)",
    )
    .bind(Uuid::new_v4())
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .bind(lease_id)
    .execute(&pool)
    .await
    .expect("insert leased queue row");

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/pipelines/{pipeline_id}/cancel"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let (
        job_status,
        attempt_status,
        pipeline_status,
        queue_state,
        lease_status,
        terminal_status,
        lease_completed_at,
        cancel_requested_at,
    ): CanceledExternalLeaseState = sqlx::query_as(
        "SELECT j.status, a.status, p.status, q.state, l.lease_status, l.terminal_status, \
                l.completed_at, l.cancel_requested_at \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_leases l ON l.attempt_id = a.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("fetch canceled external lease state");
    assert_eq!(job_status, "canceled");
    assert_eq!(attempt_status, "canceled");
    assert_eq!(pipeline_status, "canceled");
    assert_eq!(queue_state, "canceled");
    assert_eq!(lease_status, "active");
    assert!(terminal_status.is_none());
    assert!(lease_completed_at.is_none());
    assert!(cancel_requested_at.is_some());

    for endpoint in [
        format!("/api/v1/jobs/{job_id}/retry"),
        format!("/api/v1/pipelines/{pipeline_id}/retry"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::post(endpoint).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let state: (String, Option<time::OffsetDateTime>, i64) = sqlx::query_as(
            "SELECT lease_status,completed_at,(SELECT count(*) FROM execution_attempts WHERE job_id=$2) FROM job_leases WHERE id=$1",
        )
        .bind(lease_id)
        .bind(job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, ("active".to_owned(), None, 1));
    }

    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/runner/leases/{lease_id}/control"))
                .header("authorization", format!("Bearer {runner_credential}"))
                .header("x-runner-protocol-version", "1")
                .header("x-lease-token", &lease_token)
                .header("x-fencing-token", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let control = response_json(response).await;
    assert_eq!(control["protocolVersion"], 1);
    assert_eq!(control["cancelRequested"], true);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/complete"))
                .header("authorization", format!("Bearer {runner_credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "attemptId": attempt_id,
                        "outcome": "success",
                        "exitCode": 0,
                        "finishedAt": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/runner/leases/{lease_id}/complete"))
                .header("authorization", format!("Bearer {runner_credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "leaseToken": lease_token,
                        "fencingToken": 1,
                        "attemptId": attempt_id,
                        "outcome": "canceled",
                        "finishedAt": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),
                        "diagnostic": "runner cancellation requested"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let completed = response_json(response).await;
    assert_eq!(completed["terminalStatus"], "canceled");

    let (lease_status, terminal_status, completed_at): (
        String,
        Option<String>,
        Option<time::OffsetDateTime>,
    ) = sqlx::query_as(
        "SELECT lease_status, terminal_status, completed_at FROM job_leases WHERE id = $1",
    )
    .bind(lease_id)
    .fetch_one(&pool)
    .await
    .expect("fetch confirmed canceled lease");
    assert_eq!(lease_status, "canceled");
    assert_eq!(terminal_status.as_deref(), Some("canceled"));
    assert!(completed_at.is_some());

    let stale_lease_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_id, runner_name, lease_status, generation, lease_expires_at, \
          lease_token_hash, ack_deadline, acknowledged_at, runner_protocol_version) \
         VALUES ($1, $2, $3, $4, 'external', 'active', 2, now() + interval '10 minutes', \
                 $5, now() + interval '30 seconds', now(), 1)",
    )
    .bind(stale_lease_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(runner_id)
    .bind(cicd_app::auth::hash_token(&format!("stale-{lease_token}")))
    .execute(&pool)
    .await
    .expect("insert stale active external lease");

    // Administrative terminal metadata or expiry does not prove an acknowledged runner stopped.
    for state in ["active", "expired", "canceled"] {
        sqlx::query("UPDATE job_leases SET lease_status=$2,completed_at=CASE WHEN $2='active' THEN NULL ELSE now() END,terminal_status=CASE WHEN $2='active' THEN NULL ELSE 'canceled' END WHERE id=$1")
            .bind(stale_lease_id).bind(state).execute(&pool).await.unwrap();
        for endpoint in [
            format!("/api/v1/jobs/{job_id}/retry"),
            format!("/api/v1/pipelines/{pipeline_id}/retry"),
        ] {
            let response = app
                .clone()
                .oneshot(Request::post(endpoint).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            let current:(String,bool,i64)=sqlx::query_as("SELECT lease_status,completion_received_at IS NULL,(SELECT count(*) FROM execution_attempts WHERE job_id=$2) FROM job_leases WHERE id=$1")
                .bind(stale_lease_id).bind(job_id).fetch_one(&pool).await.unwrap();
            assert_eq!(current, (state.to_owned(), true, 1));
        }
    }
    sqlx::query("UPDATE job_leases SET lease_status='active',completed_at=NULL,terminal_status=NULL WHERE id=$1")
        .bind(stale_lease_id).execute(&pool).await.unwrap();
    let response=app.clone().oneshot(
        Request::post(format!("/api/v1/runner/leases/{stale_lease_id}/complete"))
            .header("authorization",format!("Bearer {runner_credential}"))
            .header("content-type","application/json")
            .body(Body::from(serde_json::json!({"protocolVersion":1,"leaseToken":format!("stale-{lease_token}"),"fencingToken":2,"attemptId":attempt_id,"outcome":"canceled","finishedAt":OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")}).to_string())).unwrap()
    ).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let confirmed: bool =
        sqlx::query_scalar("SELECT completion_received_at IS NOT NULL FROM job_leases WHERE id=$1")
            .bind(stale_lease_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(confirmed);

    // Both entry points serialize on the pipeline and publish only one retry attempt.
    let (job_retry, pipeline_retry) = tokio::join!(
        app.clone().oneshot(
            Request::post(format!("/api/v1/jobs/{job_id}/retry"))
                .body(Body::empty())
                .unwrap()
        ),
        app.clone().oneshot(
            Request::post(format!("/api/v1/pipelines/{pipeline_id}/retry"))
                .body(Body::empty())
                .unwrap()
        )
    );
    let statuses = [
        job_retry.unwrap().status(),
        pipeline_retry.unwrap().status(),
    ];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::CONFLICT)
            .count(),
        1
    );
    let attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM execution_attempts WHERE job_id=$1")
            .bind(job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, 2);
    let active_leases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_leases WHERE job_id = $1 AND lease_status = 'active'",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("count active leases after retry");
    assert_eq!(active_leases, 0);
    let (retried_job_status, latest_attempt_status, queue_state): (String, String, String) =
        sqlx::query_as(
            "SELECT j.status, a.status, q.state \
             FROM jobs j \
             JOIN LATERAL ( \
                 SELECT id, status \
                 FROM execution_attempts \
                 WHERE job_id = j.id \
                 ORDER BY attempt_no DESC \
                 LIMIT 1 \
             ) a ON TRUE \
             JOIN job_queue q ON q.attempt_id = a.id \
             WHERE j.id = $1",
        )
        .bind(job_id)
        .fetch_one(&pool)
        .await
        .expect("fetch retried job state");
    assert_eq!(retried_job_status, "queued");
    assert_eq!(latest_attempt_status, "queued");
    assert_eq!(queue_state, "queued");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn embedded_runner_closes_lease_when_prepare_fails() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let project_name = format!("it-runner-lease-{}", project_id.simple());
    let missing_repo = std::env::temp_dir().join(format!("forge-missing-{project_id}.git"));

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind(missing_repo.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, timeout_seconds) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', 0, 'queued', 5)",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;

    let runtime = cicd::config::RuntimeConfig::test_default();
    cicd::runner::run_job_with_config(
        pool.clone(),
        job_id,
        cicd::runner::RunningJobs::default(),
        cicd::runner::RuntimeRunnerConfig::from_config(&runtime),
    )
    .await;

    let (job_status, job_finished_at): (String, Option<time::OffsetDateTime>) =
        sqlx::query_as("SELECT status, finished_at FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(&pool)
            .await
            .expect("fetch job");
    assert_eq!(job_status, "failed");
    assert!(job_finished_at.is_some());

    let (attempt_status, attempt_finished_at, attempt_error): (
        String,
        Option<time::OffsetDateTime>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT status, finished_at, error_tail FROM execution_attempts WHERE id = $1",
    )
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .expect("fetch attempt");
    assert_eq!(attempt_status, "failed");
    assert!(attempt_finished_at.is_some());
    assert!(
        attempt_error
            .as_deref()
            .is_some_and(|error| error.contains("runner: internal failure"))
    );

    let (lease_status, terminal_status, completed_at, lease_error, generation): (
        String,
        Option<String>,
        Option<time::OffsetDateTime>,
        Option<String>,
        i64,
    ) = sqlx::query_as(
        "SELECT lease_status, terminal_status, completed_at, error_tail, generation \
         FROM job_leases WHERE job_id = $1 AND attempt_id = $2",
    )
    .bind(job_id)
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .expect("fetch lease");
    assert_eq!(lease_status, "completed");
    assert_eq!(terminal_status.as_deref(), Some("failed"));
    assert!(completed_at.is_some());
    assert_eq!(generation, 1);
    assert!(
        lease_error
            .as_deref()
            .is_some_and(|error| error.contains("runner: internal failure"))
    );

    let active_leases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_leases WHERE job_id = $1 AND lease_status = 'active'",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("count active leases");
    assert_eq!(active_leases, 0);

    let (queue_state, queue_completed_at): (String, Option<time::OffsetDateTime>) =
        sqlx::query_as("SELECT state, completed_at FROM job_queue WHERE attempt_id = $1")
            .bind(attempt_id)
            .fetch_one(&pool)
            .await
            .expect("fetch embedded runner queue row");
    assert_eq!(queue_state, "completed");
    assert!(queue_completed_at.is_some());

    let completion: (bool, bool) = sqlx::query_as(
        "SELECT acknowledged_at IS NOT NULL, completion_received_at IS NOT NULL FROM job_leases WHERE attempt_id=$1",
    )
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(completion, (false, false));

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn embedded_workspace_uses_pin_and_retains_failed_attempt_without_deleting_old_files() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .try_init();
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let root = std::env::temp_dir().join(format!("forge-workspace-db-{project_id}"));
    let repository = root.join("repository");
    std::fs::create_dir_all(&repository).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&repository)
            .output()
            .unwrap();
        assert!(output.status.success(), "Git fixture command failed");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "--initial-branch=main"]);
    git(&["config", "user.name", "Workspace fixture"]);
    git(&["config", "user.email", "workspace@example.invalid"]);
    std::fs::write(repository.join("tracked.txt"), "old").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "old"]);
    let pin = git(&["rev-parse", "HEAD"]);
    std::fs::write(repository.join("tracked.txt"), "new").unwrap();
    git(&["commit", "-am", "new"]);

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-owned-workspace-{project_id}"))
        .bind(repository.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO pipelines (id, project_id, git_ref, commit_sha, status) VALUES ($1, $2, 'main', $3, 'queued')")
        .bind(pipeline_id).bind(project_id).bind(&pin).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO stages (id, pipeline_id, name, position, status) VALUES ($1, $2, 'test', 0, 'queued')")
        .bind(stage_id).bind(pipeline_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO jobs (id, stage_id, name, image, command, position, status, timeout_seconds) VALUES ($1, $2, 'pinned-check', 'unused-shell-image', $3, 0, 'queued', 5)")
        .bind(job_id).bind(stage_id)
        .bind("test \"$(cat tracked.txt)\" = old && echo verified-pinned-old && printf dirty > untracked.txt")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) VALUES ($1, $2, 1, 'queued', 'initial')")
        .bind(attempt_id).bind(job_id).execute(&pool).await.unwrap();
    seed_current_execution_plan(&pool, pipeline_id, "pinned-check").await;
    let old_directory = std::env::temp_dir().join(format!("forge-runner-{job_id}"));
    std::fs::create_dir(&old_directory).unwrap();
    std::fs::write(
        old_directory.join("do-not-delete"),
        "foreign previous workspace",
    )
    .unwrap();
    let mut config = cicd::runner::RuntimeRunnerConfig::from_config(
        &cicd::config::RuntimeConfig::test_default(),
    );
    config.mode = cicd::config::RunnerMode::HostShell;
    config.keep_workspace = false;
    config.git_root = root.join("bare-repositories");
    config.artifacts.root = root.join("artifacts");
    let attempts = |id: Uuid| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("attempt-{id}-"))
            })
            .map(|entry| entry.path())
            .collect()
    };
    cicd::runner::run_job_with_config(
        pool.clone(),
        job_id,
        cicd::runner::RunningJobs::default(),
        config.clone(),
    )
    .await;
    let (status, terminal, generation): (String, Option<String>, i64) = sqlx::query_as(
        "SELECT a.status, l.terminal_status, l.generation FROM execution_attempts a JOIN job_leases l ON l.attempt_id = a.id WHERE a.id = $1")
        .bind(attempt_id).fetch_one(&pool).await.unwrap();
    let logs: String = sqlx::query_scalar(
        "SELECT COALESCE(string_agg(message, E'\\n' ORDER BY sequence), '') FROM job_logs WHERE attempt_id = $1",
    )
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), terminal.as_deref(), generation),
        ("success", Some("success"), 1),
        "attempt logs: {logs}"
    );
    let completion: (bool, bool) = sqlx::query_as(
        "SELECT acknowledged_at IS NOT NULL, completion_received_at IS NOT NULL FROM job_leases WHERE attempt_id=$1",
    )
    .bind(attempt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(completion, (true, true));
    assert!(
        attempts(attempt_id).is_empty(),
        "cleanup follows persisted completion"
    );
    assert_eq!(
        std::fs::read_to_string(old_directory.join("do-not-delete")).unwrap(),
        "foreign previous workspace"
    );
    assert!(logs.contains("verified-pinned-old"));

    let retry_id = Uuid::new_v4();
    sqlx::query(
        "UPDATE pipelines SET status = 'queued', finished_at = NULL, commit_sha = $2 WHERE id = $1",
    )
    .bind(pipeline_id)
    .bind("f".repeat(40))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE stages SET status = 'queued' WHERE id = $1")
        .bind(stage_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET status = 'queued', finished_at = NULL WHERE id = $1")
        .bind(job_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) VALUES ($1, $2, 2, 'queued', 'job_retry')")
        .bind(retry_id).bind(job_id).execute(&pool).await.unwrap();
    cicd::runner::run_job_with_config(
        pool.clone(),
        job_id,
        cicd::runner::RunningJobs::default(),
        config,
    )
    .await;
    let (status, terminal, generation): (String, String, i64) = sqlx::query_as(
        "SELECT a.status, l.terminal_status, l.generation FROM execution_attempts a JOIN job_leases l ON l.attempt_id = a.id WHERE a.id = $1")
        .bind(retry_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        (status.as_str(), terminal.as_str(), generation),
        ("failed", "failed", 2)
    );
    let retained = attempts(retry_id);
    assert_eq!(retained.len(), 1);
    let marker: serde_json::Value =
        serde_json::from_slice(&std::fs::read(retained[0].join(".forge-attempt.json")).unwrap())
            .unwrap();
    assert_eq!(marker["attempt_id"], retry_id.to_string());
    assert_eq!(marker["generation"], 2);
    assert!(old_directory.join("do-not-delete").exists());
    std::fs::remove_dir_all(&retained[0]).unwrap();
    std::fs::remove_dir_all(old_directory).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    pool.close().await;
}

#[tokio::test]
async fn expired_job_lease_is_reconciled_to_failed_attempt() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let lease_id = Uuid::new_v4();
    let project_name = format!("it-lease-expiry-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/lease-expiry.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, started_at) \
         VALUES ($1, $2, 'main', 'running', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, started_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'sleep 30', 0, 'running', now())",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'runner', now())",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_name, lease_status, generation, lease_expires_at, embedded_dispatch) \
         VALUES ($1, $2, $3, 'embedded', 'active', 1, now() - interval '1 minute', 'pending')",
    )
    .bind(lease_id)
    .bind(job_id)
    .bind(attempt_id)
    .execute(&pool)
    .await
    .expect("insert expired lease");
    sqlx::query(
        "INSERT INTO job_queue \
         (id, job_id, attempt_id, pipeline_id, stage_id, state, leased_at, lease_id) \
         VALUES ($1, $2, $3, $4, $5, 'leased', now() - interval '2 minutes', $6)",
    )
    .bind(Uuid::new_v4())
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .bind(lease_id)
    .execute(&pool)
    .await
    .expect("insert expired queue row");

    let reconciled = cicd::runner::reconcile_expired_leases(&pool)
        .await
        .expect("reconcile expired leases");
    assert_eq!(reconciled, 1);

    let (
        job_status,
        attempt_status,
        lease_status,
        terminal_status,
        pipeline_status,
        queue_state,
        queue_completed_at,
    ): (
        String,
        String,
        String,
        Option<String>,
        String,
        String,
        Option<time::OffsetDateTime>,
    ) = sqlx::query_as(
        "SELECT j.status, a.status, l.lease_status, l.terminal_status, p.status, \
                q.state, q.completed_at \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_leases l ON l.attempt_id = a.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("fetch reconciled state");
    assert_eq!(job_status, "failed");
    assert_eq!(attempt_status, "failed");
    assert_eq!(lease_status, "expired");
    assert_eq!(terminal_status.as_deref(), Some("failed"));
    assert_eq!(pipeline_status, "failed");
    assert_eq!(queue_state, "completed");
    assert!(queue_completed_at.is_some());

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn unacknowledged_external_lease_is_requeued_after_ack_deadline() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let lease_id = Uuid::new_v4();
    let project_name = format!("it-ack-timeout-{}", namespace.simple());
    let runner_credential = format!("cicd_runner_{}", namespace.simple());
    let lease_token = format!("lease-{}", namespace.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/ack-timeout.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, started_at) \
         VALUES ($1, $2, 'main', 'running', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, started_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', 0, 'running', now())",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'external_runner', now())",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, token_hint, credential_expires_at, \
          capacity_total_slots, capacity_busy_slots, capabilities, heartbeat_payload) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now(), $3, 'ack-test', \
                 now() + interval '1 day', 1, 0, '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-ack-timeout-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&runner_credential))
    .execute(&pool)
    .await
    .expect("insert runner");
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_id, runner_name, lease_status, generation, lease_expires_at, \
          lease_token_hash, ack_deadline, runner_protocol_version) \
         VALUES ($1, $2, $3, $4, 'external', 'active', 1, now() + interval '10 minutes', \
                 $5, now() - interval '1 minute', 1)",
    )
    .bind(lease_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(runner_id)
    .bind(cicd_app::auth::hash_token(&lease_token))
    .execute(&pool)
    .await
    .expect("insert unacknowledged lease");
    sqlx::query(
        "INSERT INTO job_queue \
         (id, job_id, attempt_id, pipeline_id, stage_id, state, leased_at, lease_id) \
         VALUES ($1, $2, $3, $4, $5, 'leased', now() - interval '1 minute', $6)",
    )
    .bind(Uuid::new_v4())
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .bind(lease_id)
    .execute(&pool)
    .await
    .expect("insert leased queue row");

    let requeued = cicd::runner::reconcile_unacknowledged_leases(&pool)
        .await
        .expect("reconcile unacknowledged lease");
    assert_eq!(requeued, 1);

    let (
        job_status,
        attempt_status,
        queue_state,
        queue_lease_id,
        queue_leased_at,
        lease_status,
        lease_terminal_status,
    ): RequeuedExternalLeaseState = sqlx::query_as(
        "SELECT j.status, a.status, q.state, q.lease_id, q.leased_at, l.lease_status, l.terminal_status \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN job_leases l ON l.id = $2 \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .bind(lease_id)
    .fetch_one(&pool)
    .await
    .expect("fetch requeued state");
    assert_eq!(job_status, "queued");
    assert_eq!(attempt_status, "queued");
    assert_eq!(queue_state, "queued");
    assert!(queue_lease_id.is_none());
    assert!(queue_leased_at.is_none());
    assert_eq!(lease_status, "expired");
    assert_eq!(lease_terminal_status.as_deref(), Some("failed"));

    runner_dispatch_grant::grant(&pool, runner_id, project_id, true, &[], &[]).await;
    let app = authenticated_app(pool.clone()).await;
    let response = app
        .oneshot(
            Request::post("/api/v1/runner/work:poll")
                .header("authorization", format!("Bearer {runner_credential}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocolVersion": 1,
                        "capacity": {"freeSlots": 1},
                        "waitSeconds": 0,
                        "tags": ["linux"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let offer = response_json(response).await;
    let next_lease_id = Uuid::parse_str(offer["leaseId"].as_str().unwrap()).unwrap();
    assert_ne!(next_lease_id, lease_id);
    assert_eq!(offer["fencingToken"], 2);

    let active_leases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_leases WHERE job_id = $1 AND lease_status = 'active'",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("count active leases after requeue poll");
    assert_eq!(active_leases, 1);

    fixture_cleanup::projects(&pool).await;
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup runner");
}

#[tokio::test]
async fn queued_job_without_compatible_runner_fails_after_queue_timeout() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let queue_id = Uuid::new_v4();
    let project_name = format!("it-queue-timeout-{}", namespace.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/queue-timeout.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) \
         VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, required_tags, position, status) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', ARRAY['gpu']::text[], 0, 'queued')",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, created_at) \
         VALUES ($1, $2, 1, 'queued', 'initial', now() - interval '2 minutes')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert queued attempt");
    sqlx::query(
        "INSERT INTO job_queue \
         (id, job_id, attempt_id, pipeline_id, stage_id, state, required_tags, queued_at) \
         VALUES ($1, $2, $3, $4, $5, 'queued', ARRAY['gpu']::text[], now() - interval '2 minutes')",
    )
    .bind(queue_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert queued row");

    let timed_out = cicd::runner::reconcile_queue_timeouts_with_config(&pool, Some(60), true)
        .await
        .expect("reconcile queue timeouts");
    assert_eq!(timed_out, 1);

    let (job_status, attempt_status, attempt_error, pipeline_status, queue_state): (
        String,
        String,
        Option<String>,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT j.status, a.status, a.error_tail, p.status, q.state \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("fetch timed out state");
    assert_eq!(job_status, "failed");
    assert_eq!(attempt_status, "failed");
    assert_eq!(
        attempt_error.as_deref(),
        Some("no compatible runner before queue timeout")
    );
    assert_eq!(pipeline_status, "failed");
    assert_eq!(queue_state, "completed");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn terminal_pipeline_reconciliation_cancels_never_started_queue_entries() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-terminal-queue-{}", Uuid::new_v4().simple()))
        .bind("https://example.invalid/terminal-queue.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query("INSERT INTO pipelines (id, project_id, git_ref, status, finished_at) VALUES ($1, $2, 'main', 'failed', now())")
        .bind(pipeline_id)
        .bind(project_id)
        .execute(&pool)
        .await
        .expect("insert failed pipeline");
    sqlx::query("INSERT INTO stages (id, pipeline_id, name, position, status) VALUES ($1, $2, 'deploy', 1, 'queued')")
        .bind(stage_id)
        .bind(pipeline_id)
        .execute(&pool)
        .await
        .expect("insert queued stage");
    sqlx::query("INSERT INTO jobs (id, stage_id, name, image, command, position, status) VALUES ($1, $2, 'deploy', 'alpine:3.21', 'echo skipped', 0, 'queued')")
        .bind(job_id)
        .bind(stage_id)
        .execute(&pool)
        .await
        .expect("insert queued job");
    sqlx::query("INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) VALUES ($1, $2, 1, 'queued', 'initial')")
        .bind(attempt_id)
        .bind(job_id)
        .execute(&pool)
        .await
        .expect("insert queued attempt");
    sqlx::query("INSERT INTO job_queue (id, job_id, attempt_id, pipeline_id, stage_id, state) VALUES ($1, $2, $3, $4, $5, 'queued')")
        .bind(Uuid::new_v4())
        .bind(job_id)
        .bind(attempt_id)
        .bind(pipeline_id)
        .bind(stage_id)
        .execute(&pool)
        .await
        .expect("insert queued entry");

    let reconciled = cicd::runner::reconcile_terminal_pipeline_queues(&pool)
        .await
        .expect("reconcile terminal pipeline queues");
    assert_eq!(reconciled, 1);

    let state: (String, String, String) = sqlx::query_as(
        "SELECT j.status, a.status, q.state FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_queue q ON q.attempt_id = a.id WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("load reconciled queue state");
    assert_eq!(
        state,
        (
            "canceled".to_string(),
            "canceled".to_string(),
            "canceled".to_string()
        )
    );
}

#[tokio::test]
async fn queue_repair_only_inserts_missing_rows_from_unlocked_active_pipelines() {
    let pool = test_pool().await;
    let (root, project, _, _) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  missing:\n    commands: [echo missing]\n  closed:\n    commands: [echo closed]\n",
    )
    .await;
    let app = authenticated_app_with_git(
        pool.clone(),
        cicd::git_host::GitConfig {
            root: root.path().to_owned(),
            ..Default::default()
        },
    )
    .await;
    let created = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project}/pipelines"))
                .header("content-type", "application/json")
                .header("Idempotency-Key", Uuid::new_v4().to_string())
                .body(Body::from(r#"{"git_ref":"main"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let pipeline: Uuid = response_json(created).await["pipeline"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let missing_attempt: Uuid = sqlx::query_scalar(
        "DELETE FROM job_queue q USING jobs j \
         WHERE q.job_id=j.id AND q.pipeline_id=$1 AND j.name='missing' RETURNING q.attempt_id",
    )
    .bind(pipeline)
    .fetch_one(&pool)
    .await
    .unwrap();
    let closed: (Uuid, time::OffsetDateTime) = sqlx::query_as(
        "UPDATE job_queue q SET state='canceled', completed_at=now() FROM jobs j \
         WHERE q.job_id=j.id AND q.pipeline_id=$1 AND j.name='closed' RETURNING q.id,q.completed_at",
    )
    .bind(pipeline)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut locking = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM pipelines WHERE id=$1 FOR UPDATE")
        .bind(pipeline)
        .execute(&mut *locking)
        .await
        .unwrap();
    let skipped = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        cicd::store::enqueue_missing_ready_jobs(&pool),
    )
    .await
    .expect("queue repair skips the pipeline lock")
    .unwrap();
    assert_eq!(skipped, 0);
    locking.commit().await.unwrap();

    assert_eq!(
        cicd::store::enqueue_missing_ready_jobs(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        cicd::store::enqueue_missing_ready_jobs(&pool)
            .await
            .unwrap(),
        0
    );
    let repaired: String = sqlx::query_scalar("SELECT state FROM job_queue WHERE attempt_id=$1")
        .bind(missing_attempt)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(repaired, "queued");
    let (closed_state, completed_at): (String, time::OffsetDateTime) =
        sqlx::query_as("SELECT state,completed_at FROM job_queue WHERE id=$1")
            .bind(closed.0)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(closed_state, "canceled");
    assert_eq!(completed_at, closed.1);

    let canceled = app
        .oneshot(
            Request::post(format!("/api/v1/pipelines/{pipeline}/cancel"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(canceled.status(), StatusCode::OK);
    sqlx::query("DELETE FROM job_queue WHERE attempt_id=$1")
        .bind(missing_attempt)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        cicd::store::enqueue_missing_ready_jobs(&pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn queue_timeout_keeps_old_work_when_compatible_protocol_runner_exists() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let queue_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let runner_credential = format!("cicd_runner_{}", namespace.simple());
    let project_name = format!("it-queue-compatible-{}", namespace.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/queue-compatible.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) \
         VALUES ($1, $2, 'main', 'queued')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, required_tags, position, status) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', ARRAY['linux']::text[], 0, 'queued')",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, created_at) \
         VALUES ($1, $2, 1, 'queued', 'initial', now() - interval '2 minutes')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert queued attempt");
    sqlx::query(
        "INSERT INTO job_queue \
         (id, job_id, attempt_id, pipeline_id, stage_id, state, required_tags, queued_at) \
         VALUES ($1, $2, $3, $4, $5, 'queued', ARRAY['linux']::text[], now() - interval '2 minutes')",
    )
    .bind(queue_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert queued row");
    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, token_hint, credential_expires_at, \
          draining, capacity_total_slots, capacity_busy_slots, capabilities, heartbeat_payload) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now(), $3, 'queue-test', \
                 now() + interval '1 day', false, 1, 1, '{\"executorKinds\":[\"shell\"]}'::jsonb, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-queue-compatible-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&runner_credential))
    .execute(&pool)
    .await
    .expect("insert compatible runner");
    runner_dispatch_grant::grant(&pool, runner_id, project_id, true, &[], &[]).await;
    seed_current_execution_plan(&pool, pipeline_id, "compile").await;

    let timed_out = cicd::runner::reconcile_queue_timeouts_with_config(&pool, Some(60), false)
        .await
        .expect("reconcile queue timeouts");
    assert_eq!(timed_out, 0);

    let (job_status, attempt_status, pipeline_status, queue_state): (
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT j.status, a.status, p.status, q.state \
         FROM jobs j \
         JOIN execution_attempts a ON a.job_id = j.id \
         JOIN job_queue q ON q.attempt_id = a.id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_one(&pool)
    .await
    .expect("fetch queued state");
    assert_eq!(job_status, "queued");
    assert_eq!(attempt_status, "queued");
    assert_eq!(pipeline_status, "queued");
    assert_eq!(queue_state, "queued");

    sqlx::query("UPDATE pipelines SET variables=$2 WHERE id=$1")
        .bind(pipeline_id)
        .bind(serde_json::json!({"count": 7}))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE runners SET capabilities=capabilities || $2 WHERE id=$1")
        .bind(runner_id)
        .bind(serde_json::json!({"pipelineVariables":true}))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        cicd::runner::reconcile_queue_timeouts_with_config(&pool, Some(60), false)
            .await
            .unwrap(),
        0
    );
    sqlx::query("UPDATE runners SET capabilities=capabilities - 'pipelineVariables' WHERE id=$1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        cicd::runner::reconcile_queue_timeouts_with_config(&pool, Some(60), false)
            .await
            .unwrap(),
        1
    );
    let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=$1")
        .bind(job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "failed");

    fixture_cleanup::projects(&pool).await;
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup runner");
}

#[tokio::test]
async fn stale_runner_without_active_lease_is_marked_offline() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let runner_credential = format!("cicd_runner_{}", namespace.simple());

    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, token_hint, credential_expires_at, \
          draining, capacity_total_slots, capacity_busy_slots, capabilities, heartbeat_payload) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now() - interval '3 minutes', $3, 'stale-test', \
                 now() + interval '1 day', true, 2, 1, '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-stale-idle-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&runner_credential))
    .execute(&pool)
    .await
    .expect("insert stale runner");

    let reconciled = cicd::runner::reconcile_stale_runners(&pool)
        .await
        .expect("reconcile stale runners");
    assert_eq!(reconciled, 1);

    let (status, draining, busy_slots): (String, bool, Option<i32>) =
        sqlx::query_as("SELECT status, draining, capacity_busy_slots FROM runners WHERE id = $1")
            .bind(runner_id)
            .fetch_one(&pool)
            .await
            .expect("fetch stale runner state");
    assert_eq!(status, "offline");
    assert!(!draining);
    assert_eq!(busy_slots, Some(0));

    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup runner");
}

#[tokio::test]
async fn stale_runner_with_active_unexpired_lease_is_not_marked_offline() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let lease_id = Uuid::new_v4();
    let project_name = format!("it-stale-runner-lease-{}", namespace.simple());
    let runner_credential = format!("cicd_runner_{}", namespace.simple());
    let lease_token = format!("lease-{}", namespace.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/stale-runner.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, started_at) \
         VALUES ($1, $2, 'main', 'running', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, position, status, started_at) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'sleep 30', 0, 'running', now())",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger, started_at) \
         VALUES ($1, $2, 1, 'running', 'runner', now())",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    sqlx::query(
        "INSERT INTO runners \
         (id, name, tags, status, last_seen_at, credential_hash, token_hint, credential_expires_at, \
          draining, capacity_total_slots, capacity_busy_slots, capabilities, heartbeat_payload) \
         VALUES ($1, $2, ARRAY['linux'], 'online', now() - interval '3 minutes', $3, 'lease-test', \
                 now() + interval '1 day', false, 2, 1, '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(runner_id)
    .bind(format!("runner-stale-lease-{}", namespace.simple()))
    .bind(cicd_app::auth::hash_token(&runner_credential))
    .execute(&pool)
    .await
    .expect("insert runner");
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_id, runner_name, lease_status, generation, lease_expires_at, \
          lease_token_hash, ack_deadline, acknowledged_at, runner_protocol_version) \
         VALUES ($1, $2, $3, $4, 'external', 'active', 1, now() + interval '1 minute', \
                 $5, now() + interval '30 seconds', now(), 1)",
    )
    .bind(lease_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(runner_id)
    .bind(cicd_app::auth::hash_token(&lease_token))
    .execute(&pool)
    .await
    .expect("insert active lease");

    let reconciled = cicd::runner::reconcile_stale_runners(&pool)
        .await
        .expect("reconcile stale runners with active lease");
    assert_eq!(reconciled, 0);

    let status: String = sqlx::query_scalar("SELECT status FROM runners WHERE id = $1")
        .bind(runner_id)
        .fetch_one(&pool)
        .await
        .expect("fetch protected runner status");
    assert_eq!(status, "online");

    sqlx::query(
        "UPDATE job_leases SET lease_expires_at = now() - interval '1 minute' WHERE id = $1",
    )
    .bind(lease_id)
    .execute(&pool)
    .await
    .expect("expire lease");
    let expired = cicd::runner::reconcile_expired_leases(&pool)
        .await
        .expect("reconcile expired lease");
    assert_eq!(expired, 1);
    let reconciled = cicd::runner::reconcile_stale_runners(&pool)
        .await
        .expect("reconcile stale runner after lease expiry");
    assert_eq!(reconciled, 1);

    let (status, busy_slots): (String, Option<i32>) =
        sqlx::query_as("SELECT status, capacity_busy_slots FROM runners WHERE id = $1")
            .bind(runner_id)
            .fetch_one(&pool)
            .await
            .expect("fetch offline runner status");
    assert_eq!(status, "offline");
    assert_eq!(busy_slots, Some(0));

    fixture_cleanup::projects(&pool).await;
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(runner_id)
        .execute(&pool)
        .await
        .expect("cleanup runner");
}

#[tokio::test]
async fn list_attempts_returns_not_found_for_unknown_job() {
    let pool = test_pool().await;
    let app = authenticated_app(pool).await;
    let response = app
        .oneshot(
            Request::get(format!("/api/v1/jobs/{}/attempts", Uuid::new_v4()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cron_schedule_materializes_unique_fire_slots() {
    let pool = test_pool().await;
    let (root, project_id, _, _) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  build:\n    commands: [echo ok]\n",
    )
    .await;
    let due_slot = (OffsetDateTime::now_utc() - Duration::minutes(1))
        .replace_second(0)
        .and_then(|value| value.replace_nanosecond(0))
        .unwrap();
    let cron = format!("{:02} {:02} * * *", due_slot.minute(), due_slot.hour());

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/schedules"))
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"cron":"{cron}","git_ref":"main","enabled":true}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let schedule = response_json(response).await;
    assert!(schedule["next_fire_at"].as_str().is_some());
    assert!(schedule["last_fired_at"].is_null());
    assert!(schedule["last_fire_error"].is_null());
    let schedule_id = Uuid::parse_str(schedule["id"].as_str().unwrap()).unwrap();

    let _ = cicd::outbox::fire_due_schedules_with_git_root(&pool, root.path()).await;
    let (pipeline_count_before_due,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM pipelines WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("count project pipelines before due");
    assert_eq!(pipeline_count_before_due, 0);

    sqlx::query("UPDATE schedules SET next_fire_at = $2 WHERE id = $1")
        .bind(schedule_id)
        .bind(due_slot)
        .execute(&pool)
        .await
        .expect("force due schedule slot");

    let _ = cicd::outbox::fire_due_schedules_with_git_root(&pool, root.path()).await;

    let (fire_count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM schedule_fires WHERE schedule_id = $1")
            .bind(schedule_id)
            .fetch_one(&pool)
            .await
            .expect("count schedule fires");
    assert_eq!(fire_count, 1);

    let (scheduled_for, pipeline_id, status): (time::OffsetDateTime, Uuid, String) =
        sqlx::query_as(
            "SELECT scheduled_for, pipeline_id, status FROM schedule_fires WHERE schedule_id = $1",
        )
        .bind(schedule_id)
        .fetch_one(&pool)
        .await
        .expect("fetch schedule fire");
    assert_eq!(scheduled_for, due_slot);
    assert_eq!(status, "triggered");

    let (trigger_count,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM pipeline_triggers \
         WHERE project_id = $1 AND source = 'schedule' AND pipeline_id = $2",
    )
    .bind(project_id)
    .bind(pipeline_id)
    .fetch_one(&pool)
    .await
    .expect("count schedule pipeline trigger");
    assert_eq!(trigger_count, 1);

    let (last_fired_at, next_fire_at): (time::OffsetDateTime, time::OffsetDateTime) =
        sqlx::query_as("SELECT last_fired_at, next_fire_at FROM schedules WHERE id = $1")
            .bind(schedule_id)
            .fetch_one(&pool)
            .await
            .expect("fetch updated schedule");
    assert_eq!(last_fired_at, due_slot);
    assert!(next_fire_at > due_slot);

    let _ = cicd::outbox::fire_due_schedules_with_git_root(&pool, root.path()).await;

    let (pipeline_count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM pipelines WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("count project pipelines");
    assert_eq!(pipeline_count, 1);

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn outbox_retention_sweeps_old_delivered_messages() {
    // Stage 5 item 3: the retention worker deletes terminal outbox rows and
    // their attempt history past the retention window, keeping recent ones.
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let event_id = Uuid::new_v4();
    let old_message = Uuid::new_v4();
    let fresh_message = Uuid::new_v4();
    let project_name = format!("it-retention-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/retention.git")
        .execute(&pool)
        .await
        .expect("insert project");

    sqlx::query(
        "INSERT INTO domain_events (id, event_type, aggregate_type, aggregate_id, payload) VALUES ($1, 'pipeline.failed', 'pipeline', $2, '{}'::jsonb)",
    )
    .bind(event_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .expect("insert domain event");

    for (message_id, age_days, delivered) in [(old_message, 40i32, true), (fresh_message, 1, true)]
    {
        sqlx::query(
            "INSERT INTO outbox_messages (id, event_id, project_id, subscription_id, channel, destination, payload, delivered_at, created_at, attempts) \
             VALUES ($1, $2, $3, 'webhook:manual', 'webhook', 'https://hooks.example/x', '{}'::jsonb, \
                     now() - make_interval(days => $4), now() - make_interval(days => $4), 1)",
        )
        .bind(message_id)
        .bind(event_id)
        .bind(project_id)
        .bind(age_days)
        .execute(&pool)
        .await
        .expect("insert outbox message");
        let _ = delivered;
        sqlx::query(
            "INSERT INTO outbox_delivery_attempts (message_id, attempt_number, started_at, finished_at, outcome, duration_ms, created_at) \
             VALUES ($1, 1, now(), now(), 'delivered', 1, now() - make_interval(days => $2))",
        )
        .bind(message_id)
        .bind(age_days)
        .execute(&pool)
        .await
        .expect("insert attempt row");
    }

    let swept = cicd::outbox::retention_sweep(&pool, time::Duration::days(30)).await;

    assert_eq!(swept, 1, "only the old message is swept");
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox_messages WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("count remaining");
    assert_eq!(remaining, 1, "fresh delivered message must survive");
    let old_attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox_delivery_attempts WHERE message_id = $1")
            .bind(old_message)
            .fetch_one(&pool)
            .await
            .expect("count old attempts");
    assert_eq!(old_attempts, 0, "attempt history cascades with the message");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn egress_allowlist_blocks_disallowed_webhook_host() {
    // Stage 5 item 2: with CICD_WEBHOOK_ALLOWLIST set, a webhook message to a
    // non-allowlisted host must fail closed (no outbound request attempt).
    unsafe { std::env::set_var("CICD_WEBHOOK_ALLOWLIST", "hooks.allowed.example") };
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let event_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let project_name = format!("it-egress-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/egress.git")
        .execute(&pool)
        .await
        .expect("insert project");

    sqlx::query(
        "INSERT INTO domain_events (id, event_type, aggregate_type, aggregate_id, payload) VALUES ($1, 'pipeline.failed', 'pipeline', $2, '{}'::jsonb)",
    )
    .bind(event_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .expect("insert domain event");

    sqlx::query(
        "INSERT INTO outbox_messages (id, event_id, project_id, subscription_id, channel, destination, payload) VALUES ($1, $2, $3, 'webhook:manual', 'webhook', 'https://evil.example.net/hook', $4)",
    )
    .bind(message_id)
    .bind(event_id)
    .bind(project_id)
    .bind(serde_json::json!({"event": "pipeline.failed"}))
    .execute(&pool)
    .await
    .expect("insert webhook outbox message");

    let _ = cicd::outbox::deliver_due(
        &pool,
        &reqwest::Client::new(),
        &cicd::config::SmtpConfig::default(),
    )
    .await;
    unsafe { std::env::remove_var("CICD_WEBHOOK_ALLOWLIST") };

    let (last_error, delivered_at): (Option<String>, Option<time::OffsetDateTime>) =
        sqlx::query_as("SELECT last_error, delivered_at FROM outbox_messages WHERE id = $1")
            .bind(message_id)
            .fetch_one(&pool)
            .await
            .expect("fetch egress message");
    assert!(delivered_at.is_none(), "blocked host must not be delivered");
    let error = last_error.expect("must record an egress failure");
    assert!(
        error.contains("egress allowlist"),
        "unexpected error: {error}"
    );

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn parallel_delivery_claims_message_exactly_once() {
    // Stage 5 scale-out: two worker instances must not double-deliver the
    // same outbox message. The claim has to be atomic (SKIP LOCKED style),
    // so concurrent deliver_due passes deliver the row exactly once.
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let config_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let project_name = format!("it-notif-race-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/race.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled) VALUES ($1, $2, 'in_app', 'dashboard', true)",
    )
    .bind(config_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert notification config");

    let event_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO domain_events (id, event_type, aggregate_type, aggregate_id, payload) VALUES ($1, 'pipeline.failed', 'pipeline', $2, '{}'::jsonb)",
    )
    .bind(event_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert domain event");

    sqlx::query(
        "INSERT INTO outbox_messages (id, event_id, project_id, subscription_id, channel, destination, payload) VALUES ($1, $2, $3, $4, 'notification', 'dashboard', $5)",
    )
    .bind(message_id)
    .bind(event_id)
    .bind(project_id)
    .bind(format!("notification:{config_id}"))
    .bind(serde_json::json!({
        "event": "pipeline.failed",
        "project_id": project_id,
        "pipeline_id": pipeline_id,
        "status": "failed",
        "channel": "in_app",
    }))
    .execute(&pool)
    .await
    .expect("insert race outbox message");

    let left = pool.clone();
    let right = pool.clone();
    let (a, b) = tokio::join!(
        async move {
            cicd::outbox::deliver_due(
                &left,
                &reqwest::Client::new(),
                &cicd::config::SmtpConfig::default(),
            )
            .await
        },
        async move {
            cicd::outbox::deliver_due(
                &right,
                &reqwest::Client::new(),
                &cicd::config::SmtpConfig::default(),
            )
            .await
        },
    );
    let _ = (a, b);

    let (attempts, delivered_at): (i32, Option<time::OffsetDateTime>) =
        sqlx::query_as("SELECT attempts, delivered_at FROM outbox_messages WHERE id = $1")
            .bind(message_id)
            .fetch_one(&pool)
            .await
            .expect("fetch raced message");
    assert_eq!(attempts, 1, "concurrent workers must deliver exactly once");
    assert!(delivered_at.is_some(), "message must be delivered");

    let history: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox_delivery_attempts WHERE message_id = $1")
            .bind(message_id)
            .fetch_one(&pool)
            .await
            .unwrap_or(0);
    assert_eq!(history, 1, "exactly one delivery history row");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn notification_aggregation_collapses_repeats() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let config_id = Uuid::new_v4();
    let project_name = format!("it-notif-agg-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/agg.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled, aggregation_window_secs) \
         VALUES ($1, $2, 'in_app', 'dashboard', true, 600)",
    )
    .bind(config_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert config");

    cicd::outbox::emit_pipeline_event(&pool, project_id, pipeline_id, "pipeline.failed", "failed")
        .await
        .expect("first emit");
    cicd::outbox::emit_pipeline_event(&pool, project_id, pipeline_id, "pipeline.failed", "failed")
        .await
        .expect("second emit");
    cicd::outbox::emit_pipeline_event(&pool, project_id, pipeline_id, "pipeline.failed", "failed")
        .await
        .expect("third emit");

    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox_messages WHERE project_id = $1 AND channel = 'notification'",
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await
    .expect("count rows");
    assert_eq!(rows, 1, "repeats must collapse into one pending message");

    let agg: i32 = sqlx::query_scalar(
        "SELECT (payload->>'agg_count')::int FROM outbox_messages WHERE project_id = $1 AND channel = 'notification'",
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await
    .expect("agg count");
    assert_eq!(agg, 2, "two repeats must be counted");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn quiet_drop_skips_delivery_unless_bypass_status() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_fail = Uuid::new_v4();
    let pipeline_ok = Uuid::new_v4();
    let config_id = Uuid::new_v4();
    let project_name = format!("it-notif-quiet-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/quiet.git")
        .execute(&pool)
        .await
        .expect("insert project");
    for (pid, status) in [(pipeline_fail, "failed"), (pipeline_ok, "success")] {
        sqlx::query(
            "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', $3)",
        )
        .bind(pid)
        .bind(project_id)
        .bind(status)
        .execute(&pool)
        .await
        .expect("insert pipeline");
    }
    // 24/7 quiet drop with 'failed' bypass.
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled, quiet_start_min, quiet_end_min, quiet_action, quiet_bypass_statuses) \
         VALUES ($1, $2, 'in_app', 'dashboard', true, 0, 1439, 'drop', ARRAY['failed'])",
    )
    .bind(config_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert config");

    // success is dropped by the quiet window...
    cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_ok,
        "pipeline.success",
        "success",
    )
    .await
    .expect("emit ok");
    // NOTE: emit still enqueues; quiet drop is applied at delivery time.
    // Verify the delivery pass skips the non-bypassed message but keeps failed.
    let delivered = cicd::outbox::deliver_due(
        &pool,
        &reqwest::Client::new(),
        &cicd::config::SmtpConfig::default(),
    )
    .await;
    let _ = delivered;
    let ok_pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox_messages WHERE project_id = $1 AND payload->>'status' = 'success' AND delivered_at IS NOT NULL",
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await
    .expect("success pending");
    assert_eq!(ok_pending, 0, "success must be dropped inside quiet window");

    // failed bypasses the quiet window.
    cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_fail,
        "pipeline.failed",
        "failed",
    )
    .await
    .expect("emit fail");
    let _ = cicd::outbox::deliver_due(
        &pool,
        &reqwest::Client::new(),
        &cicd::config::SmtpConfig::default(),
    )
    .await;
    let fail_delivered: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox_messages WHERE project_id = $1 AND payload->>'status' = 'failed' AND delivered_at IS NOT NULL",
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await
    .expect("fail delivered");
    assert_eq!(fail_delivered, 1, "failed must bypass quiet hours");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn notification_rules_filter_and_templates_render() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_ok = Uuid::new_v4();
    let project_name = format!("it-notif-rules-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/rules.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query("INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'success')")
        .bind(pipeline_ok)
        .bind(project_id)
        .execute(&pool)
        .await
        .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled) \
         VALUES ($1, $2, 'in_app', 'dashboard', true)",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert notification config");
    // Rule: only failure events reach notifications.
    sqlx::query(
        "INSERT INTO notification_rules (id, project_id, event_types, statuses, channels) \
         VALUES ($1, $2, ARRAY['pipeline.failed'], ARRAY['failed','canceled'], ARRAY['in_app','sse'])",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert rule");
    // Template: custom message for in_app.
    sqlx::query(
        "INSERT INTO notification_templates (id, project_id, channel, subject_template, body_template) \
         VALUES ($1, $2, 'in_app', '', 'CUSTOM {{event}} -> {{status}}')",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert template");

    // Success event must be filtered out by the rule.
    let ok_event = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_ok,
        "pipeline.success",
        "success",
    )
    .await
    .expect("emit ok event");
    let ok_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox_messages WHERE event_id = $1")
            .bind(ok_event)
            .fetch_one(&pool)
            .await
            .expect("count ok rows");
    assert_eq!(ok_rows, 0, "success must be filtered by failures-only rule");

    // Failed pipeline: rule allows in_app and the template renders.
    let pipeline_fail = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(pipeline_fail)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert failed pipeline");
    let fail_event = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_fail,
        "pipeline.failed",
        "failed",
    )
    .await
    .expect("emit fail event");
    let payload: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM outbox_messages WHERE event_id = $1 AND channel = 'notification'",
    )
    .bind(fail_event)
    .fetch_one(&pool)
    .await
    .expect("fetch fail payload");
    assert_eq!(
        payload["message"].as_str().unwrap(),
        "CUSTOM pipeline.failed -> failed"
    );

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn invalid_notification_replacement_preserves_existing_configs() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let config_id = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(format!("it-notification-replace-{}", project_id.simple()))
        .bind("https://example.invalid/notification-replace.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled, aggregation_window_secs, quiet_start_min, quiet_end_min, quiet_action, quiet_bypass_statuses) \
         VALUES ($1, $2, 'in_app', 'original', false, 120, 1320, 420, 'drop', ARRAY['failed', 'canceled'])",
    )
    .bind(config_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert existing notification config");

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::put(format!("/api/v1/projects/{project_id}/notifications"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!([
                        {"channel": "in_app", "target": "replacement"},
                        {"channel": "in_app", "target": "late-invalid", "quiet_start_min": 1440, "quiet_end_min": 420}
                    ])
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let configs: Vec<NotificationPolicyState> =
        sqlx::query_as(
            "SELECT id, channel, target, enabled, aggregation_window_secs, quiet_start_min, quiet_end_min, quiet_action, quiet_bypass_statuses \
             FROM notification_configs WHERE project_id = $1",
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await
        .expect("read notification configs after rejected replacement");
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].0, config_id);
    assert_eq!(configs[0].1, "in_app");
    assert_eq!(configs[0].2, "original");
    assert!(!configs[0].3);
    assert_eq!((configs[0].4, configs[0].5, configs[0].6), (120, 1320, 420));
    assert_eq!(configs[0].7, "drop");
    assert_eq!(
        configs[0].8,
        vec!["failed".to_string(), "canceled".to_string()]
    );

    sqlx::query(
        "ALTER TABLE notification_configs ADD CONSTRAINT notification_configs_test_reject CHECK (target <> 'db-reject')",
    )
    .execute(&pool)
    .await
    .expect("add test-only insert failure");
    let response = app
        .oneshot(
            Request::put(format!("/api/v1/projects/{project_id}/notifications"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!([
                        {"channel": "in_app", "target": "replacement"},
                        {"channel": "in_app", "target": "db-reject"}
                    ])
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let after_insert_error: Vec<NotificationPolicyState> =
        sqlx::query_as(
            "SELECT id, channel, target, enabled, aggregation_window_secs, quiet_start_min, quiet_end_min, quiet_action, quiet_bypass_statuses \
             FROM notification_configs WHERE project_id = $1",
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await
        .expect("read notification configs after insert failure");
    assert_eq!(after_insert_error, configs);
}

#[tokio::test]
async fn webhook_pages_keep_project_scope_and_stable_order() {
    let pool = test_pool().await;
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url)
         VALUES ($1, 'webhook owner', 'https://example.invalid/one.git'),
                ($2, 'other project', 'https://example.invalid/two.git')",
    )
    .bind(project)
    .bind(other_project)
    .execute(&pool)
    .await
    .unwrap();

    let ids: Vec<_> = (0..4).map(|_| Uuid::new_v4()).collect();
    for (index, id) in ids.iter().enumerate() {
        sqlx::query(
            "INSERT INTO webhooks (id, project_id, url, created_at)
             VALUES ($1, $2, 'https://example.invalid/hook', '2026-08-31T12:00:00Z')",
        )
        .bind(id)
        .bind(if index < 3 { project } else { other_project })
        .execute(&pool)
        .await
        .unwrap();
    }
    let mut expected = ids[..3].to_vec();
    expected.sort_unstable_by(|a, b| b.cmp(a));

    let app = authenticated_app(pool).await;
    for (offset, expected_ids) in [
        (0, &expected[..2]),
        (2, &expected[2..]),
        (4, &expected[..0]),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/api/v1/projects/{project}/webhooks?limit=2&offset={offset}"
                ))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let page = response_json(response).await;
        assert_eq!(page["total"], 3);
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), expected_ids.len());
        for (item, id) in items.iter().zip(expected_ids) {
            assert_eq!(item["id"], id.to_string());
            assert_eq!(item["project_id"], project.to_string());
        }
    }
}

#[tokio::test]
async fn in_app_notification_events_are_fanned_out_and_delivered() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let enabled_notification_id = Uuid::new_v4();
    let unsupported_notification_id = Uuid::new_v4();
    let project_name = format!("it-notifications-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/notifications.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled) \
         VALUES ($1, $2, 'in_app', 'dashboard', true), ($3, $2, 'slack', 'https://hooks.invalid/test', true)",
    )
    .bind(enabled_notification_id)
    .bind(project_id)
    .bind(unsupported_notification_id)
    .execute(&pool)
    .await
    .expect("insert notification configs");

    let event_id = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_id,
        "pipeline.failed",
        "failed",
    )
    .await
    .expect("emit pipeline event");

    let notification_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox_messages \
         WHERE event_id = $1 AND channel = 'notification'",
    )
    .bind(event_id)
    .fetch_one(&pool)
    .await
    .expect("count notification rows");
    assert_eq!(notification_rows, 1);

    let delivered = cicd::outbox::deliver_due(
        &pool,
        &reqwest::Client::new(),
        &cicd::config::SmtpConfig::default(),
    )
    .await;
    assert!(delivered >= 1);

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/projects/{project_id}/notification-events?limit=10"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let page = response_json(response).await;
    assert_eq!(page["total"], 1);
    let events = page["items"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event_id"], event_id.to_string());
    assert_eq!(events[0]["channel"], "in_app");
    assert_eq!(events[0]["target"], "dashboard");
    assert_eq!(events[0]["event_type"], "pipeline.failed");
    assert_eq!(events[0]["pipeline_id"], pipeline_id.to_string());
    assert_eq!(events[0]["status"], "failed");
    assert!(events[0]["message"].as_str().unwrap().contains("failed"));
    assert!(events[0]["delivered_at"].is_string());
    assert!(events[0]["last_error"].is_null());

    let next_pipeline = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(next_pipeline)
    .bind(project_id)
    .execute(&pool)
    .await
    .unwrap();
    let newer = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        next_pipeline,
        "pipeline.failed",
        "failed",
    )
    .await
    .unwrap();
    for (offset, expected) in [Some(newer), Some(event_id), None].into_iter().enumerate() {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/api/v1/projects/{project_id}/notification-events?limit=1&offset={offset}"
                ))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let page = response_json(response).await;
        assert_eq!(page["total"], 2);
        let events = page["items"].as_array().unwrap();
        if let Some(expected) = expected {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["event_id"], expected.to_string());
        } else {
            assert!(events.is_empty());
        }
    }
    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn email_notification_channel_fans_out_and_delivers_when_smtp_disabled() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let project_name = format!("it-email-notifications-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/email-notifications.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled) \
         VALUES ($1, $2, 'email', 'ops@example.test', true)",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert email notification config");

    let event_id = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_id,
        "pipeline.failed",
        "failed",
    )
    .await
    .expect("emit pipeline event");

    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT destination, payload FROM outbox_messages \
         WHERE event_id = $1 AND channel = 'email'",
    )
    .bind(event_id)
    .fetch_all(&pool)
    .await
    .expect("fetch email rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "ops@example.test");
    assert_eq!(rows[0].1["to"], "ops@example.test");
    assert!(rows[0].1["subject"].as_str().unwrap().contains("failed"));
    assert!(rows[0].1["body"].as_str().unwrap().contains("finished"));

    // Disabled SMTP marks the message delivered locally without the network.
    let smtp = cicd::config::SmtpConfig::default();
    assert!(!smtp.enabled);
    let _ = cicd::outbox::deliver_due(&pool, &reqwest::Client::new(), &smtp).await;
    let delivered: Option<time::OffsetDateTime> = sqlx::query_scalar(
        "SELECT delivered_at FROM outbox_messages WHERE event_id = $1 AND channel = 'email'",
    )
    .bind(event_id)
    .fetch_one(&pool)
    .await
    .expect("fetch delivered_at");
    assert!(
        delivered.is_some(),
        "disabled smtp still marks email delivered"
    );

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn external_notification_channels_fan_out_to_outbox_webhook_delivery() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let project_name = format!("it-ext-notifications-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/ext-notifications.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'success')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");

    // slack_webhook + generic_webhook both fan out through the shared HTTP
    // delivery subsystem (docs/AUTOMATION_ARCHITECTURE.md §9 stage 4).
    let slack_target = "https://hooks.example.test/slack/x";
    let generic_target = "https://hooks.example.test/generic";
    sqlx::query(
        "INSERT INTO notification_configs (id, project_id, channel, target, enabled) \
         VALUES ($1, $2, 'slack_webhook', $3, true), ($4, $2, 'generic_webhook', $5, true)",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(slack_target)
    .bind(Uuid::new_v4())
    .bind(generic_target)
    .execute(&pool)
    .await
    .expect("insert external notification configs");

    let event_id = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_id,
        "pipeline.success",
        "success",
    )
    .await
    .expect("emit pipeline event");

    // Two webhook-channel outbox rows: slack gets the rendered message,
    // generic gets the raw event envelope; both target the configured URL.
    let rows: Vec<(String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT destination, subscription_id, payload FROM outbox_messages \
         WHERE event_id = $1 AND channel = 'webhook' ORDER BY destination",
    )
    .bind(event_id)
    .fetch_all(&pool)
    .await
    .expect("fetch external notification rows");
    assert_eq!(rows.len(), 2, "both external channels fan out");
    assert!(rows.iter().all(|(dest, sub, _)| {
        dest.starts_with("https://hooks.example.test/") && sub.starts_with("notification:")
    }));
    let slack_row = rows
        .iter()
        .find(|(dest, _, _)| dest == slack_target)
        .expect("slack row");
    assert!(slack_row.0 == slack_target);
    assert!(
        slack_row.2.get("text").is_some(),
        "slack payload uses the rendered message contract"
    );
    let generic_row = rows
        .iter()
        .find(|(dest, _, _)| dest == generic_target)
        .expect("generic row");
    assert_eq!(generic_row.2["event"], "pipeline.success");
    assert_eq!(generic_row.2["status"], "success");

    // Disabled external configs must not fan out.
    sqlx::query("UPDATE notification_configs SET enabled = false WHERE project_id = $1")
        .bind(project_id)
        .execute(&pool)
        .await
        .expect("disable configs");
    let event2 = cicd::outbox::emit_pipeline_event(
        &pool,
        project_id,
        pipeline_id,
        "pipeline.failed",
        "failed",
    )
    .await
    .expect("emit second event");
    let rows2: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox_messages WHERE event_id = $1 AND channel = 'webhook'",
    )
    .bind(event2)
    .fetch_one(&pool)
    .await
    .expect("count disabled rows");
    assert_eq!(rows2, 0, "disabled configs do not fan out");

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn exhausted_outbox_message_is_not_retried() {
    let pool = test_pool().await;
    let event_id = Uuid::new_v4();
    let aggregate_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO domain_events (id, event_type, aggregate_type, aggregate_id, payload) \
         VALUES ($1, 'pipeline.failed', 'pipeline', $2, '{}'::jsonb)",
    )
    .bind(event_id)
    .bind(aggregate_id)
    .execute(&pool)
    .await
    .expect("insert domain event");
    sqlx::query(
        "INSERT INTO outbox_messages \
            (id, event_id, subscription_id, channel, destination, payload, attempts, next_attempt_at, last_error) \
         VALUES ($1, $2, 'notification:test', 'notification', $3, $4, $5, now() - interval '1 hour', 'already failed')",
    )
    .bind(message_id)
    .bind(event_id)
    .bind(cicd::outbox::notification_destination(aggregate_id))
    .bind(serde_json::json!({
        "channel": "slack",
        "event": "pipeline.failed",
        "pipeline_id": aggregate_id,
        "status": "failed",
    }))
    .bind(cicd::outbox::MAX_ATTEMPTS)
    .execute(&pool)
    .await
    .expect("insert exhausted outbox message");

    let _ = cicd::outbox::deliver_due(
        &pool,
        &reqwest::Client::new(),
        &cicd::config::SmtpConfig::default(),
    )
    .await;

    let (attempts, last_error): (i32, Option<String>) =
        sqlx::query_as("SELECT attempts, last_error FROM outbox_messages WHERE id = $1")
            .bind(message_id)
            .fetch_one(&pool)
            .await
            .expect("fetch exhausted outbox message");
    assert_eq!(attempts, cicd::outbox::MAX_ATTEMPTS);
    assert_eq!(last_error.as_deref(), Some("already failed"));

    sqlx::query("DELETE FROM domain_events WHERE id = $1")
        .bind(event_id)
        .execute(&pool)
        .await
        .expect("cleanup domain event");
}

#[tokio::test]
async fn failed_outbox_delivery_records_attempt_and_can_be_requeued() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let event_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let project_name = format!("it-outbox-history-{}", project_id.simple());

    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/outbox-history.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'failed')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO domain_events (id, event_type, aggregate_type, aggregate_id, payload) \
         VALUES ($1, 'pipeline.failed', 'pipeline', $2, $3)",
    )
    .bind(event_id)
    .bind(pipeline_id)
    .bind(serde_json::json!({ "project_id": project_id, "status": "failed" }))
    .execute(&pool)
    .await
    .expect("insert domain event");
    sqlx::query(
        "INSERT INTO outbox_messages \
            (id, event_id, project_id, subscription_id, channel, destination, payload, attempts, next_attempt_at) \
         VALUES ($1, $2, $3, 'notification:external', 'notification', $4, $5, $6, now() - interval '1 minute')",
    )
    .bind(message_id)
    .bind(event_id)
    .bind(project_id)
    .bind(cicd::outbox::notification_destination(project_id))
    .bind(serde_json::json!({
        "channel": "email",
        "target": "ops@example.invalid",
        "event": "pipeline.failed",
        "project_id": project_id,
        "pipeline_id": pipeline_id,
        "status": "failed",
    }))
    .bind(cicd::outbox::MAX_ATTEMPTS - 1)
    .execute(&pool)
    .await
    .expect("insert retrying outbox message");

    // deliver_due returns a process-wide count, so parallel integration tests
    // may contribute unrelated delivered messages. The assertions below are
    // scoped to this unsupported-channel message.
    let _delivered = cicd::outbox::deliver_due(
        &pool,
        &reqwest::Client::new(),
        &cicd::config::SmtpConfig::default(),
    )
    .await;

    let (attempts, failed_at, last_error): (i32, Option<time::OffsetDateTime>, Option<String>) =
        sqlx::query_as("SELECT attempts, failed_at, last_error FROM outbox_messages WHERE id = $1")
            .bind(message_id)
            .fetch_one(&pool)
            .await
            .expect("fetch failed delivery");
    assert_eq!(attempts, cicd::outbox::MAX_ATTEMPTS);
    assert!(failed_at.is_some());
    assert_eq!(
        last_error.as_deref(),
        Some("unsupported notification channel: email")
    );

    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/projects/{project_id}/outbox-deliveries?status=failed&channel=notification&limit=10"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let page = response_json(response).await;
    assert_eq!(page["total"], 1);
    let deliveries = page["items"].as_array().unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0]["id"], message_id.to_string());
    assert_eq!(deliveries[0]["status"], "failed");
    assert_eq!(deliveries[0]["attempts"], cicd::outbox::MAX_ATTEMPTS);
    assert_eq!(deliveries[0]["generation"], 0);

    let page = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/projects/{project_id}/outbox-deliveries?status=failed&channel=notification&limit=1&offset=1"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = response_json(page).await;
    assert_eq!(page["total"], 1);
    assert!(page["items"].as_array().unwrap().is_empty());

    let detail = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/outbox-deliveries/{message_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail.status(), StatusCode::OK);
    let detail = response_json(detail).await;
    assert_eq!(detail["delivery"]["id"], message_id.to_string());
    assert_eq!(detail["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(
        detail["attempts"][0]["attempt_number"],
        cicd::outbox::MAX_ATTEMPTS
    );
    assert_eq!(detail["attempts"][0]["outcome"], "failed");

    let requeue = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/outbox-deliveries/{message_id}/requeue"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(requeue.status(), StatusCode::OK);
    let requeue = response_json(requeue).await;
    let replay_id = Uuid::parse_str(requeue["id"].as_str().unwrap()).unwrap();
    assert_eq!(requeue["replay_of_id"], message_id.to_string());

    let (generation, replay_of_id, replay_attempts, replay_failed_at): (
        i32,
        Option<Uuid>,
        i32,
        Option<time::OffsetDateTime>,
    ) = sqlx::query_as(
        "SELECT generation, replay_of_id, attempts, failed_at FROM outbox_messages WHERE id = $1",
    )
    .bind(replay_id)
    .fetch_one(&pool)
    .await
    .expect("fetch replay delivery");
    assert_eq!(generation, 1);
    assert_eq!(replay_of_id, Some(message_id));
    assert_eq!(replay_attempts, 0);
    assert!(replay_failed_at.is_none());

    let pending = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/projects/{project_id}/outbox-deliveries?status=pending&limit=10"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pending.status(), StatusCode::OK);
    let pending = response_json(pending).await;
    assert_eq!(pending["total"], 1);
    assert_eq!(pending["items"].as_array().unwrap().len(), 1);
    assert_eq!(pending["items"][0]["id"], replay_id.to_string());

    let second_page = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/projects/{project_id}/outbox-deliveries?limit=1&offset=1"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_page.status(), StatusCode::OK);
    let second_page = response_json(second_page).await;
    assert_eq!(second_page["total"], 2);
    assert_eq!(second_page["items"].as_array().unwrap().len(), 1);
    assert_eq!(second_page["items"][0]["id"], message_id.to_string());

    let non_failed_requeue = app
        .oneshot(
            Request::post(format!("/api/v1/outbox-deliveries/{replay_id}/requeue"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(non_failed_requeue.status(), StatusCode::BAD_REQUEST);

    sqlx::query("DELETE FROM outbox_messages WHERE event_id = $1")
        .bind(event_id)
        .execute(&pool)
        .await
        .expect("cleanup outbox");
    sqlx::query("DELETE FROM domain_events WHERE id = $1")
        .bind(event_id)
        .execute(&pool)
        .await
        .expect("cleanup domain event");
    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn protected_environment_deployment_requires_approval_before_pipeline() {
    let pool = test_pool().await;
    let (root, project_id, _, _) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  deploy:\n    commands: [echo deploy]\n",
    )
    .await;
    let app = authenticated_app_with_git(
        pool.clone(),
        cicd::git_host::GitConfig {
            root: root.path().to_owned(),
            ..Default::default()
        },
    )
    .await;

    let environment_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/environments"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"name":"production","protected":true,"required_approvals":1}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(environment_response.status(), StatusCode::OK);
    let environment = response_json(environment_response).await;
    assert_eq!(environment["protected"], true);
    assert_eq!(environment["required_approvals"], 1);
    let environment_id = environment["id"].as_str().unwrap();

    let terminal_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/environments/{environment_id}/deployments"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"git_ref":"main","status":"success"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(terminal_response.status(), StatusCode::BAD_REQUEST);

    let deployment_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/environments/{environment_id}/deployments"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"git_ref":"main"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(deployment_response.status(), StatusCode::OK);
    let deployment = response_json(deployment_response).await;
    assert_eq!(deployment["status"], "pending");
    assert_eq!(deployment["pipeline_id"], serde_json::Value::Null);
    assert_eq!(deployment["approval_required"], true);
    assert_eq!(deployment["approval_state"], "pending");
    assert_eq!(deployment["approval_count"], 0);
    let deployment_id = deployment["id"].as_str().unwrap();

    let approval_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/deployments/{deployment_id}/approvals"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"decision":"approved","actor":"release-manager","comment":"ship it"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approval_response.status(), StatusCode::OK);
    let approved = response_json(approval_response).await;
    assert_eq!(approved["approval_state"], "approved");
    assert_eq!(approved["approval_count"], 1);
    assert!(approved["pipeline_id"].as_str().is_some());

    let approvals_response = app
        .oneshot(
            Request::get(format!("/api/v1/deployments/{deployment_id}/approvals"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approvals_response.status(), StatusCode::OK);
    let approvals = response_json(approvals_response).await;
    assert_eq!(approvals.as_array().unwrap().len(), 1);
    assert_eq!(approvals[0]["decision"], "approved");
    let authenticated_actor: Uuid =
        sqlx::query_scalar("SELECT id FROM users WHERE username LIKE 'it-api-user-%'")
            .fetch_one(&pool)
            .await
            .expect("fetch authenticated approver");
    assert_eq!(approvals[0]["actor"], authenticated_actor.to_string());

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn deployment_rollback_creates_separate_traceable_pipeline_record() {
    let pool = test_pool().await;
    let (root, project_id, _, bare) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  rollback:\n    commands: [echo rollback]\n",
    )
    .await;
    run_git(
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/release-2026-07",
            "refs/heads/main",
        ],
        None,
    )
    .await;
    let app = authenticated_app_with_git(
        pool.clone(),
        cicd::git_host::GitConfig {
            root: root.path().to_owned(),
            ..Default::default()
        },
    )
    .await;

    let environment_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project_id}/environments"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"name":"staging","url":"https://staging.example.invalid"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(environment_response.status(), StatusCode::OK);
    let environment = response_json(environment_response).await;
    let environment_id = environment["id"].as_str().unwrap();

    let source_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/environments/{environment_id}/deployments"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"git_ref":"release-2026-08","status":"success"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(source_response.status(), StatusCode::OK);
    let source = response_json(source_response).await;
    let source_id = source["id"].as_str().unwrap();

    let rollback_response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/deployments/{source_id}/rollback"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"git_ref":"release-2026-07"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = rollback_response.status();
    let rollback = response_json(rollback_response).await;
    assert_eq!(status, StatusCode::OK, "{rollback}");
    assert_ne!(rollback["id"], source["id"]);
    assert_eq!(rollback["rollback_of_id"], source["id"]);
    assert_eq!(rollback["git_ref"], "release-2026-07");
    assert_eq!(rollback["approval_state"], "not_required");
    assert!(rollback["pipeline_id"].as_str().is_some());

    let source_after: (String, Option<Uuid>) =
        sqlx::query_as("SELECT status, rollback_of_id FROM deployments WHERE id = $1")
            .bind(Uuid::parse_str(source_id).unwrap())
            .fetch_one(&pool)
            .await
            .expect("source deployment remains");
    assert_eq!(source_after.0, "success");
    assert_eq!(source_after.1, None);

    fixture_cleanup::projects(&pool).await;
}

#[tokio::test]
async fn artifact_upload_sessions_resume_and_complete() {
    let pool = test_pool().await;
    fixture_cleanup::projects(&pool).await;

    let namespace = Uuid::new_v4();
    let registration_token = format!("registration-{}", namespace.simple());
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let project_name = format!("it-artifact-sessions-{}", namespace.simple());
    let previous_secrets_key = std::env::var("CICD_SECRETS_KEY").ok();
    let previous_artifacts_dir = std::env::var("CICD_ARTIFACTS_DIR").ok();
    let secrets_key = base64::engine::general_purpose::STANDARD.encode([9_u8; 32]);
    let artifact_root = std::env::temp_dir().join(format!("forge-artifact-sessions-{namespace}"));
    std::fs::create_dir_all(&artifact_root).expect("create artifact session root");

    // SAFETY: only this test reads these process env vars.
    unsafe {
        std::env::set_var("CICD_RUNNER_REGISTRATION_TOKEN", &registration_token);
        std::env::set_var("CICD_SECRETS_KEY", secrets_key);
        std::env::set_var("CICD_ARTIFACTS_DIR", &artifact_root);
    }

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("artifact-session-secret-{namespace}")),
    );

    // Register the runner.
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/register")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({
                    "protocolVersion": 1,
                    "registrationToken": registration_token,
                    "name": format!("runner-{}", namespace.simple()),
                    "tags": ["linux"],
                    "capabilities": {"executorKinds": ["docker"], "os": "linux", "arch": "amd64"}
                }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let registered = response_json(response).await;
    let credential = registered["credential"].as_str().unwrap().to_owned();

    // Heartbeat so the runner is online and dispatchable.
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/runner/heartbeat")
                .header("authorization", format!("Bearer {credential}"))
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({
                    "protocolVersion": 1,
                    "status": "online",
                    "capacity": {"totalSlots": 1, "busySlots": 0},
                    "tags": ["linux"],
                    "capabilities": {"executorKinds": ["docker"], "os": "linux", "arch": "amd64"},
                    "activeLeaseIds": []
                }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    // Seed a running job attempt the way the runner-protocol test does.
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(project_id)
        .bind(&project_name)
        .bind("https://example.invalid/artifact-sessions.git")
        .execute(&pool)
        .await
        .expect("insert project");
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, created_at) \
         VALUES ($1, $2, 'main', 'queued', '2000-01-01T00:00:00Z')",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'queued')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");
    sqlx::query(
        "INSERT INTO jobs (id, stage_id, name, image, command, required_tags, required_secrets, artifact_paths, position, status, timeout_seconds) \
         VALUES ($1, $2, 'compile', 'alpine:3.21', 'echo ok', ARRAY['linux'], ARRAY[]::TEXT[], ARRAY['dist/app.bin'], 0, 'queued', 30)",
    )
    .bind(job_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert job");
    sqlx::query(
        "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
         VALUES ($1, $2, 1, 'queued', 'initial')",
    )
    .bind(attempt_id)
    .bind(job_id)
    .execute(&pool)
    .await
    .expect("insert attempt");
    sqlx::query(
        "INSERT INTO job_queue (id, job_id, attempt_id, pipeline_id, stage_id, state, priority, required_tags) \
         VALUES ($1, $2, $3, $4, $5, 'queued', 100, ARRAY['linux'])",
    )
    .bind(Uuid::new_v4())
    .bind(job_id)
    .bind(attempt_id)
    .bind(pipeline_id)
    .bind(stage_id)
    .execute(&pool)
    .await
    .expect("insert queue row");

    // Seed an active acknowledged lease directly (unit of this test is the
    // artifact-session protocol, not dispatch).
    let runner_id = Uuid::parse_str(registered["runnerId"].as_str().unwrap()).unwrap();
    let lease_id = Uuid::new_v4();
    let lease_token = format!("lease-token-{}", namespace.simple());
    let lease_token_hash = cicd_app::auth::hash_token(&lease_token);
    sqlx::query("UPDATE jobs SET status = 'running' WHERE id = $1")
        .bind(job_id)
        .execute(&pool)
        .await
        .expect("job to running");
    sqlx::query("UPDATE execution_attempts SET status = 'running' WHERE id = $1")
        .bind(attempt_id)
        .execute(&pool)
        .await
        .expect("attempt to running");
    sqlx::query(
        "INSERT INTO job_leases \
         (id, job_id, attempt_id, runner_id, runner_name, lease_status, generation, \
          lease_token_hash, acknowledged_at, lease_expires_at) \
         VALUES ($1, $2, $3, $4, 'embedded', 'active', 1, $5, now(), now() + interval '10 minutes')",
    )
    .bind(lease_id)
    .bind(job_id)
    .bind(attempt_id)
    .bind(runner_id)
    .bind(&lease_token_hash)
    .execute(&pool)
    .await
    .expect("insert active lease");
    sqlx::query(
        "UPDATE job_queue SET state = 'leased', leased_at = now(), lease_id = $2 WHERE attempt_id = $1",
    )
    .bind(attempt_id)
    .bind(lease_id)
    .execute(&pool)
    .await
    .expect("queue to leased");

    // Begin a session for dist/app.bin (declared: two 4-byte chunks).
    let body_full = b"chunk-one!!chunk-two".to_vec();
    let declared = body_full.len() as i64;
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions:begin"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "protocolVersion": 1,
                    "leaseToken": lease_token,
                    "fencingToken": 1,
                    "attemptId": attempt_id,
                    "artifactPath": "dist/app.bin",
                    "artifactName": "app.bin",
                    "contentType": "application/octet-stream",
                    "declaredSize": declared
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let begun = response_json(response).await;
    assert!(
        begun.get("sessionId").is_some(),
        "begin session failed: {begun:?}"
    );
    let session_id = Uuid::parse_str(begun["sessionId"].as_str().expect("session id")).unwrap();
    assert_eq!(begun["receivedBytes"], 0);
    assert_eq!(begun["highestChunk"], -1);

    // Re-begin must be idempotent and return the same open session.
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions:begin"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "protocolVersion": 1,
                    "leaseToken": lease_token,
                    "fencingToken": 1,
                    "attemptId": attempt_id,
                    "artifactPath": "dist/app.bin",
                    "artifactName": "app.bin",
                    "declaredSize": declared
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let resumed = response_json(response).await;
    assert_eq!(
        Uuid::parse_str(resumed["sessionId"].as_str().unwrap()).unwrap(),
        session_id,
        "re-begin resumes the same session"
    );

    // Abort is a lease-fenced mutation: a runner credential alone is not enough.
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/abort"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "protocolVersion": 1,
                    "leaseToken": "wrong-lease-token",
                    "fencingToken": 1,
                    "attemptId": attempt_id,
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::GONE,
        "bad lease token must not abort session"
    );
    let status: String =
        sqlx::query_scalar("SELECT status FROM artifact_upload_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&pool)
            .await
            .expect("fetch open session after rejected abort");
    assert_eq!(status, "open");

    // Chunk 0 uploads.
    let chunk0 = &body_full[..10];
    let sha0 = format!("{:x}", Sha256::digest(chunk0));
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("x-runner-protocol-version", "1")
            .header("x-lease-token", &lease_token)
            .header("x-fencing-token", "1")
            .header("x-attempt-id", attempt_id.to_string())
            .header("x-chunk-index", "0")
            .header("x-chunk-sha256", &sha0)
            .body(Body::from(chunk0.to_vec()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "chunk 0");
    let after0 = response_json(response).await;
    assert_eq!(after0["receivedBytes"], 10);

    // Regression: chunk 0 again must be rejected (sequential high-water mark).
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("x-runner-protocol-version", "1")
            .header("x-lease-token", &lease_token)
            .header("x-fencing-token", "1")
            .header("x-attempt-id", attempt_id.to_string())
            .header("x-chunk-index", "0")
            .header("x-chunk-sha256", &sha0)
            .body(Body::from(chunk0.to_vec()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "chunk replay rejected"
    );

    // Corrupt sha on chunk 1 must be rejected.
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("x-runner-protocol-version", "1")
            .header("x-lease-token", &lease_token)
            .header("x-fencing-token", "1")
            .header("x-attempt-id", attempt_id.to_string())
            .header("x-chunk-index", "1")
            .header("x-chunk-sha256", "deadbeef")
            .body(Body::from(body_full[10..].to_vec()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "sha mismatch rejected"
    );

    // Chunk 1 uploads correctly.
    let chunk1 = &body_full[10..];
    let sha1 = format!("{:x}", Sha256::digest(chunk1));
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("x-runner-protocol-version", "1")
            .header("x-lease-token", &lease_token)
            .header("x-fencing-token", "1")
            .header("x-attempt-id", attempt_id.to_string())
            .header("x-chunk-index", "1")
            .header("x-chunk-sha256", &sha1)
            .body(Body::from(chunk1.to_vec()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "chunk 1");
    let after1 = response_json(response).await;
    assert_eq!(after1["receivedBytes"], declared);

    // Complete assembles and stores the artifact.
    let full_sha = format!("{:x}", Sha256::digest(&body_full));
    let response = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/complete"
            ))
            .header("authorization", format!("Bearer {credential}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "protocolVersion": 1,
                    "leaseToken": lease_token,
                    "fencingToken": 1,
                    "attemptId": attempt_id,
                    "artifactSha256": full_sha
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "complete session");
    let artifact = response_json(response).await;
    assert_eq!(artifact["job_id"], job_id.to_string());
    assert_eq!(artifact["size_bytes"], declared);
    assert_eq!(artifact["sha256"], full_sha);

    // Session is completed in DB and linked to the artifact.
    let (status, linked): (String, Option<Uuid>) =
        sqlx::query_as("SELECT status, artifact_id FROM artifact_upload_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&pool)
            .await
            .expect("fetch completed session");
    assert_eq!(status, "completed");
    assert!(linked.is_some());

    // Restore env.
    unsafe {
        match previous_secrets_key {
            Some(v) => std::env::set_var("CICD_SECRETS_KEY", v),
            None => std::env::remove_var("CICD_SECRETS_KEY"),
        }
        match previous_artifacts_dir {
            Some(v) => std::env::set_var("CICD_ARTIFACTS_DIR", v),
            None => std::env::remove_var("CICD_ARTIFACTS_DIR"),
        }
        std::env::remove_var("CICD_RUNNER_REGISTRATION_TOKEN");
    }
    fixture_cleanup::projects(&pool).await;
    let _ = std::fs::remove_dir_all(&artifact_root);
}

#[tokio::test]
async fn project_patch_null_max_running_jobs_clears_dispatch_cap() {
    let pool = test_pool().await;
    let project_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url, max_running_jobs) \
         VALUES ($1, $2, 'https://example.invalid/clear-cap.git', 1)",
    )
    .bind(project_id)
    .bind(format!("it-clear-dispatch-cap-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await
    .expect("insert capped project");

    let app = authenticated_app(pool).await;
    let response = app
        .oneshot(
            Request::patch(format!("/api/v1/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"max_running_jobs":null}"#))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response_json(response).await["max_running_jobs"].is_null(),
        "PATCH null must remove the project dispatch cap"
    );
}

#[tokio::test]
async fn project_dispatch_limit_defers_work_beyond_cap() {
    let pool = test_pool().await;
    fixture_cleanup::projects(&pool).await;

    let namespace = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let project_name = format!("it-dispatch-limit-{}", namespace.simple());
    let registration_token = format!("registration-{}", namespace.simple());
    let previous_secrets_key = std::env::var("CICD_SECRETS_KEY").ok();
    let secrets_key = base64::engine::general_purpose::STANDARD.encode([5_u8; 32]);
    unsafe {
        std::env::set_var("CICD_RUNNER_REGISTRATION_TOKEN", &registration_token);
        std::env::set_var("CICD_SECRETS_KEY", secrets_key);
    }

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("dispatch-limit-secret-{namespace}")),
    );

    let mut credentials = Vec::new();
    for runner_number in 0..2 {
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/v1/runner/register")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "protocolVersion": 1,
                            "registrationToken": registration_token,
                            "name": format!("runner-{runner_number}-{}", namespace.simple()),
                            "tags": ["linux"],
                            "capabilities": {"executorKinds": ["shell"], "os": "linux", "arch": "amd64"}
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let registered = response_json(response).await;
        let credential = registered["credential"].as_str().unwrap().to_owned();

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/v1/runner/heartbeat")
                    .header("authorization", format!("Bearer {credential}"))
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({
                        "protocolVersion": 1,
                        "status": "online",
                        "capacity": {"totalSlots": 10, "busySlots": 0},
                        "tags": ["linux"],
                        "capabilities": {"executorKinds": ["shell"], "os": "linux", "arch": "amd64"},
                        "activeLeaseIds": []
                    }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        credentials.push((
            registered["runnerId"]
                .as_str()
                .unwrap()
                .parse::<Uuid>()
                .unwrap(),
            credential,
        ));
    }

    // Project with a concurrency cap of 1.
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url, max_running_jobs) \
         VALUES ($1, $2, 'https://example.invalid/dispatch-limit.git', 1)",
    )
    .bind(project_id)
    .bind(&project_name)
    .execute(&pool)
    .await
    .expect("insert capped project");
    for (runner_id, _) in &credentials {
        runner_dispatch_grant::grant(&pool, *runner_id, project_id, true, &[], &[]).await;
    }
    sqlx::query(
        "INSERT INTO pipelines (id, project_id, git_ref, status, created_at) \
         VALUES ($1, $2, 'main', 'queued', now())",
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await
    .expect("insert pipeline");
    seed_current_execution_plan(&pool, pipeline_id, "job-0").await;
    sqlx::query(
        "INSERT INTO stages (id, pipeline_id, name, position, status) \
         VALUES ($1, $2, 'build', 0, 'running')",
    )
    .bind(stage_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await
    .expect("insert stage");

    let mut queue_ids = vec![];
    for i in 0..2 {
        let job_id = Uuid::new_v4();
        let attempt_id = Uuid::new_v4();
        let queue_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO jobs (id, stage_id, name, image, command, required_tags, required_secrets, position, status, timeout_seconds) \
             VALUES ($1, $2, $3, 'alpine:3.21', 'echo ok', ARRAY['linux'], ARRAY[]::TEXT[], $4, 'queued', 30)",
        )
        .bind(job_id)
        .bind(stage_id)
        .bind(format!("job-{i}"))
        .bind(i)
        .execute(&pool)
        .await
        .expect("insert job");
        sqlx::query(
            "INSERT INTO execution_attempts (id, job_id, attempt_no, status, trigger) \
             VALUES ($1, $2, 1, 'queued', 'initial')",
        )
        .bind(attempt_id)
        .bind(job_id)
        .execute(&pool)
        .await
        .expect("insert attempt");
        sqlx::query(
            "INSERT INTO job_queue (id, job_id, attempt_id, pipeline_id, stage_id, state, priority, required_tags) \
             VALUES ($1, $2, $3, $4, $5, 'queued', 100, ARRAY['linux'])",
        )
        .bind(queue_id)
        .bind(job_id)
        .bind(attempt_id)
        .bind(pipeline_id)
        .bind(stage_id)
        .execute(&pool)
        .await
        .expect("insert queue row");
        queue_ids.push((job_id, attempt_id));
    }

    let poll = |app: axum::Router, cred: String| {
        Box::pin(async move {
            app.oneshot(
                Request::post("/api/v1/runner/work:poll")
                    .header("authorization", format!("Bearer {cred}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "protocolVersion": 1,
                            "capacity": {"freeSlots": 1},
                            "tags": ["linux"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
        })
    };

    // Claim authority must use its transaction's connection, not borrow a
    // second one while the remaining pool slots are legitimately occupied.
    let held_connections = [
        pool.acquire().await.unwrap(),
        pool.acquire().await.unwrap(),
        pool.acquire().await.unwrap(),
    ];
    let single = poll(app.clone(), credentials[0].1.clone()).await;
    drop(held_connections);
    let single_status = single.status();
    let single = response_json(single).await;
    assert_eq!(
        single_status,
        StatusCode::OK,
        "single poll with one available connection: {single}"
    );
    let lease_id = Uuid::parse_str(single["leaseId"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE job_leases SET ack_deadline = now() - interval '1 second' WHERE id = $1")
        .bind(lease_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        cicd::runner::reconcile_unacknowledged_leases(&pool)
            .await
            .unwrap(),
        1
    );

    // Each round races two runner identities against one project slot. Requeue
    // the unacknowledged offer so the next round tests a fresh claim.
    for round in 0..20 {
        let (first, second, third, fourth) = tokio::join!(
            poll(app.clone(), credentials[0].1.clone()),
            poll(app.clone(), credentials[1].1.clone()),
            poll(app.clone(), credentials[0].1.clone()),
            poll(app.clone(), credentials[1].1.clone()),
        );
        let mut responses = [first, second, third, fourth];
        for response in &mut responses {
            if response.status().is_server_error() {
                let body = std::mem::replace(response.body_mut(), Body::empty());
                let body = to_bytes(body, 16 * 1024).await.unwrap();
                panic!(
                    "round {round}: unexpected server error: {}",
                    String::from_utf8_lossy(&body)
                );
            }
        }
        let statuses = responses.each_ref().map(|response| response.status());
        assert_eq!(
            statuses
                .iter()
                .filter(|&&status| status == StatusCode::OK)
                .count(),
            1,
            "round {round}: exactly one poll must claim work: {statuses:?}"
        );
        assert_eq!(
            statuses
                .iter()
                .filter(|&&status| status == StatusCode::NO_CONTENT)
                .count(),
            3,
            "round {round}: the other polls must observe the cap: {statuses:?}"
        );
        let lease_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM job_leases l \
             JOIN jobs j ON j.id = l.job_id \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             WHERE p.project_id = $1 AND l.lease_status = 'active' AND l.runner_id IS NOT NULL",
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await
        .expect("count active leases");
        assert_eq!(lease_count, 1, "round {round}: project cap exceeded");

        if round < 19 {
            let offer = responses
                .into_iter()
                .find(|response| response.status() == StatusCode::OK)
                .expect("one offer");
            let offer = response_json(offer).await;
            let lease_id = Uuid::parse_str(offer["leaseId"].as_str().unwrap()).unwrap();
            sqlx::query(
                "UPDATE job_leases SET ack_deadline = now() - interval '1 second' WHERE id = $1",
            )
            .bind(lease_id)
            .execute(&pool)
            .await
            .expect("expire unacknowledged offer");
            assert_eq!(
                cicd::runner::reconcile_unacknowledged_leases(&pool)
                    .await
                    .expect("requeue unacknowledged offer"),
                1,
                "round {round}: offer must be requeued"
            );
        }
    }

    // Raise the cap to 2 — the sibling becomes claimable.
    sqlx::query("UPDATE projects SET max_running_jobs = 2 WHERE id = $1")
        .bind(project_id)
        .execute(&pool)
        .await
        .expect("raise cap");
    let response = poll(app.clone(), credentials[0].1.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let second_offer = response_json(response).await;
    assert!(
        second_offer["leaseId"].is_string(),
        "sibling claimed after raise: {second_offer:?}"
    );

    // Clear the cap entirely (null) — validation path for PATCH parity.
    let (cap_now,): (Option<i32>,) =
        sqlx::query_as("SELECT max_running_jobs FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .expect("fetch cap");
    assert_eq!(cap_now, Some(2));

    unsafe {
        match previous_secrets_key {
            Some(v) => std::env::set_var("CICD_SECRETS_KEY", v),
            None => std::env::remove_var("CICD_SECRETS_KEY"),
        }
        std::env::remove_var("CICD_RUNNER_REGISTRATION_TOKEN");
    }
    fixture_cleanup::projects(&pool).await;
    let _ = queue_ids;
}

#[tokio::test]
async fn audit_migration_preserves_populated_production_baseline() {
    let catalog = cicd::migrations().await.unwrap();
    let prior = migration_catalog_subset(&catalog, 123);
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    prior.run(&pool).await.unwrap();
    let audit_id: i64 = sqlx::query_scalar(
        "INSERT INTO audit_log (action, resource_type) VALUES ('audit.upgrade', 'fixture') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let heap: i64 =
        sqlx::query_scalar("SELECT pg_relation_filenode('audit_log'::regclass)::bigint")
            .fetch_one(&pool)
            .await
            .unwrap();
    catalog.run(&pool).await.unwrap();
    let preserved: (String, bool, bool, i64) = sqlx::query_as(
        "SELECT action, inserted_xid = '0'::xid8, inserted_epoch = '-infinity',
                pg_relation_filenode('audit_log'::regclass)::bigint
         FROM audit_log WHERE id = $1",
    )
    .bind(audit_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(preserved, ("audit.upgrade".into(), true, true, heap));
    migration_catalog_cleanup(pool, admin, schema).await;
}

#[tokio::test]
async fn audit_cursor_continues_through_original_rows_during_repeated_writes() {
    let pool = test_pool().await;
    let marker = format!("audit-cursor-{}", Uuid::new_v4().simple());
    // Reserve an earlier audit ID in a subtransaction that commits after page one.
    let mut delayed = pool.begin().await.unwrap();
    sqlx::query("SAVEPOINT delayed_audit")
        .execute(&mut *delayed)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO audit_log (action, resource_type, actor, created_at)
         VALUES ('audit.cursor', 'fixture', $1, TIMESTAMPTZ '2025-01-02')",
    )
    .bind(format!("{marker}-delayed"))
    .execute(&mut *delayed)
    .await
    .unwrap();
    sqlx::query("RELEASE SAVEPOINT delayed_audit")
        .execute(&mut *delayed)
        .await
        .unwrap();
    let mut delayed = Some(delayed);
    sqlx::query(
        "INSERT INTO audit_log (action, resource_type, actor, created_at)
         SELECT 'audit.cursor', 'fixture', $1 || '-' || n, TIMESTAMPTZ '2026-01-01'
         FROM generate_series(1, 7) AS n ORDER BY n",
    )
    .bind(&marker)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE audit_log SET inserted_epoch = '-infinity', inserted_xid = '18446744073709551615'
         WHERE actor = $1",
    )
    .bind(format!("{marker}-1"))
    .execute(&pool)
    .await
    .unwrap();
    let app = authenticated_app(pool.clone()).await;
    let mut cursor = None::<String>;
    let mut actors = Vec::new();
    for (page_index, expected_count) in [2, 2, 2, 1].into_iter().enumerate() {
        let mut path = format!("/api/v1/audit-log/page?limit=2&q={marker}");
        if let Some(cursor) = &cursor {
            if let Some(delayed) = delayed.take() {
                delayed.commit().await.unwrap();
            }
            sqlx::query(
                "INSERT INTO audit_log (action, resource_type, actor, created_at)
                 VALUES ('audit.cursor', 'fixture', $1, TIMESTAMPTZ '2025-01-01')",
            )
            .bind(format!("{marker}-new-{page_index}"))
            .execute(&pool)
            .await
            .unwrap();
            path.push_str(&format!("&cursor={cursor}"));
        }
        let page = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let body = response_json(page).await;
        if page_index == 0 {
            assert_eq!(body["total"], 7);
            assert!(
                body["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|action| action == "audit.cursor")
            );
        } else {
            assert!(body.get("total").is_none());
            assert!(body.get("actions").is_none());
        }
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), expected_count);
        actors.extend(
            items
                .iter()
                .map(|event| event["actor"].as_str().unwrap().to_owned()),
        );
        cursor = body["next_cursor"].as_str().map(str::to_owned);
        assert_eq!(cursor.is_some(), page_index < 3);
        if page_index == 0 {
            let (_, rest) = cursor.as_deref().unwrap().split_once(':').unwrap();
            let stale = app
                .clone()
                .oneshot(
                    Request::get(format!(
                        "/api/v1/audit-log/page?limit=2&q={marker}&cursor=1:{rest}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
        }
    }
    assert_eq!(
        actors,
        (1..=7)
            .rev()
            .map(|n| format!("{marker}-{n}"))
            .collect::<Vec<_>>(),
    );
    let refreshed = app
        .oneshot(
            Request::get(format!("/api/v1/audit-log/page?limit=2&q={marker}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    assert_eq!(response_json(refreshed).await["total"], 11);
}

#[tokio::test]
async fn audit_avatar_uses_actor_binding_instead_of_affected_identity() {
    let pool = test_pool().await;
    let issuer = "https://identity.example.test";
    let actor = Uuid::new_v4().to_string();
    let target = Uuid::new_v4().to_string();
    let actor_subject = Uuid::new_v4().to_string();
    let target_subject = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO identity_legacy_issuer (issuer) VALUES ($1)")
        .bind(issuer)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO identity_legacy_aliases (kind, alias, disposition, issuer, subject, assertion_reference)
         VALUES ('local_user_id', $1, 'identity', $2, $3, 'test'),
                ('local_user_id', $4, 'identity', $2, $5, 'test'),
                ('legacy_actor', 'historical-actor', 'identity', $2, $3, 'test')",
    )
    .bind(&actor)
    .bind(issuer)
    .bind(&actor_subject)
    .bind(&target)
    .bind(&target_subject)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO audit_log (action, resource_type, actor, identity_refs)
                 VALUES ('avatar', 'fixture', $1, $2), ('avatar', 'fixture', 'unknown-actor', $3),
                        ('avatar', 'fixture', 'historical-actor', NULL)",
    )
    .bind(&actor)
    .bind(serde_json::json!([
        {"kind": "local_user_id", "alias": target},
        {"kind": "local_user_id", "alias": actor},
    ]))
    .bind(serde_json::json!([{"kind": "local_user_id", "alias": target}]))
    .execute(&pool)
    .await
    .unwrap();

    use cicd_infra::audit_log::{page, recent};
    let events = page(&pool, 20, 0, Some("avatar"), None, None)
        .await
        .unwrap()
        .unwrap();
    let recent_events = recent(&pool).await.unwrap();
    assert_eq!(events.items.len(), 3);
    for event in events.items.iter().chain(
        recent_events
            .iter()
            .filter(|event| event.action == "avatar"),
    ) {
        let expected =
            (event.actor.as_deref() != Some("unknown-actor")).then_some(actor_subject.as_str());
        assert_eq!(event.actor_avatar_subject.as_deref(), expected);
    }
}

#[tokio::test]
async fn audit_log_page_reads_beyond_legacy_limit_and_applies_filters() {
    let pool = test_pool().await;
    let marker = format!("audit-page-{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO audit_log (action, resource_type, resource_id, actor, created_at) \
         SELECT CASE WHEN n % 2 = 0 THEN 'audit.page.even' ELSE 'audit.page.odd' END, \
                'pipeline', gen_random_uuid(), $1 || '-' || n::text, \
                TIMESTAMPTZ '2026-01-01T00:00:00Z' + n * INTERVAL '1 millisecond' \
         FROM generate_series(1, 205) AS n",
    )
    .bind(&marker)
    .execute(&pool)
    .await
    .expect("insert audit page fixtures");

    let created_index: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('idx_audit_log_created_id')::text")
            .fetch_one(&pool)
            .await
            .expect("read audit ordering index");
    assert_eq!(created_index.as_deref(), Some("idx_audit_log_created_id"));

    let action_index: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('idx_audit_log_action_created_id')::text")
            .fetch_one(&pool)
            .await
            .expect("read audit pagination index");
    assert_eq!(
        action_index.as_deref(),
        Some("idx_audit_log_action_created_id")
    );

    let app = authenticated_app(pool).await;
    let page = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/audit-log/page?limit=5&offset=200&q={marker}"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = response_json(page).await;
    assert_eq!(page["total"], 205);
    assert_eq!(page["limit"], 5);
    assert_eq!(page["offset"], 200);
    assert_eq!(page["items"].as_array().unwrap().len(), 5);
    assert_eq!(page["items"][0]["actor"], format!("{marker}-5"));
    assert_eq!(page["items"][4]["actor"], format!("{marker}-1"));
    assert!(
        page["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|action| action == "audit.page.even")
    );
    assert!(
        page["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|action| action == "audit.page.odd")
    );

    let filtered = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/audit-log/page?limit=3&offset=3&action=audit.page.even&q={marker}"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(filtered.status(), StatusCode::OK);
    let filtered = response_json(filtered).await;
    assert_eq!(filtered["total"], 102);
    assert_eq!(filtered["items"].as_array().unwrap().len(), 3);
    assert!(
        filtered["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["action"] == "audit.page.even")
    );

    let past_end = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/audit-log/page?limit=3&offset=102&action=audit.page.even&q={marker}"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(past_end.status(), StatusCode::OK);
    let past_end = response_json(past_end).await;
    assert_eq!(past_end["total"], 102);
    assert!(past_end["items"].as_array().unwrap().is_empty());

    let invalid = app
        .oneshot(
            Request::get("/api/v1/audit-log/page?offset=-1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

async fn response_json(response: axum::response::Response) -> serde_json::Value {
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read response body");
    serde_json::from_slice(&body).expect("json response")
}

fn set_cookie_value(headers: &HeaderMap, name: &str) -> String {
    set_cookie_values(headers)
        .into_iter()
        .find_map(|cookie| {
            let prefix = format!("{name}=");
            cookie
                .strip_prefix(&prefix)
                .and_then(|rest| rest.split(';').next())
                .map(str::to_string)
        })
        .unwrap_or_else(|| panic!("missing Set-Cookie for {name}"))
}

fn assert_set_cookie_contains(headers: &HeaderMap, name: &str, expected: &str) {
    let cookie = set_cookie_values(headers)
        .into_iter()
        .find(|cookie| cookie.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("missing Set-Cookie for {name}"));
    assert!(
        cookie.contains(expected),
        "expected Set-Cookie for {name} to contain {expected:?}, got {cookie:?}"
    );
}

fn assert_set_cookie_lacks(headers: &HeaderMap, name: &str, unexpected: &str) {
    let cookie = set_cookie_values(headers)
        .into_iter()
        .find(|cookie| cookie.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("missing Set-Cookie for {name}"));
    assert!(
        !cookie.contains(unexpected),
        "expected Set-Cookie for {name} not to contain {unexpected:?}, got {cookie:?}"
    );
}

fn set_cookie_values(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().expect("valid Set-Cookie").to_string())
        .collect()
}

async fn login_access_token(app: axum::Router, username: &str, password: &str) -> String {
    let response = app
        .oneshot(
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","password":"{password}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response_json(response).await["access_token"]
        .as_str()
        .expect("access token")
        .to_owned()
}

#[tokio::test]
async fn service_account_tokens_authenticate_as_machine_principal() {
    let pool = test_pool().await;
    // Admin issues a service account.
    let admin_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let admin_name = format!("sa-admin-{}", admin_id.simple());
    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(admin_id)
        .bind(&admin_name)
        .execute(&pool)
        .await
        .expect("insert admin");

    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(admin_id)
        .bind(cicd_app::auth::hash_password("IntegrationPass1!").expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert credential");
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url) \
         VALUES ($1, $2, $3), ($4, $5, $6)",
    )
    .bind(project_id)
    .bind(format!("sa-project-{}", project_id.simple()))
    .bind(format!("https://forge.example/{}.git", project_id.simple()))
    .bind(other_project_id)
    .bind(format!("sa-project-{}", other_project_id.simple()))
    .bind(format!(
        "https://forge.example/{}.git",
        other_project_id.simple()
    ))
    .execute(&pool)
    .await
    .expect("insert service account projects");

    let app =
        cicd::api::app_with_auth_secret(Some(pool.clone()), Some(format!("sa-secret-{admin_id}")));
    let login = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{admin_name}","password":"IntegrationPass1!"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let admin_access: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(login.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let admin_access = admin_access["access_token"].as_str().unwrap().to_owned();

    // Create a service account through the admin API.
    let create = app
        .clone()
        .oneshot(
            Request::post("/api/v1/admin/service-accounts")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {admin_access}"))
                .body(Body::from(
                    r#"{"name":"ci-bot","description":"CI automation bot"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        create.status(),
        StatusCode::CREATED,
        "admin must create service accounts"
    );
    let created: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let sa_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(created["name"], "ci-bot");
    assert_eq!(created["enabled"], true);

    // Issue a forge_sat token for the service account.
    let issue = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/admin/service-accounts/{sa_id}/tokens"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {admin_access}"))
                .body(Body::from(format!(
                    r#"{{"name":"ci-bot-token","project_id":"{project_id}","scopes":["api:read"]}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(issue.status(), StatusCode::CREATED);
    let issued: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(issue.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let raw_token = issued["token"].as_str().unwrap();
    assert!(
        raw_token.starts_with("forge_sat_"),
        "service-account tokens use forge_sat_ prefix, got {raw_token}"
    );
    assert_eq!(issued["project_id"], project_id.to_string());

    // The SAT authenticates and exposes principal metadata.
    let who = app
        .clone()
        .oneshot(
            Request::get("/api/v1/auth/principal")
                .header("authorization", format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(who.status(), StatusCode::OK, "SAT must authenticate");
    let me: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(who.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(me["principal_type"], "service_account");
    assert_eq!(me["service_account"]["name"], "ci-bot");
    assert_eq!(me["project_id"], project_id.to_string());

    // SAT carries its scopes into protected routes (read-only scope list).
    let projects = app
        .clone()
        .oneshot(
            Request::get("/api/v1/projects")
                .header("authorization", format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        projects.status(),
        StatusCode::OK,
        "SAT must reach scoped routes"
    );
    let visible_projects: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(projects.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(visible_projects.as_array().unwrap().len(), 1);
    assert_eq!(visible_projects[0]["id"], project_id.to_string());

    let allowed_project = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/projects/{project_id}"))
                .header("authorization", format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed_project.status(), StatusCode::OK);

    let denied_project = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/projects/{other_project_id}"))
                .header("authorization", format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied_project.status(), StatusCode::FORBIDDEN);

    let invalid_scope = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/admin/service-accounts/{sa_id}/tokens"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {admin_access}"))
                .body(Body::from(format!(
                    r#"{{"name":"invalid-project","project_id":"{}","scopes":["api:read"]}}"#,
                    Uuid::new_v4()
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_scope.status(), StatusCode::BAD_REQUEST);

    let unscoped_issue = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/admin/service-accounts/{sa_id}/tokens"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {admin_access}"))
                .body(Body::from(
                    r#"{"name":"unscoped-token","scopes":["api:read"]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unscoped_issue.status(), StatusCode::CREATED);
    let unscoped: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(unscoped_issue.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(unscoped["project_id"].is_null());
    let unscoped_token = unscoped["token"].as_str().unwrap();

    let unscoped_projects = app
        .clone()
        .oneshot(
            Request::get("/api/v1/projects")
                .header("authorization", format!("Bearer {unscoped_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unscoped_projects.status(), StatusCode::OK);
    let unscoped_projects: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(unscoped_projects.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(unscoped_projects.as_array().unwrap().is_empty());

    let unscoped_project = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/projects/{project_id}"))
                .header("authorization", format!("Bearer {unscoped_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unscoped_project.status(), StatusCode::FORBIDDEN);

    // Disabling the service account blocks its tokens.
    sqlx::query("UPDATE service_accounts SET enabled = false WHERE id = $1")
        .bind(sa_id)
        .execute(&pool)
        .await
        .expect("disable service account");
    let blocked = app
        .clone()
        .oneshot(
            Request::get("/api/v1/auth/principal")
                .header("authorization", format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        blocked.status(),
        StatusCode::UNAUTHORIZED,
        "disabled service account tokens must be rejected"
    );
}

#[tokio::test]
async fn tenants_crud_and_project_scoping() {
    let pool = test_pool().await;
    // Admin + regular user with credentials.
    let admin_id = Uuid::new_v4();
    let admin_name = format!("tenant-admin-{}", admin_id.simple());
    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(admin_id)
        .bind(&admin_name)
        .execute(&pool)
        .await
        .expect("insert admin");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(admin_id)
        .bind(cicd_app::auth::hash_password("IntegrationPass1!").expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert credential");

    let user_id = Uuid::new_v4();
    let user_name = format!("tenant-user-{}", user_id.simple());
    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'viewer')")
        .bind(user_id)
        .bind(&user_name)
        .execute(&pool)
        .await
        .expect("insert viewer");
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(cicd_app::auth::hash_password("IntegrationPass1!").expect("hash password"))
        .execute(&pool)
        .await
        .expect("insert credential");

    let app = cicd::api::app_with_auth_secret(
        Some(pool.clone()),
        Some(format!("tenant-secret-{admin_id}")),
    );

    let login = |username: String| {
        let app = app.clone();
        async move {
            app.oneshot(
                Request::post("/api/v1/auth/login")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"username":"{username}","password":"IntegrationPass1!"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    let admin_login = login(admin_name.clone()).await;
    assert_eq!(admin_login.status(), StatusCode::OK);
    let admin_bearer = bearer(admin_login).await;

    // Admin creates a tenant.
    let tag = admin_id.simple().to_string();
    let tag8 = &tag[..8];
    let slug = format!("acme-{tag8}");
    let create = app
        .clone()
        .oneshot(
            Request::post("/api/v1/admin/tenants")
                .header("authorization", admin_bearer.clone())
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"slug":"{slug}","display_name":"Acme Corp"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        create.status(),
        StatusCode::CREATED,
        "admin must create tenant"
    );
    let created = response_json(create).await;
    let tenant_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    // Admin adds the viewer as a tenant member.
    let membership = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/admin/tenants/{tenant_id}/memberships"))
                .header("authorization", admin_bearer.clone())
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"user_id":"{user_id}","role":"member"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        membership.status(),
        StatusCode::CREATED,
        "membership must be added"
    );

    // A project inside the tenant.
    let project = app
        .clone()
        .oneshot(
            Request::post("/api/v1/projects")
                .header("authorization", admin_bearer.clone())
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"name":"tenant-proj-{tag8}","repository_url":"https://example.invalid/{tag8}.git","tenant_id":"{tenant_id}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        project.status(),
        StatusCode::OK,
        "project with tenant must be created"
    );

    // Viewer (tenant member, no project membership) sees ONLY tenant-scoped
    // metadata in the project list: the tenant project appears because tenant
    // membership implies read visibility per the target model (bounded step).
    let user_login = login(user_name).await;
    assert_eq!(user_login.status(), StatusCode::OK);
    let user_bearer = bearer(user_login).await;
    let list = app
        .clone()
        .oneshot(
            Request::get("/api/v1/projects")
                .header("authorization", user_bearer.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let body = String::from_utf8(
        axum::body::to_bytes(list.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let projects: serde_json::Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = projects
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(
        names.iter().any(|n| n.starts_with("tenant-proj-")),
        "tenant member must see the tenant project, got: {names:?}"
    );

    // Suspending the tenant hides it from listings.
    sqlx::query("UPDATE tenants SET status = 'suspended' WHERE id = $1")
        .bind(tenant_id)
        .execute(&pool)
        .await
        .expect("suspend tenant");
    let list2 = app
        .clone()
        .oneshot(
            Request::get("/api/v1/projects")
                .header("authorization", user_bearer.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list2.status(), StatusCode::OK);
    let body2 = String::from_utf8(
        axum::body::to_bytes(list2.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let projects2: serde_json::Value = serde_json::from_str(&body2).unwrap();
    let names2: Vec<&str> = projects2
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(
        !names2.iter().any(|n| n.starts_with("tenant-proj-")),
        "suspended tenant projects must be hidden, got: {names2:?}"
    );
}

#[tokio::test]
async fn repository_release_pages_preserve_tag_uniqueness() {
    let pool = test_pool().await;
    let repository = format!("releases-{}", Uuid::new_v4().simple());
    let neighbor = format!("releases-{}", Uuid::new_v4().simple());
    for name in [&repository, &neighbor] {
        sqlx::query("INSERT INTO repositories (id, name) VALUES ($1, $2)")
            .bind(Uuid::new_v4())
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (repo, n) in [
        (&repository, 1),
        (&repository, 2),
        (&repository, 3),
        (&neighbor, 1),
    ] {
        sqlx::query(
            "INSERT INTO releases (id,repository_name,tag_name,name,created_at) \
             VALUES ($1,$2,$3,$3,now()+$4::integer*interval '1 second')",
        )
        .bind(Uuid::new_v4())
        .bind(repo)
        .bind(format!("v{n}"))
        .bind(n)
        .execute(&pool)
        .await
        .unwrap();
    }
    let app = authenticated_app(pool).await;
    let releases = format!("/api/v1/repos/{repository}/releases");
    for (offset, expected) in [(0, Some("v3")), (2, Some("v1")), (3, None)] {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!("{releases}?limit=1&offset={offset}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let page = response_json(response).await;
        assert_eq!(page["total"], 3);
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), usize::from(expected.is_some()));
        assert_eq!(
            items.first().and_then(|item| item["tag_name"].as_str()),
            expected
        );
    }

    let duplicate = app
        .clone()
        .oneshot(
            Request::post(&releases)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"tag_name":" v1 ","name":"Unexpected replacement"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(duplicate).await["error"]["message"],
        "release_tag_already_exists"
    );
    let unchanged = app
        .clone()
        .oneshot(
            Request::get(format!("{releases}/v1"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response_json(unchanged).await["name"], "v1");

    for (tag, expected) in [("v1", StatusCode::OK), ("missing", StatusCode::NOT_FOUND)] {
        let response = app
            .clone()
            .oneshot(
                Request::put(format!("{releases}/{tag}"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"name":"Updated metadata"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            let updated = response_json(response).await;
            assert_eq!(updated["name"], "Updated metadata");
            assert_eq!(updated["tag_name"], "v1");
        }
    }
}

#[tokio::test]
async fn pull_review_pages_count_selected_pull_head_and_author() {
    let pool = test_pool().await;
    let (root, project, worktree, _) = pipeline_recipe_project(
        &pool,
        "version: 1\njobs:\n  build:\n    commands: [echo build]\n",
    )
    .await;
    let (repository, storage): (Uuid, String) = sqlx::query_as(
        "SELECT r.id,r.storage_name FROM repository_catalog r JOIN projects p ON p.repository_id=r.id WHERE p.id=$1",
    )
    .bind(project)
    .fetch_one(&pool)
    .await
    .unwrap();
    let head = tokio::process::Command::new("git")
        .current_dir(&worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .await
        .unwrap();
    assert!(head.status.success());
    let head = std::str::from_utf8(&head.stdout).unwrap().trim();
    let other_head = "e".repeat(40);
    let pull = pull_fixture::insert(
        &pool,
        &storage,
        1,
        "Review",
        ("main", "main"),
        "open",
        "fixture",
    )
    .await;
    let neighbor = pull_fixture::insert(
        &pool,
        &storage,
        2,
        "Neighbor",
        ("main", "main"),
        "open",
        "fixture",
    )
    .await;
    let author: Uuid = sqlx::query_scalar(
        "SELECT created_by_user_id FROM pull_task_links WHERE pull_request_id=$1",
    )
    .bind(pull)
    .fetch_one(&pool)
    .await
    .unwrap();
    let operation = Uuid::new_v4();
    for (pull_id, count) in [(pull, 3), (neighbor, 1)] {
        for number in 1..=count {
            sqlx::query(
                "INSERT INTO pull_comments(id,pull_request_id,author_id,operation_id,base_sha,head_sha,severity,body) \
                 VALUES($1,$2,$3,$4,$5,$5,'note',$6)",
            )
            .bind(Uuid::now_v7())
            .bind(pull_id)
            .bind(author)
            .bind(if number == 1 { operation } else { Uuid::new_v4() })
            .bind(head)
            .bind(format!("Comment {number}"))
            .execute(&pool)
            .await
            .unwrap();
        }
    }
    for (commit, count) in [(head, 3), (other_head.as_str(), 1)] {
        for _ in 0..count {
            sqlx::query(
                "INSERT INTO pipelines(id,project_id,git_ref,commit_sha,status) VALUES($1,$2,'main',$3,'success')",
            )
            .bind(Uuid::now_v7())
            .bind(project)
            .bind(commit)
            .execute(&pool)
            .await
            .unwrap();
        }
    }
    let app = authenticated_app_with_git(
        pool,
        cicd::git_host::GitConfig {
            root: root.path().into(),
            ..Default::default()
        },
    )
    .await;
    let read = |path: String| {
        let app = app.clone();
        async move {
            app.oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap()
        }
    };
    let route = format!("/api/v1/catalog/repositories/{repository}/pulls/1");
    for list in [
        format!("{route}/comments?"),
        format!("{route}/checks?head_sha={head}&"),
    ] {
        for (offset, expected) in [(0, 2), (2, 1), (4, 0)] {
            let response = read(format!("{list}limit=2&offset={offset}")).await;
            assert_eq!(response.status(), StatusCode::OK, "{list}");
            let page = response_json(response).await;
            assert_eq!(page["total"], 3);
            assert_eq!(page["items"].as_array().unwrap().len(), expected);
        }
        assert_eq!(
            read(format!("{list}limit=101")).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let foreign_readback = read(format!("{route}/comments?operation_id={operation}")).await;
    assert_eq!(foreign_readback.status(), StatusCode::OK);
    assert_eq!(
        response_json(foreign_readback).await,
        serde_json::json!({"items": [], "total": 0})
    );
    let stale = read(format!("{route}/checks?head_sha={other_head}")).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn pull_requests_are_paged_filtered_and_readable_by_number() {
    let pool = test_pool().await;
    let repository_name = format!("pulls-{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO repositories (id, name) VALUES ($1, $2)")
        .bind(Uuid::new_v4())
        .bind(&repository_name)
        .execute(&pool)
        .await
        .expect("insert pull request test repository");

    for number in 1..=25 {
        let status = if number % 5 == 0 { "closed" } else { "open" };
        let title = if number == 7 {
            "Release candidate".to_string()
        } else {
            format!("Change {number}")
        };
        pull_fixture::insert(
            &pool,
            &repository_name,
            number,
            &title,
            (&format!("feature/{number}"), "main"),
            status,
            "reviewer",
        )
        .await;
    }

    let repository_name: String = sqlx::query_scalar("SELECT g.slug||'/'||r.slug FROM repository_catalog r JOIN git_groups g ON r.group_id=g.id WHERE r.storage_name=$1")
        .bind(&repository_name).fetch_one(&pool).await.unwrap();
    let repository_name = repository_name.replace('/', "%2F");
    let app = authenticated_app(pool).await;
    let default_page = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/repos/{repository_name}/pulls"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(default_page.status(), StatusCode::OK);
    let default_page = response_json(default_page).await;
    assert_eq!(default_page["total"], 25);
    assert_eq!(default_page["items"].as_array().unwrap().len(), 20);

    let page = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/repos/{repository_name}/pulls?limit=5&offset=5&status=open"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = response_json(page).await;
    assert_eq!(page["total"], 20);
    assert_eq!(page["items"].as_array().unwrap().len(), 5);
    assert_eq!(page["items"][0]["number"], 18);

    let search = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/v1/repos/{repository_name}/pulls?search=RELEASE"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(search.status(), StatusCode::OK);
    let search = response_json(search).await;
    assert_eq!(search["total"], 1);
    assert_eq!(search["items"][0]["number"], 7);

    let detail = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/repos/{repository_name}/pulls/7"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail.status(), StatusCode::OK);
    let detail = response_json(detail).await;
    assert_eq!(detail["title"], "Release candidate");

    let invalid = app
        .oneshot(
            Request::get(format!(
                "/api/v1/repos/{repository_name}/pulls?status=draft"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

async fn bearer(response: axum::response::Response) -> String {
    let body = String::from_utf8(
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    format!("Bearer {}", json["access_token"].as_str().unwrap())
}

// Independent historical fixture: these are the already-applied 36/37 bytes,
// not a copy loaded from the catalog whose completeness is under test.
const HISTORICAL_DEPLOYMENT_MIGRATIONS: [(i64, &str, &str, &str); 2] = [
    (
        36,
        "deployment idempotency",
        "ALTER TABLE deployments ADD COLUMN request_key uuid;\n\nCREATE UNIQUE INDEX deployments_environment_request_key_idx\n    ON deployments (environment_id, request_key);\n",
        "6ddb8c12a069cb39e9362fb0d471155cb64dbe1f25c5a3302f7c580ec5d12097acd61e05273820ce662fd25bb06e92c4",
    ),
    (
        37,
        "deployment plan source",
        "ALTER TABLE pipeline_plans DROP CONSTRAINT pipeline_plans_config_source_check;\nALTER TABLE pipeline_plans ADD CONSTRAINT pipeline_plans_config_source_check\n    CHECK (config_source IN ('repository', 'legacy_template', 'deployment'));\n",
        "e929bda9b62b3bbbf35a2dc829b2f754753531d5d8a03613f94cbd785ad7ca1c7839e217ae1c6e8a409d02e1772bf896",
    ),
];

fn migration_catalog_subset(
    catalog: &sqlx::migrate::Migrator,
    maximum: i64,
) -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            catalog
                .iter()
                .filter(|m| m.version <= maximum)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    }
}

async fn migration_catalog_empty_pool() -> (sqlx::PgPool, sqlx::PgPool, String) {
    let url = std::env::var("CICD_TEST_DATABASE_URL").expect("explicit test database URL");
    let options = sqlx::postgres::PgConnectOptions::from_str(&url).unwrap();
    assert!(
        options
            .get_database()
            .is_some_and(|name| name.starts_with("forge_test_"))
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let schema = format!("it_catalog_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    (pool, admin, schema)
}

async fn migration_catalog_cleanup(pool: sqlx::PgPool, admin: sqlx::PgPool, schema: String) {
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}

async fn migration_catalog_history(pool: &sqlx::PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn migration_catalog_failure(
    catalog: &sqlx::migrate::Migrator,
    pool: &sqlx::PgPool,
) -> sqlx::migrate::MigrateError {
    // SQLx returns validation errors before unlocking its session advisory
    // lock. Close the owned test connection before replaying another catalog.
    let mut connection = pool.acquire().await.unwrap();
    let result = catalog.run_direct(&mut *connection).await;
    connection.close().await.unwrap();
    result.expect_err("catalog must be rejected")
}

#[tokio::test]
async fn migration_catalog_contains_exact_historical_36_and_37() {
    let catalog = cicd::migrations().await.unwrap();
    let path = cicd::migrations_path();
    let released = sqlx::migrate::Migrator::new(path.as_path()).await.unwrap();
    assert_eq!(
        catalog.iter().map(|m| m.version).collect::<Vec<_>>(),
        (1..=40).chain(90..=133).collect::<Vec<_>>()
    );
    for (version, description, sql, checksum) in HISTORICAL_DEPLOYMENT_MIGRATIONS {
        let migration = catalog
            .iter()
            .find(|m| m.version == version)
            .expect("historical migration in catalog");
        assert_eq!(migration.description, description);
        // Check independent released bytes, apart from transaction setup.
        let body = released.iter().find(|m| m.version == version).unwrap();
        assert_eq!(body.sql, sql);
        assert_eq!(
            format!("{:x}", sha2::Sha384::digest(body.sql.as_bytes())),
            checksum
        );
        assert_eq!(migration.checksum, body.checksum);
        assert!(migration.sql.ends_with(body.sql.as_ref()));
    }
}

#[tokio::test]
async fn migration_catalog_fresh_and_prior_35_or_37_upgrade() {
    let catalog = cicd::migrations().await.unwrap();
    for prior_schema in [None, Some(35), Some(37), Some(38), Some(39)] {
        let (pool, admin, schema) = migration_catalog_empty_pool().await;
        if let Some(version) = prior_schema {
            migration_catalog_subset(&catalog, version)
                .run(&pool)
                .await
                .unwrap();
        }
        catalog.run(&pool).await.unwrap();
        let versions: Vec<i64> =
            sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(versions, (1..=40).chain(90..=133).collect::<Vec<_>>());
        let history = migration_catalog_history(&pool).await;
        catalog.run(&pool).await.unwrap();
        assert_eq!(migration_catalog_history(&pool).await, history);
        migration_catalog_cleanup(pool, admin, schema).await;
    }
}

#[tokio::test]
async fn migration_catalog_accepts_historical_data_and_rejects_missing_versions() {
    use sqlx::migrate::{MigrateError, Migration, MigrationType};
    let catalog = cicd::migrations().await.unwrap();
    let legacy = migration_catalog_subset(&catalog, 35);
    let mut historical = migration_catalog_subset(&catalog, 35);
    for (version, description, sql, _) in HISTORICAL_DEPLOYMENT_MIGRATIONS {
        historical.migrations.to_mut().push(Migration::new(
            version,
            description.into(),
            MigrationType::Simple,
            sql.into(),
            false,
        ));
    }
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    historical.run(&pool).await.unwrap();
    let project = Uuid::new_v4();
    let environment = Uuid::new_v4();
    let pipeline = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let request_key = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, 'catalog-history', 'http://localhost/git/fixture-project.git')")
        .bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO environments (id, project_id, name) VALUES ($1, $2, 'history')")
        .bind(environment)
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'success')")
        .bind(pipeline).bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO deployments (id, environment_id, pipeline_id, git_ref, status, request_key) VALUES ($1, $2, $3, 'main', 'success', $4)")
        .bind(deployment).bind(environment).bind(pipeline).bind(request_key).execute(&pool).await.unwrap();
    let config_hash = "a".repeat(64);
    let plan_hash = "b".repeat(64);
    sqlx::query("INSERT INTO pipeline_plans (pipeline_id, config_source, parser_version, git_ref, config_sha256, plan_sha256, raw_config, plan) VALUES ($1, 'deployment', 'fixture/1', 'main', $2, $3, 'immutable fixture', '{\"stages\":[]}'::jsonb)")
        .bind(pipeline).bind(&config_hash).bind(&plan_hash).execute(&pool).await.unwrap();
    let history = migration_catalog_history(&pool).await;
    assert!(matches!(
        migration_catalog_failure(&legacy, &pool).await,
        MigrateError::VersionMissing(36)
    ));
    assert_eq!(migration_catalog_history(&pool).await, history);
    catalog
        .run(&pool)
        .await
        .expect("published catalog accepts historical 36/37");
    let after = migration_catalog_history(&pool).await;
    let preserved_history: Vec<_> = after
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["version"].as_i64().unwrap() <= 37)
        .cloned()
        .collect();
    assert_eq!(serde_json::json!(preserved_history), history);
    let preserved: (Uuid, bool, serde_json::Value) = sqlx::query_as(
        "SELECT d.request_key, EXISTS(SELECT 1 FROM pipeline_plans pp WHERE pp.pipeline_id=d.pipeline_id),
                a.evidence->'planning_snapshot'
         FROM deployments d JOIN audit_log a ON a.resource_id=d.pipeline_id
         WHERE d.id=$1 AND a.action='pipeline.plan_retired'",
    )
    .bind(deployment)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(preserved.0, request_key);
    assert!(!preserved.1);
    assert_eq!(preserved.2["config_source"], "deployment");
    assert_eq!(preserved.2["config_sha256"], config_hash);
    assert_eq!(preserved.2["plan_sha256"], plan_hash);
    let app = authenticated_app(pool.clone()).await;
    let plan = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/pipelines/{pipeline}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plan.status(), StatusCode::OK);
    let plan = response_json(plan).await;
    assert!(plan["plan"].is_null());
    let deployments = app
        .oneshot(
            Request::get(format!("/api/v1/environments/{environment}/deployments"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(deployments.status(), StatusCode::OK);
    assert_eq!(
        response_json(deployments).await["items"][0]["id"],
        deployment.to_string()
    );
    migration_catalog_cleanup(pool, admin, schema).await;
}

#[tokio::test]
async fn migration_catalog_checksum_mismatch_does_not_change_history() {
    use sqlx::migrate::MigrateError;
    let catalog = cicd::migrations().await.unwrap();
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    catalog.run(&pool).await.unwrap();
    let history = migration_catalog_history(&pool).await;
    let mut changed = catalog;
    let migration = changed
        .migrations
        .to_mut()
        .iter_mut()
        .find(|m| m.version == 36)
        .expect("version 36");
    migration.checksum = std::borrow::Cow::Owned(vec![0; 48]);
    assert!(matches!(
        migration_catalog_failure(&changed, &pool).await,
        MigrateError::VersionMismatch(36)
    ));
    assert_eq!(migration_catalog_history(&pool).await, history);
    migration_catalog_cleanup(pool, admin, schema).await;
}

#[tokio::test]
async fn migration_catalog_accepts_historical_38_and_preserves_outbox() {
    use sqlx::migrate::{MigrateError, Migration, MigrationType};
    // Independent bytes captured from an existing image and checked against
    // its applied ledger; never load this fixture from the tested catalog.
    let historical_sql = include_str!("fixtures/historical_platform_messaging.sql");
    assert_eq!(
        format!("{:x}", sha2::Sha384::digest(historical_sql.as_bytes())),
        "875f127c9f0c51477f61cee89816edea0168d5cf842f3bdbfce5d683df033af224f5619035439f84359f671aee2981ce"
    );
    let catalog = cicd::migrations().await.unwrap();
    let legacy = migration_catalog_subset(&catalog, 37);
    let mut historical = migration_catalog_subset(&catalog, 37);
    historical.migrations.to_mut().push(Migration::new(
        38,
        "platform messaging".into(),
        MigrationType::Simple,
        historical_sql.into(),
        false,
    ));
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    historical.run(&pool).await.unwrap();
    let project = Uuid::new_v4();
    let pipeline = Uuid::new_v4();
    let message = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, 'messaging-history', 'https://example.invalid/fixture.git')")
        .bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO pipelines (id, project_id, git_ref, status, terminal_event_seq) VALUES ($1, $2, 'main', 'success', 7)")
        .bind(pipeline).bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO messaging_outbox (id, source, event_id, subject, payload, fingerprint, published_at, stream, stream_sequence) VALUES ($1, 'ci-cd', $2, 'pipeline.finished', $3, $4, now(), 'historical', 11)")
        .bind(message).bind(Uuid::new_v4()).bind(b"historical fixture".as_slice()).bind([0x5a_u8; 32].as_slice())
        .execute(&pool).await.unwrap();
    // Migration 0109 adds an ordering field; every previously existing column
    // and the entire messaging receipt must retain its original value.
    let snapshot_sql = "SELECT jsonb_build_object('pipeline', (SELECT to_jsonb(p)-'delivery_order' FROM pipelines p WHERE id = $1), 'message', (SELECT to_jsonb(m) FROM messaging_outbox m WHERE id = $2))";
    let snapshot: serde_json::Value = sqlx::query_scalar(snapshot_sql)
        .bind(pipeline)
        .bind(message)
        .fetch_one(&pool)
        .await
        .unwrap();
    let history = migration_catalog_history(&pool).await;
    assert!(matches!(
        migration_catalog_failure(&legacy, &pool).await,
        MigrateError::VersionMissing(38)
    ));
    assert_eq!(migration_catalog_history(&pool).await, history);
    catalog
        .run(&pool)
        .await
        .expect("published catalog accepts applied version 38");
    let upgraded_history = migration_catalog_history(&pool).await;
    let preserved_history: Vec<_> = upgraded_history
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["version"].as_i64().unwrap() <= 38)
        .cloned()
        .collect();
    assert_eq!(serde_json::json!(preserved_history), history);
    let current: serde_json::Value = sqlx::query_scalar(snapshot_sql)
        .bind(pipeline)
        .bind(message)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(current, snapshot);
    let migration = catalog
        .iter()
        .find(|m| m.version == 38)
        .expect("version 38");
    let path = cicd::migrations_path();
    let released = sqlx::migrate::Migrator::new(path.as_path()).await.unwrap();
    let body = released.iter().find(|m| m.version == 38).unwrap();
    assert_eq!(body.sql, historical_sql);
    assert_eq!(migration.checksum, body.checksum);
    assert!(migration.sql.ends_with(body.sql.as_ref()));
    let mut changed = catalog;
    changed
        .migrations
        .to_mut()
        .iter_mut()
        .find(|m| m.version == 38)
        .unwrap()
        .checksum = std::borrow::Cow::Owned(vec![0; 48]);
    assert!(matches!(
        migration_catalog_failure(&changed, &pool).await,
        MigrateError::VersionMismatch(38)
    ));
    assert_eq!(migration_catalog_history(&pool).await, upgraded_history);
    let current: serde_json::Value = sqlx::query_scalar(snapshot_sql)
        .bind(pipeline)
        .bind(message)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(current, snapshot);
    let app = authenticated_app(pool.clone()).await;
    let response = app
        .oneshot(
            Request::get(format!("/api/v1/pipelines/{pipeline}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = response_json(response).await;
    assert_eq!(response["pipeline"]["id"], pipeline.to_string());
    assert_eq!(response["pipeline"]["status"], "success");
    migration_catalog_cleanup(pool, admin, schema).await;
}

#[tokio::test]
async fn migration_catalog_39_does_not_backfill_historical_terminal_authority() {
    let catalog = cicd::migrations().await.unwrap();
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    migration_catalog_subset(&catalog, 38)
        .run(&pool)
        .await
        .unwrap();
    let project = Uuid::new_v4();
    let pipeline = Uuid::new_v4();
    let stage = Uuid::new_v4();
    let job = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let runner = Uuid::new_v4();
    sqlx::query("INSERT INTO runners(id,name,credential_hash,credential_expires_at) VALUES($1,'historical-owner',$2,now()+interval '1 hour')")
        .bind(runner).bind(cicd_app::auth::hash_token("historical-owner-fixture"))
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,'historical-terminal','https://example.invalid/source.git')")
        .bind(project).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipelines(id,project_id,git_ref,status) VALUES($1,$2,'main','success')",
    )
    .bind(pipeline)
    .bind(project)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO stages(id,pipeline_id,name,position,status) VALUES($1,$2,'test',0,'success')",
    )
    .bind(stage)
    .bind(pipeline)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO jobs(id,stage_id,name,image,command,position,status) VALUES($1,$2,'test','unused','true',0,'success')")
        .bind(job).bind(stage).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger) VALUES($1,$2,1,'success','initial')")
        .bind(attempt).bind(job).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO job_leases(id,job_id,attempt_id,runner_id,runner_name,generation,lease_expires_at,acknowledged_at,completed_at,lease_status,terminal_status,lease_token_hash) VALUES($1,$2,$3,$4,'historical-owner',1,now(),now(),now(),'completed','success',$5)")
        .bind(lease).bind(job).bind(attempt).bind(runner)
        .bind(cicd_app::auth::hash_token("historical-lease-fixture"))
        .execute(&pool).await.unwrap();
    let original: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(l) FROM job_leases l WHERE id=$1")
            .bind(lease)
            .fetch_one(&pool)
            .await
            .unwrap();
    catalog.run(&pool).await.unwrap();
    catalog.run(&pool).await.unwrap();
    let preserved: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(l) - ARRAY['completion_received_at','embedded_dispatch','host_process'] FROM job_leases l WHERE id=$1",
    )
    .bind(lease)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(preserved, original);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT completion_received_at IS NULL AND embedded_dispatch IS NULL AND host_process IS NULL FROM job_leases WHERE id=$1"
        )
        .bind(lease)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let app = cicd::api::app_with_auth_secret(Some(pool.clone()), None);
    let response = app
        .oneshot(
            Request::get(format!("/api/v1/runner/leases/{lease}/receipt"))
                .header("authorization", "Bearer historical-owner-fixture")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let receipt = response_json(response).await;
    assert_eq!(receipt["terminalStatus"], "success");
    assert_eq!(receipt["terminalAcknowledged"], false);
    migration_catalog_cleanup(pool, admin, schema).await;
}

#[tokio::test]
async fn namespace_git_shares_human_access_without_project_memberships() {
    let pool = test_pool().await;
    let group = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let project = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    let name = format!("shared_{}", repository.simple());
    let public_name = format!("shared-{}/{name}", group.simple());
    let root = std::env::temp_dir().join(format!("forge-namespace-human-{repository}"));
    tokio::fs::create_dir_all(&root).await.unwrap();
    run_git(
        &["init", "--bare", "--quiet"],
        Some(&root.join(format!("{name}.git"))),
    )
    .await;
    let mut command = space_group_fixture::attach(
        space_group_fixture::state(&pool),
        Uuid::new_v4(),
        group,
        &format!("shared-{}", group.simple()),
        "Shared",
    )
    .await;
    sqlx::query("INSERT INTO repositories(id,name,visibility) VALUES($1,$2,'private')")
        .bind(repository)
        .bind(&name)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE repository_catalog SET group_id=$2 WHERE id=$1")
        .bind(repository)
        .bind(group)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO projects(id,name,repository_url,repository_id) VALUES($1,'Shared delivery','https://example.invalid/unrelated-tail.git',$2)")
        .bind(project).bind(repository).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,'Foreign','https://example.invalid/foreign.git')")
        .bind(foreign).execute(&pool).await.unwrap();
    let developer = Uuid::new_v4();
    let viewer = Uuid::new_v4();
    for (id, role) in [(developer, "developer"), (viewer, "viewer")] {
        sqlx::query("INSERT INTO users(id,username,role) VALUES($1,$2,$3)")
            .bind(id)
            .bind(format!("shared-{}", id.simple()))
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO user_credentials(user_id,password_hash) VALUES($1,$2)")
            .bind(id)
            .bind(cicd_app::auth::hash_password("SharedPass1!").unwrap())
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM project_memberships WHERE project_id=$1"
        )
        .bind(project)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    let app = cicd::api::app_with_git_and_auth_secret(
        Some(pool.clone()),
        cicd::git_host::GitConfig {
            root: root.clone(),
            internal_token: None,
        },
        Some(format!("shared-secret-{repository}")),
    );
    let developer_access = login_access_token(
        app.clone(),
        &format!("shared-{}", developer.simple()),
        "SharedPass1!",
    )
    .await;
    let viewer_access = login_access_token(
        app.clone(),
        &format!("shared-{}", viewer.simple()),
        "SharedPass1!",
    )
    .await;
    let retired = app
        .clone()
        .oneshot(
            Request::get(format!("/git/{name}.git/info/refs?service=git-upload-pack"))
                .header("authorization", format!("Bearer {developer_access}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retired.status(), StatusCode::NOT_FOUND);
    let duplicate_suffix = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{public_name}.git.git/info/refs?service=git-upload-pack"
            ))
            .header("authorization", format!("Bearer {developer_access}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(duplicate_suffix.status(), StatusCode::NOT_FOUND);
    for (access, service, status) in [
        (&developer_access, "git-upload-pack", StatusCode::OK),
        (&viewer_access, "git-upload-pack", StatusCode::OK),
        (&developer_access, "git-receive-pack", StatusCode::OK),
        (&viewer_access, "git-receive-pack", StatusCode::FORBIDDEN),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/git/{public_name}.git/info/refs?service={service}"
                ))
                .header("authorization", format!("Bearer {access}"))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            status,
            "human role must apply without a team ACL"
        );
    }
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/projects/{project}"))
                .header("authorization", format!("Bearer {viewer_access}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/projects")
                .header("authorization", format!("Bearer {viewer_access}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response_json(response)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == project.to_string())
    );
    for (scope, scoped_project) in [
        (vec!["git:read"], None),
        (vec!["git:read", "git:write"], Some(foreign)),
    ] {
        let token = format!(
            "cicd_{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        sqlx::query("INSERT INTO api_tokens(id,name,token_hash,token_hint,user_id,project_id,scopes,expires_at) VALUES($1,'shared-test',$2,'test',$3,$4,$5,now()+interval '1 day')")
            .bind(Uuid::new_v4()).bind(cicd_app::auth::hash_token(&token)).bind(developer).bind(scoped_project).bind(scope).execute(&pool).await.unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/git/{public_name}.git/info/refs?service=git-receive-pack"
                ))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "read-only and foreign-scoped credentials remain fenced"
        );
    }
    let schedule_input = serde_json::json!({"cron":"0 0 * * *","git_ref":"main","enabled":false});
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/projects/{project}/schedules"))
                .header("authorization", format!("Bearer {developer_access}"))
                .header("content-type", "application/json")
                .body(Body::from(schedule_input.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "active namespace schedule remains writable"
    );
    let schedule = response_json(response).await;
    let schedule_id = schedule["id"].as_str().unwrap();
    space_group_fixture::next(&mut command, DesiredSpaceState::Archived);
    assert!(
        space_group_fixture::apply(space_group_fixture::state(&pool), command)
            .await
            .drained
    );
    for (method, path) in [
        ("POST", format!("/api/v1/projects/{project}/schedules")),
        ("PATCH", format!("/api/v1/schedules/{schedule_id}")),
        ("DELETE", format!("/api/v1/schedules/{schedule_id}")),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("Bearer {developer_access}"))
                    .header("content-type", "application/json")
                    .body(Body::from(schedule_input.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::CONFLICT,
            "archived schedule use case: {method}"
        );
    }
    let row: (bool, String) = sqlx::query_as("SELECT enabled,git_ref FROM schedules WHERE id=$1")
        .bind(schedule_id.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        row,
        (false, "main".into()),
        "archived schedule row is preserved"
    );
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/git/{public_name}.git/info/refs?service=git-receive-pack"
            ))
            .header("authorization", format!("Bearer {developer_access}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = app
        .oneshot(
            Request::get(format!(
                "/git/{public_name}.git/info/refs?service=git-upload-pack"
            ))
            .header("authorization", format!("Bearer {viewer_access}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "archive retains history reads"
    );
    tokio::fs::remove_dir_all(root).await.unwrap();
}

async fn workspace_fixture(
    pool: &sqlx::PgPool,
    namespace: Uuid,
    slug: &str,
) -> (
    Uuid,
    Uuid,
    pdlc_shared::space_lifecycle::SpaceOwnerCommandV2,
) {
    let group = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let command = space_group_fixture::attach(
        space_group_fixture::state(pool),
        namespace,
        group,
        slug,
        "Same project",
    )
    .await;
    sqlx::query("INSERT INTO repositories(id,name,visibility) VALUES($1,$2,'private')")
        .bind(repository)
        .bind(format!("external_{}", repository.simple()))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE repository_catalog SET group_id=$2,slug='api',kind='external',storage_name=NULL,ready=true,external_url='https://example.test/api.git' WHERE id=$1").bind(repository).bind(group).execute(pool).await.unwrap();
    (group, repository, command)
}

#[tokio::test]
async fn catalog_write_lease_requires_an_active_confirmed_group() {
    let pool = test_pool().await;
    let (group, repository, _) = workspace_fixture(&pool, Uuid::new_v4(), "write-admission").await;
    let state = space_group_fixture::state(&pool);
    for lifecycle in ["active", "archiving", "archived"] {
        sqlx::query("UPDATE forge_space_catalog SET state=$2 WHERE group_id=$1")
            .bind(group)
            .bind(lifecycle)
            .execute(&pool)
            .await
            .unwrap();
        let lease = cicd::repository_catalog::catalog_write_lease(&state, repository).await;
        if lifecycle == "active" {
            lease
                .expect("active confirmed group admits the writer")
                .rollback()
                .await
                .unwrap();
        } else {
            let error =
                lease.expect_err("closed lifecycle must reject admission before any effect");
            let response = axum::response::IntoResponse::into_response(error);
            assert_eq!(response.status(), StatusCode::CONFLICT, "{lifecycle}");
            assert_eq!(
                response_json(response).await["error"]["message"],
                "namespace_resource_read_only",
                "{lifecycle}"
            );
        }
    }

    let pending_group = Uuid::new_v4();
    let standalone = Uuid::new_v4();
    sqlx::query("INSERT INTO repositories(id,name,visibility) VALUES($1,$2,'private')")
        .bind(standalone)
        .bind(format!("admission-{}", standalone.simple()))
        .execute(&pool)
        .await
        .unwrap();
    cicd::repository_catalog::catalog_write_lease(&state, standalone)
        .await
        .expect("a standalone repository does not require a group projection")
        .rollback()
        .await
        .unwrap();
    sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,$2,'Unconfirmed group')")
        .bind(pending_group)
        .bind(format!("unconfirmed-{}", pending_group.simple()))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE repository_catalog SET group_id=$2 WHERE id=$1")
        .bind(standalone)
        .bind(pending_group)
        .execute(&pool)
        .await
        .unwrap();
    let error = cicd::repository_catalog::catalog_write_lease(&state, standalone)
        .await
        .expect_err("an unconfirmed group must not inherit standalone write admission");
    let response = axum::response::IntoResponse::into_response(error);
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response_json(response).await["error"]["message"],
        "namespace_projection_missing"
    );
    pool.close().await;
}

#[tokio::test]
async fn deployment_approval_states_match_environment_history() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let (_, repository, _) = workspace_fixture(&pool, namespace, "approval-states").await;
    let configuration = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,name,repository_id,repository_url) VALUES($1,'Deploy',$2,'https://example.test/api.git')")
        .bind(configuration).bind(repository).execute(&pool).await.unwrap();
    let unprotected = Uuid::new_v4();
    let protected = Uuid::new_v4();
    for (id, name, guarded, required) in [
        (unprotected, "Development", false, 0_i32),
        (protected, "Production", true, 2_i32),
    ] {
        sqlx::query("INSERT INTO environments(id,project_id,name,protected,required_approvals) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(configuration).bind(name).bind(guarded).bind(required)
            .execute(&pool).await.unwrap();
    }
    let cases: [(Uuid, &str, &[&str]); 4] = [
        (unprotected, "not_required", &[]),
        (protected, "pending", &[]),
        (protected, "approved", &["approved", "approved"]),
        (protected, "rejected", &["approved", "approved", "rejected"]),
    ];
    let mut expected = std::collections::BTreeMap::new();
    for (environment, state, decisions) in cases {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO deployments(id,environment_id,git_ref,status) VALUES($1,$2,'main','success')")
            .bind(id).bind(environment).execute(&pool).await.unwrap();
        for (index, decision) in decisions.iter().enumerate() {
            sqlx::query("INSERT INTO deployment_approvals(id,deployment_id,decision,actor) VALUES($1,$2,$3,$4)")
                .bind(Uuid::new_v4()).bind(id).bind(*decision).bind(format!("reviewer-{index}"))
                .execute(&pool).await.unwrap();
        }
        expected.insert(id.to_string(), state.to_owned());
    }
    let app = authenticated_app(pool).await;
    let mut canonical = std::collections::BTreeMap::new();
    for environment in [unprotected, protected] {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!("/api/v1/environments/{environment}/deployments"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let rows = response_json(response).await;
        for row in rows["items"].as_array().unwrap() {
            canonical.insert(
                row["id"].as_str().unwrap().to_owned(),
                row["approval_state"].as_str().unwrap().to_owned(),
            );
        }
    }
    assert_eq!(canonical, expected);
}

#[tokio::test]
async fn deployment_maintenance_follows_owned_execution_and_preserves_manual_history() {
    let pool = test_pool().await;
    let project = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    for (id, name) in [
        (project, "Deployment owner"),
        (foreign, "Foreign configuration"),
    ] {
        sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,$2,'https://example.test/api.git')")
            .bind(id).bind(name).execute(&pool).await.unwrap();
    }
    let environment = Uuid::new_v4();
    sqlx::query("INSERT INTO environments(id,project_id,name) VALUES($1,$2,'Test')")
        .bind(environment)
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    let mut expected = std::collections::BTreeMap::new();
    for (pipeline_status, previous, next, source, owner_vars, same_project) in [
        (
            "queued",
            "pending",
            "pending",
            "deployment-approval",
            true,
            true,
        ),
        (
            "running",
            "pending",
            "running",
            "deployment-approval",
            true,
            true,
        ),
        (
            "success",
            "running",
            "success",
            "deployment-approval",
            true,
            true,
        ),
        (
            "failed",
            "pending",
            "failed",
            "deployment-rollback",
            true,
            true,
        ),
        (
            "canceled",
            "running",
            "failed",
            "deployment-approval",
            true,
            true,
        ),
        (
            "failed",
            "success",
            "success",
            "deployment-approval",
            true,
            true,
        ),
        ("success", "pending", "pending", "manual", true, true),
        (
            "success",
            "pending",
            "pending",
            "deployment-approval",
            false,
            true,
        ),
        (
            "success",
            "pending",
            "pending",
            "deployment-approval",
            true,
            false,
        ),
    ] {
        let deployment = Uuid::new_v4();
        let pipeline = Uuid::new_v4();
        let configuration = if same_project { project } else { foreign };
        let variables = if owner_vars {
            serde_json::json!({"deployment_id":deployment.to_string()})
        } else {
            serde_json::json!({})
        };
        sqlx::query("INSERT INTO pipelines(id,project_id,git_ref,status,variables) VALUES($1,$2,'main',$3,$4)")
            .bind(pipeline).bind(configuration).bind(pipeline_status).bind(variables).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline_triggers(id,project_id,source,idempotency_key,request_fingerprint,pipeline_id) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(Uuid::new_v4()).bind(configuration).bind(source).bind(deployment.to_string()).bind("a".repeat(64)).bind(pipeline).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO deployments(id,environment_id,pipeline_id,git_ref,status) VALUES($1,$2,$3,'main',$4)")
            .bind(deployment).bind(environment).bind(pipeline).bind(previous).execute(&pool).await.unwrap();
        expected.insert(deployment.to_string(), next.to_owned());
    }
    let mut config = cicd::runner::RuntimeRunnerConfig::from_config(
        &cicd::config::RuntimeConfig::from_env_source(|_| None, false).unwrap(),
    );
    config.mode = cicd::config::RunnerMode::HostShell;
    let maintenance = tokio::spawn(cicd::runner::maintenance_loop_with_config(
        pool.clone(),
        config,
    ));
    let mut actual = std::collections::BTreeMap::new();
    for _ in 0..50 {
        actual = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id,status FROM deployments WHERE environment_id=$1",
        )
        .bind(environment)
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, status)| (id.to_string(), status))
        .collect();
        if actual == expected {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    maintenance.abort();
    let _ = maintenance.await;
    assert_eq!(actual, expected);
    let app = authenticated_app(pool).await;
    let response = app
        .oneshot(
            Request::get(format!("/api/v1/environments/{environment}/deployments"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let rows = response_json(response).await;
    assert_eq!(rows["total"].as_u64(), Some(expected.len() as u64));
    assert_eq!(rows["items"].as_array().unwrap().len(), expected.len());
    for row in rows["items"].as_array().unwrap() {
        assert_eq!(
            row["status"].as_str().unwrap(),
            expected[row["id"].as_str().unwrap()]
        );
    }
}

#[tokio::test]
async fn delivery_configurations_replay_and_archive_preserve_identity_and_history() {
    let pool = test_pool().await;
    let namespace = Uuid::new_v4();
    let (_, repository, mut command) = workspace_fixture(&pool, namespace, "delivery-group").await;
    let app = authenticated_app(pool.clone()).await;
    let operation = Uuid::new_v4();
    let input =
        serde_json::json!({"operation_id":operation,"name":"Build","default_branch":"main"});
    let create = || {
        Request::post(format!(
            "/api/v1/catalog/repositories/{repository}/delivery-configs"
        ))
        .header("content-type", "application/json")
        .body(Body::from(input.to_string()))
        .unwrap()
    };
    let (a, b) = tokio::join!(app.clone().oneshot(create()), app.clone().oneshot(create()));
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a.status(), StatusCode::OK);
    assert_eq!(b.status(), StatusCode::OK);
    let a = response_json(a).await;
    assert_eq!(a, response_json(b).await);
    let id = a["id"].as_str().unwrap();
    let get = |path: String| Request::get(path).body(Body::empty()).unwrap();
    let details = app
        .clone()
        .oneshot(get(format!("/api/v1/delivery-configurations/{id}")))
        .await
        .unwrap();
    assert_eq!(details.status(), StatusCode::OK);
    let details = response_json(details).await;
    assert_eq!(details["id"], a["id"]);
    assert_eq!(details["repository_name"], "delivery-group/api");
    let missing = app
        .clone()
        .oneshot(get(format!(
            "/api/v1/delivery-configurations/{}",
            Uuid::new_v4()
        )))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(response_json(missing).await["error"]["code"], "not_found");
    let push = response_json(
        app.clone()
            .oneshot(get(format!(
                "/api/v1/catalog/repositories/{repository}/push-config"
            )))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        push["configuration_id"].is_null(),
        "new repositories never select a first configuration"
    );
    let select = Request::put(format!(
        "/api/v1/catalog/repositories/{repository}/push-config"
    ))
    .header("content-type", "application/json")
    .body(Body::from(
        serde_json::json!({"configuration_id":id}).to_string(),
    ))
    .unwrap();
    assert_eq!(
        app.clone().oneshot(select).await.unwrap().status(),
        StatusCode::OK
    );
    let update = Request::patch(format!("/api/v1/projects/{id}"))
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"repository_url":"https://example.test/foreign.git"}"#,
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(update).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    sqlx::query(
        "INSERT INTO pipelines(id,project_id,git_ref,status) VALUES($1,$2,'main','success')",
    )
    .bind(Uuid::new_v4())
    .bind(id.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let delete = Request::delete(format!("/api/v1/projects/{id}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(delete).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    space_group_fixture::next(&mut command, DesiredSpaceState::Archived);
    assert!(
        space_group_fixture::apply(space_group_fixture::state(&pool), command)
            .await
            .drained
    );
    assert_eq!(
        response_json(app.clone().oneshot(create()).await.unwrap()).await,
        a,
        "original replay remains readable after archive"
    );
    let changed_payload =
        serde_json::json!({"operation_id":operation,"name":"Changed","default_branch":"main"});
    let request = Request::post(format!(
        "/api/v1/catalog/repositories/{repository}/delivery-configs"
    ))
    .header("content-type", "application/json")
    .body(Body::from(changed_payload.to_string()))
    .unwrap();
    let conflict = app.clone().oneshot(request).await.unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(conflict).await["error"]["message"],
        "delivery_operation_payload_conflict"
    );
    let fresh =
        serde_json::json!({"operation_id":Uuid::new_v4(),"name":"Second","default_branch":"main"});
    let request = Request::post(format!(
        "/api/v1/catalog/repositories/{repository}/delivery-configs"
    ))
    .header("content-type", "application/json")
    .body(Body::from(fresh.to_string()))
    .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let replay = response_json(
        app.oneshot(get(format!(
            "/api/v1/catalog/repositories/{repository}/delivery-config-operations/{operation}"
        )))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(replay, a);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM delivery_configuration_operations WHERE repository_id=$1",
        )
        .bind(repository)
        .fetch_one(&pool)
        .await
        .unwrap(),
        1,
        "replay and rejected mutations preserve one committed operation"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pipelines WHERE project_id=$1")
            .bind(id.parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn workspace_push_decision_survives_policy_changes_and_disabled_replays() {
    let pool = test_pool().await;
    let (_, repository, _) = workspace_fixture(&pool, Uuid::new_v4(), "push-choice").await;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for (id, name) in [(first, "First"), (second, "Second")] {
        sqlx::query("INSERT INTO projects(id,name,repository_id,repository_url) VALUES($1,$2,$3,'https://example.test/api.git')").bind(id).bind(name).bind(repository).execute(&pool).await.unwrap();
    }
    assert_eq!(
        cicd_infra::delivery_configs::push_decision(
            &pool,
            repository,
            Some("disabled-event"),
            None
        )
        .await
        .unwrap(),
        None
    );
    sqlx::query(
        "INSERT INTO repository_push_configs(repository_id,configuration_id) VALUES($1,$2)",
    )
    .bind(repository)
    .bind(first)
    .execute(&pool)
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        cicd_infra::delivery_configs::push_decision(&pool, repository, Some("first-event"), None),
        cicd_infra::delivery_configs::push_decision(&pool, repository, Some("first-event"), None)
    );
    assert_eq!(a.unwrap(), Some(first));
    assert_eq!(b.unwrap(), Some(first));
    sqlx::query("UPDATE repository_push_configs SET configuration_id=$2 WHERE repository_id=$1")
        .bind(repository)
        .bind(second)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        cicd_infra::delivery_configs::push_decision(&pool, repository, Some("first-event"), None)
            .await
            .unwrap(),
        Some(first)
    );
    assert_eq!(
        cicd_infra::delivery_configs::push_decision(
            &pool,
            repository,
            Some("disabled-event"),
            None
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        cicd_infra::delivery_configs::push_decision(&pool, repository, Some("second-event"), None)
            .await
            .unwrap(),
        Some(second)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM repository_push_operations WHERE repository_id=$1"
        )
        .bind(repository)
        .fetch_one(&pool)
        .await
        .unwrap(),
        3
    );
}

#[tokio::test]
async fn corrupted_binding_rejects_repository_configuration_writes() {
    let pool = test_pool().await;
    let (group, repository, command) =
        workspace_fixture(&pool, Uuid::new_v4(), "corrupt-binding").await;
    let app = authenticated_app(pool.clone()).await;
    let mut corrupt = serde_json::to_value(&command).unwrap();
    corrupt["participant_instance_id"] = serde_json::json!(Uuid::new_v4());
    sqlx::query("UPDATE forge_space_catalog SET command=$2 WHERE group_id=$1")
        .bind(group)
        .bind(corrupt)
        .execute(&pool)
        .await
        .unwrap();
    let create = || {
        Request::post(format!(
        "/api/v1/catalog/repositories/{repository}/delivery-configs"
    ))
    .header("content-type", "application/json")
    .body(Body::from(
        serde_json::json!({"operation_id":Uuid::new_v4(),"name":"Build","default_branch":"main"})
            .to_string(),
    ))
    .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(create()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    sqlx::query("UPDATE forge_space_catalog SET command=$2 WHERE group_id=$1")
        .bind(group)
        .bind(serde_json::to_value(&command).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        app.oneshot(create()).await.unwrap().status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn legacy_configuration_delete_preserves_history_and_allows_empty_configuration() {
    let pool = test_pool().await;
    let retained = Uuid::new_v4();
    let empty = Uuid::new_v4();
    let pipeline = Uuid::new_v4();
    for (id, name) in [(retained, "Retained legacy"), (empty, "Empty legacy")] {
        sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,$2,'https://example.test/api.git')").bind(id).bind(name).execute(&pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO pipelines(id,project_id,status,git_ref) VALUES($1,$2,'success','main')",
    )
    .bind(pipeline)
    .bind(retained)
    .execute(&pool)
    .await
    .unwrap();
    let app = authenticated_app(pool.clone()).await;
    let response = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/v1/projects/{retained}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM pipelines WHERE id=$1")
            .bind(pipeline)
            .fetch_one(&pool)
            .await
            .unwrap(),
        pipeline
    );
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM projects WHERE id=$1")
            .bind(retained)
            .fetch_one(&pool)
            .await
            .unwrap(),
        retained
    );
    let response = app
        .oneshot(
            Request::delete(format!("/api/v1/projects/{empty}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM projects WHERE id=$1)")
            .bind(empty)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
}
