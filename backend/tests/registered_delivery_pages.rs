use axum::{Json, Router, http::HeaderMap, routing::get};
use pdlc_shared::resource_context::{SpaceRepositoryPage, TaskPullEvidence};
use reqwest::StatusCode;
use sqlx::PgPool;
use uuid::Uuid;

#[path = "support/pull_fixture.rs"]
mod pull_fixture;

const TOKEN: &str = "pdlc_pat_registered_reader_page_fixture";

#[tokio::test]
#[ignore = "requires an owned forge_space_test PostgreSQL database and isolated process"]
async fn registered_reader_limits_preserve_delivery_scope() {
    let dsn = std::env::var("FORGE_SHARED_SPACE_TEST_DATABASE_URL").expect("owned PostgreSQL");
    let base = PgPool::connect(&dsn).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&base)
            .await
            .unwrap(),
        "forge_space_test",
    );
    let schema = format!("forge_reader_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&base)
        .await
        .unwrap();
    let search_path = format!("SET search_path TO {schema}");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(move |connection, _| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&search_path).execute(connection).await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .unwrap();
    cicd::migrations().await.unwrap().run(&pool).await.unwrap();

    let (registry, instance, reader) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let auth = Router::new()
        .route("/oidc/jwks", get(|| async { Json(serde_json::json!({ "keys": [] })) }))
        .route("/auth/tokens/introspect", get(move |headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
            Json(serde_json::json!({
                "sub": reader, "subject_kind": "service", "scopes": ["ci-cd:read"],
                "observed_at": time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"), "expires_at": null,
            }))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let auth_server = tokio::spawn(async move { axum::serve(listener, auth).await.unwrap() });
    // This opt-in test binary runs one fixture in an isolated process.
    unsafe {
        std::env::set_var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID", registry.to_string());
        std::env::set_var("CICD_NAMESPACE__INSTANCE_ID", instance.to_string());
        std::env::set_var("CICD_NAMESPACE__READER_SUBJECTS", reader.to_string());
        std::env::set_var("CICD_AUTH__CENTRAL_JWKS_URI", format!("{issuer}/oidc/jwks"));
        std::env::set_var("CICD_AUTH__CENTRAL_ISSUER", &issuer);
    }
    let git_root = tempfile::tempdir().unwrap();
    let config = cicd::git_host::GitConfig {
        root: git_root.path().into(),
        internal_token: None,
    };
    let first =
        cicd::git_host::create_repository_core(&pool, &config, "first-fixture", Some("public"))
            .await
            .unwrap();
    let second =
        cicd::git_host::create_repository_core(&pool, &config, "second-fixture", Some("public"))
            .await
            .unwrap();
    let first_pull = pull_fixture::insert(
        &pool,
        "first-fixture",
        1,
        "First",
        ("topic", "main"),
        "closed",
        "fixture",
    )
    .await;
    sqlx::query("UPDATE repository_catalog SET group_id=(SELECT group_id FROM repository_catalog WHERE id=$1) WHERE id=$2")
        .bind(first.id).bind(second.id).execute(&pool).await.unwrap();
    let second_pull = pull_fixture::insert(
        &pool,
        "second-fixture",
        1,
        "Second",
        ("topic", "main"),
        "closed",
        "fixture",
    )
    .await;
    let (space, tracker, task): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT namespace_id,tracker_instance_id,task_id FROM pull_task_links WHERE pull_request_id=$1",
    ).bind(first_pull).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pull_task_links(pull_request_id,repository_id,tracker_instance_id,task_id,registry_instance_id,namespace_id,source_commit_sha,task_key_snapshot,created_by_user_id)
         SELECT $2,$3,tracker_instance_id,task_id,registry_instance_id,namespace_id,source_commit_sha,task_key_snapshot,created_by_user_id
         FROM pull_task_links WHERE pull_request_id=$1",
    ).bind(first_pull).bind(second_pull).bind(second.id).execute(&pool).await.unwrap();

    let app =
        cicd::api::app_with_auth_secret(Some(pool.clone()), Some("fixture-reader-secret".into()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();
    let root = format!("{origin}/api/v2/spaces/{registry}/{space}");
    let mut names = std::collections::HashMap::new();
    for (offset, expected) in [(0, first.id), (1, second.id)] {
        let result: SpaceRepositoryPage = http
            .get(format!("{root}/repositories?limit=1&offset={offset}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result.space.space_id, space);
        assert_eq!(result.repositories.len(), 1);
        assert_eq!(result.repositories[0].repository_id, expected);
        names.insert(expected, result.repositories[0].public_name.clone());
    }
    let evidence = format!("{root}/task-evidence/{tracker}/{task}");
    let mut observed = Vec::new();
    for offset in 0..2 {
        let result: serde_json::Value = http
            .get(format!("{evidence}?limit=1&offset={offset}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result["total"], 2);
        let items: Vec<TaskPullEvidence> = serde_json::from_value(result["items"].clone()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].space.space_id, space);
        assert_eq!(
            names.get(&items[0].repository.repository_id),
            Some(&items[0].repository_name),
        );
        observed.push(items[0].pull_request_id);
    }
    assert!(observed.contains(&first_pull) && observed.contains(&second_pull));
    let empty: serde_json::Value = http
        .get(format!("{evidence}?limit=1&offset=2"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty, serde_json::json!({"items": [], "total": 2}));
    let other_task: serde_json::Value = http
        .get(format!("{root}/task-evidence/{tracker}/{}", Uuid::new_v4()))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(other_task, serde_json::json!({"items": [], "total": 0}));
    let foreign_space = format!(
        "{origin}/api/v2/spaces/{registry}/{}/task-evidence/{tracker}/{task}",
        Uuid::new_v4()
    );
    assert_eq!(
        http.get(foreign_space)
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
    );
    for endpoint in [format!("{root}/repositories"), evidence] {
        assert_eq!(
            http.get(format!("{endpoint}?limit=0"))
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        http.get(format!(
            "{origin}/api/v2/spaces/{registry}/{}/repositories?limit=1",
            Uuid::new_v4()
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );

    server.abort();
    auth_server.abort();
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&base)
        .await
        .unwrap();
}
