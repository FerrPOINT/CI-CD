use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

async fn notify(body: Value) -> StatusCode {
    let config = cicd::config::RuntimeConfig::test_default();
    let app =
        cicd::api::app_with_git_and_config(None, config.git.to_git_config(), None, config).unwrap();
    app.oneshot(
        Request::post("/api/v1/internal/git-push")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

fn event() -> Value {
    json!({"repository_id": Uuid::new_v4(), "ref_name": "refs/heads/main", "new_rev": "a".repeat(40)})
}

#[tokio::test]
async fn ordinary_git_push_requires_immutable_identity_and_exact_commit() {
    for field in ["repository_id", "ref_name", "new_rev"] {
        let mut body = event();
        body.as_object_mut().unwrap().remove(field);
        assert_eq!(
            notify(body).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field}"
        );
    }
    for field in [
        "repository",
        "old_rev",
        "task_candidate",
        "developer_workspace",
    ] {
        let mut body = event();
        body[field] = json!("unrecognized");
        assert_eq!(
            notify(body).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field}"
        );
    }
    assert_eq!(
        notify(json!({"repository":"demo", "ref_name":"refs/heads/main"})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
}

#[tokio::test]
async fn invalid_push_identity_or_commit_is_rejected_before_database_access() {
    let mut nil = event();
    nil["repository_id"] = json!(Uuid::nil());
    assert_eq!(notify(nil).await, StatusCode::BAD_REQUEST);
    for sha in [
        "",
        "HEAD",
        "main",
        "badsha",
        &"a".repeat(41),
        &"a".repeat(128),
    ] {
        let mut body = event();
        body["new_rev"] = json!(sha);
        assert_eq!(notify(body).await, StatusCode::BAD_REQUEST, "{sha}");
    }
}

#[tokio::test]
async fn valid_update_and_deletion_require_the_registered_repository() {
    assert_eq!(notify(event()).await, StatusCode::SERVICE_UNAVAILABLE);
    let mut sha256 = event();
    sha256["new_rev"] = json!("b".repeat(64));
    assert_eq!(notify(sha256).await, StatusCode::SERVICE_UNAVAILABLE);
    let mut deletion = event();
    deletion["new_rev"] = json!("0".repeat(40));
    assert_eq!(notify(deletion).await, StatusCode::SERVICE_UNAVAILABLE);
}
