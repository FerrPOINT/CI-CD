use std::str::FromStr;

use cicd_app::architecture_reports::ScanInput;
use cicd_infra::reports::architecture::{self as store, Error, Reservation};
use serde_json::json;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use uuid::Uuid;

#[path = "../../migration/catalog.rs"]
mod catalog;

async fn fixture() -> (PgPool, Uuid) {
    let url = std::env::var("CICD_TEST_DATABASE_URL").expect("explicit test PostgreSQL required");
    let schema = format!("architecture_{}", Uuid::new_v4().simple());
    let control = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&control)
        .await
        .unwrap();
    control.close().await;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(
            PgConnectOptions::from_str(&url)
                .unwrap()
                .options([("search_path", schema.as_str())]),
        )
        .await
        .unwrap();
    let path = std::path::Path::new("../migrations");
    let mut baseline = catalog::load(path).await.unwrap();
    baseline
        .migrations
        .to_mut()
        .retain(|migration| migration.version <= 127);
    baseline.run(&pool).await.unwrap();
    let applied = sqlx::query_as::<_, (i64, i64)>(
        "SELECT max(version),count(*) FROM _sqlx_migrations WHERE success",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(applied, (127, 78));
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,$2,$3)")
        .bind(project)
        .bind(format!("Architecture {project}"))
        .bind(format!("https://example.test/{project}"))
        .execute(&pool)
        .await
        .unwrap();
    catalog::load(path).await.unwrap().run(&pool).await.unwrap();
    (pool, project)
}

async fn reserve(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    key: Uuid,
    inputs: Vec<ScanInput>,
) -> Result<Reservation, Error> {
    let mut tx = pool.begin().await?;
    let reservation = store::reserve(&mut tx, project, user, key, inputs).await?;
    tx.commit().await?;
    Ok(reservation)
}

fn artifact(input: &ScanInput, scanner: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schema_version": 1, "scanner_version": scanner, "input": input,
        "files": [], "rust_edges": [], "rust": {}, "typescript": {}, "rust_rules": {}, "react_rules": {}
    })).unwrap()
}

#[tokio::test]
async fn concurrent_replay_and_late_completions_preserve_the_latest_success() {
    let (pool, project) = fixture().await;
    let actor = Uuid::new_v4();
    let first = ScanInput {
        repository_id: Uuid::from_u128(1),
        commit: "a".repeat(40),
    };
    let second = ScanInput {
        repository_id: Uuid::from_u128(2),
        commit: "b".repeat(40),
    };
    let key = Uuid::new_v4();

    let (a, b) = tokio::join!(
        reserve(
            &pool,
            project,
            actor,
            key,
            vec![first.clone(), second.clone()]
        ),
        reserve(
            &pool,
            project,
            actor,
            key,
            vec![second.clone(), first.clone()]
        ),
    );
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a.id, b.id);
    assert_ne!(a.replayed, b.replayed);
    assert!(matches!(
        reserve(&pool, project, actor, key, vec![first.clone()]).await,
        Err(Error::RequestConflict)
    ));

    let newest = reserve(&pool, project, actor, Uuid::new_v4(), vec![second.clone()])
        .await
        .unwrap();
    assert!(store::select(&pool, project, None).await.unwrap().is_none());
    let receipt = store::publish(&pool, project, newest.id, &[artifact(&second, "0.1.0")])
        .await
        .unwrap();
    assert!(matches!(
        store::publish(&pool, project, a.id, &[artifact(&first, "0.1.0")]).await,
        Err(Error::Invalid(_))
    ));
    store::publish(
        &pool,
        project,
        a.id,
        &[artifact(&first, "0.1.0"), artifact(&second, "0.1.0")],
    )
    .await
    .unwrap();
    let failed = reserve(&pool, project, actor, Uuid::new_v4(), vec![first.clone()])
        .await
        .unwrap();
    assert!(matches!(
        store::publish(&pool, project, failed.id, &[artifact(&second, "0.1.0")]).await,
        Err(Error::Invalid(_))
    ));
    let repeated = store::publish(&pool, project, newest.id, &[artifact(&second, "0.1.0")])
        .await
        .unwrap();
    assert_eq!(receipt.content_sha256, repeated.content_sha256);
    assert_eq!(receipt.published_at, repeated.published_at);
    assert!(matches!(
        store::publish(&pool, project, newest.id, &[artifact(&second, "different")]).await,
        Err(Error::PublicationConflict)
    ));

    let latest = store::select(&pool, project, None).await.unwrap().unwrap();
    assert_eq!(latest.receipt.scan_id, newest.id);
    assert_eq!(latest.inputs, [second.clone()]);
    let older = store::select(&pool, project, Some(a.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store::snapshot_report(&pool, project, &older, first.repository_id)
            .await
            .unwrap()
            .unwrap()["input"],
        serde_json::to_value(&first).unwrap()
    );
    assert!(
        store::snapshot_report(&pool, project, &latest, first.repository_id)
            .await
            .unwrap()
            .is_none()
    );
    let other_project = Uuid::new_v4();
    assert!(
        store::snapshot_report(&pool, other_project, &latest, second.repository_id)
            .await
            .unwrap()
            .is_none()
    );
    pool.close().await;
}

#[tokio::test]
async fn request_and_pipeline_binding_commit_together() {
    let (pool, project) = fixture().await;
    let repository_id = Uuid::new_v4();
    sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
        .bind(repository_id)
        .bind(format!("architecture-{}", repository_id.simple()))
        .execute(&pool)
        .await
        .unwrap();
    let source_project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,name,repository_url,repository_id) VALUES($1,$2,$3,$4)")
        .bind(source_project)
        .bind(format!("Architecture source {source_project}"))
        .bind(format!("https://example.test/{repository_id}"))
        .bind(repository_id)
        .execute(&pool)
        .await
        .unwrap();
    let input = ScanInput {
        repository_id,
        commit: "a".repeat(40),
    };
    let actor = Uuid::new_v4();
    let key = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let discarded = store::reserve(&mut tx, project, actor, key, vec![input.clone()])
        .await
        .unwrap();
    let wrong = "b".repeat(40);
    let pipeline = cicd_infra::pipelines::trigger::insert_pipeline(
        &mut tx,
        source_project,
        &wrong,
        Some(&wrong),
        &json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(
        store::bind_pipeline(&mut tx, discarded.id, &input, pipeline.id).await,
        Err(Error::RequestConflict)
    ));
    tx.rollback().await.unwrap();
    assert!(
        store::progress(&pool, project, discarded.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store::selected_commit(&pool, pipeline.id)
            .await
            .unwrap()
            .is_none()
    );

    let mut tx = pool.begin().await.unwrap();
    let accepted = store::reserve(&mut tx, project, actor, key, vec![input.clone()])
        .await
        .unwrap();
    let pipeline = cicd_infra::pipelines::trigger::insert_pipeline(
        &mut tx,
        source_project,
        &input.commit,
        Some(&input.commit),
        &json!({}),
    )
    .await
    .unwrap();
    store::bind_pipeline(&mut tx, accepted.id, &input, pipeline.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!accepted.replayed);
    assert_eq!(
        store::selected_commit(&pool, pipeline.id).await.unwrap(),
        Some(input)
    );
    let (progress, _) = store::progress(&pool, project, accepted.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(progress.state, "queued");
    assert!(store::ready_to_publish(&pool).await.unwrap().is_empty());
    pool.close().await;
}
