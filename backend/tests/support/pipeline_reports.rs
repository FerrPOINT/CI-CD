use super::{login_access_token, response_json, test_pool};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn seed_project(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, repository_url) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(name)
        .bind("https://example.invalid/pipeline-reports.git")
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn report_client(pool: PgPool) -> (Router, String) {
    let admin = Uuid::new_v4();
    let username = format!("reports-admin-{}", admin.simple());
    let password = "ReportsFixture!2026";
    sqlx::query("INSERT INTO users (id, username, role) VALUES ($1, $2, 'admin')")
        .bind(admin)
        .bind(&username)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_credentials (user_id, password_hash) VALUES ($1, $2)")
        .bind(admin)
        .bind(cicd_app::auth::hash_password(password).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let app = cicd::api::app_with_auth_secret(Some(pool), Some(format!("reports-fixture-{admin}")));
    let token = login_access_token(app.clone(), &username, password).await;
    (app, token)
}

async fn read(app: &Router, token: &str, uri: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    response_json(response).await
}

async fn upload(app: &Router, token: &str, uri: &str, xml: &str, expected: StatusCode) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!(xml).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), expected, "{uri}");
    response_json(response).await
}

#[tokio::test]
async fn pipeline_page_and_report_share_project_scope_and_stable_results() {
    let pool = test_pool().await;
    let project = seed_project(&pool, "pipeline-reports").await;
    let empty = seed_project(&pool, "pipeline-reports-empty").await;
    let mut ids = Vec::new();
    for (status, duration) in [
        ("success", Some(10_i64)),
        ("failed", Some(30)),
        ("canceled", None),
        ("queued", None),
    ] {
        let id = Uuid::new_v4();
        ids.push(id);
        sqlx::query(
            "INSERT INTO pipelines (id, project_id, git_ref, status, created_at, started_at, finished_at)
             SELECT $1, $2, 'main', $3, t,
                    CASE WHEN $4::bigint IS NOT NULL THEN t END,
                    t + $4::bigint * interval '1 second'
             FROM (SELECT '2026-11-26 00:00:00+00'::timestamptz AS t) stamp",
        )
        .bind(id)
        .bind(project)
        .bind(status)
        .bind(duration)
        .execute(&pool)
        .await
        .unwrap();
    }

    let (app, token) = report_client(pool).await;
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let list = read(
        &app,
        &token,
        &format!("/api/v1/projects/{project}/pipelines?limit=2&offset=1"),
    )
    .await;
    assert_eq!(list["total"], 4);
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    assert_eq!(list["items"][0]["id"], ids[1].to_string());
    assert_eq!(list["items"][1]["id"], ids[2].to_string());
    let report = read(
        &app,
        &token,
        &format!("/api/v1/projects/{project}/reports/summary"),
    )
    .await;
    assert_eq!(report["total_pipelines"], 4);
    assert_eq!(report["successful_pipelines"], 1);
    assert_eq!(report["failed_pipelines"], 1);
    assert_eq!(report["success_rate"].as_f64(), Some(1.0 / 3.0));
    assert_eq!(report["average_duration_seconds"].as_f64(), Some(20.0));

    assert_eq!(
        read(&app, &token, &format!("/api/v1/projects/{empty}/pipelines")).await,
        json!({"items": [], "total": 0})
    );
    let report = read(
        &app,
        &token,
        &format!("/api/v1/projects/{empty}/reports/summary"),
    )
    .await;
    assert_eq!(report["total_pipelines"], 0);
    assert_eq!(report["success_rate"].as_f64(), Some(0.0));
    assert_eq!(report["average_duration_seconds"].as_f64(), Some(0.0));
}

#[tokio::test]
async fn junit_reupload_replaces_all_suites_and_rolls_back_on_write_failure() {
    let pool = test_pool().await;
    let project = seed_project(&pool, "job-reports").await;
    let pipeline = Uuid::new_v4();
    let stage = Uuid::new_v4();
    let job = Uuid::new_v4();
    sqlx::query("INSERT INTO pipelines (id, project_id, git_ref, status) VALUES ($1, $2, 'main', 'running')")
        .bind(pipeline)
        .bind(project)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO stages (id, pipeline_id, name, position, status) VALUES ($1, $2, 'build', 0, 'running')")
        .bind(stage)
        .bind(pipeline)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO jobs (id, stage_id, name, image, command, position, status) VALUES ($1, $2, 'test', 'alpine:3.21', 'true', 0, 'running')")
        .bind(job)
        .bind(stage)
        .execute(&pool).await.unwrap();
    // Reject the second insert to observe rollback after the delete and first insert.
    sqlx::query("ALTER TABLE test_reports ADD CHECK (suite_name <> 'rejected')")
        .execute(&pool)
        .await
        .unwrap();

    let (app, token) = report_client(pool).await;
    let uri = format!("/api/v1/jobs/{job}/test-report");
    assert_eq!(
        read(&app, &token, &uri).await,
        json!({"items": [], "total": 0, "summary": {"tests_total": 0, "tests_passed": 0, "tests_failed": 0, "tests_skipped": 0}})
    );
    let alpha = r#"<testsuite name="alpha"><testcase/></testsuite><testsuite name="beta"><testcase/></testsuite>"#;
    let delta = r#"<testsuite name="delta"><testcase/></testsuite><testsuite name="gamma"><testcase/></testsuite>"#;
    for _ in 0..2 {
        assert_eq!(
            upload(&app, &token, &uri, alpha, StatusCode::OK)
                .await
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let saved = read(&app, &token, &uri).await;
        assert_eq!(saved["total"], 2);
        assert_eq!(saved["summary"]["tests_passed"], 2);
        assert_eq!(saved["items"].as_array().unwrap().len(), 2);
        assert_eq!(saved["items"][0]["suite_name"], "alpha");
        assert_eq!(saved["items"][0]["tests_passed"], 1);
        assert_eq!(saved["items"][1]["suite_name"], "beta");
    }
    let saved = read(&app, &token, &uri).await;
    let invalid = r#"<testsuite name="updated"><testcase/></testsuite><testsuite name="rejected"><testcase/></testsuite>"#;
    upload(
        &app,
        &token,
        &uri,
        invalid,
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    assert_eq!(read(&app, &token, &uri).await, saved);

    tokio::join!(
        upload(&app, &token, &uri, alpha, StatusCode::OK),
        upload(&app, &token, &uri, delta, StatusCode::OK)
    );
    let saved = read(&app, &token, &uri).await;
    let suites: Vec<_> = saved["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|suite| suite["suite_name"].as_str().unwrap())
        .collect();
    assert!(
        suites == ["alpha", "beta"] || suites == ["delta", "gamma"],
        "{suites:?}"
    );
}
