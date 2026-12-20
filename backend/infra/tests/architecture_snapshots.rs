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
    let mut declared: serde_json::Value =
        serde_json::from_slice(&artifact(&first, "0.1.1")).unwrap();
    declared["c4"] = json!({"status": "declared", "system": {"id": "example/wiki"}});
    store::publish(
        &pool,
        project,
        a.id,
        &[
            serde_json::to_vec(&declared).unwrap(),
            artifact(&second, "0.1.0"),
        ],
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
    let overview = store::snapshot_c4(&pool, project, &older).await.unwrap();
    assert_eq!(overview.len(), 2);
    assert_eq!(overview[0].repository_id, first.repository_id);
    assert_eq!(overview[0].declaration.as_ref(), Some(&declared["c4"]));
    assert_eq!(overview[1].repository_id, second.repository_id);
    assert_eq!(overview[1].declaration, None);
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
        store::snapshot_c4(&pool, other_project, &older)
            .await
            .unwrap()
            .is_empty()
    );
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
    let configuration_repository = Uuid::new_v4();
    let sibling_repository = Uuid::new_v4();
    for repository_id in [repository_id, configuration_repository, sibling_repository] {
        sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
            .bind(repository_id)
            .bind(format!("architecture-{}", repository_id.simple()))
            .execute(&pool)
            .await
            .unwrap();
    }
    let source_project = Uuid::new_v4();
    let sibling_project = Uuid::new_v4();
    for (project, repository) in [
        (source_project, repository_id),
        (sibling_project, sibling_repository),
    ] {
        sqlx::query("INSERT INTO projects(id,name,repository_url,repository_id) VALUES($1,$2,$3,$4)")
            .bind(project)
            .bind(format!("Architecture source {project}"))
            .bind(format!("https://example.test/{repository}"))
            .bind(repository)
            .execute(&pool)
            .await
            .unwrap();
    }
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
    let sibling = ScanInput {
        repository_id: sibling_repository,
        commit: "c".repeat(40),
    };
    let accepted = store::reserve(
        &mut tx,
        project,
        actor,
        key,
        vec![input.clone(), sibling.clone()],
    )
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
    let sibling_pipeline = cicd_infra::pipelines::trigger::insert_pipeline(
        &mut tx,
        sibling_project,
        &sibling.commit,
        Some(&sibling.commit),
        &json!({}),
    )
    .await
    .unwrap();
    store::bind_pipeline(&mut tx, accepted.id, &sibling, sibling_pipeline.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!accepted.replayed);
    assert_eq!(
        store::selected_commit(&pool, pipeline.id).await.unwrap(),
        Some(input)
    );
    assert_eq!(
        store::execution_repositories(&pool, accepted.id)
            .await
            .unwrap(),
        None
    );
    sqlx::query("UPDATE projects SET repository_id=$2 WHERE id=$1")
        .bind(project)
        .bind(configuration_repository)
        .execute(&pool)
        .await
        .unwrap();
    let mut inputs = [repository_id, sibling_repository];
    inputs.sort_unstable();
    assert_eq!(
        store::execution_repositories(&pool, accepted.id)
            .await
            .unwrap(),
        Some(
            std::iter::once(configuration_repository)
                .chain(inputs)
                .collect()
        )
    );
    let (progress, _) = store::progress(&pool, project, accepted.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(progress.state, "queued");
    assert!(store::ready_to_publish(&pool).await.unwrap().is_empty());
    pool.close().await;
}

#[tokio::test]
async fn artifact_protection_follows_the_immutable_plan() {
    let (pool, project) = fixture().await;
    let commit = "a".repeat(40);
    for (source, protected) in [("architecture_scan", true), ("repository", false)] {
        let mut tx = pool.begin().await.unwrap();
        let pipeline = cicd_infra::pipelines::trigger::insert_pipeline(
            &mut tx,
            project,
            "main",
            Some(&commit),
            &json!({}),
        )
        .await
        .unwrap();
        let plan = cicd_app::pipeline_plan::PipelinePlanSnapshot {
            config_source: source,
            parser_version: "forge-dsl/1.0.0",
            git_ref: "main".into(),
            resolved_commit_sha: Some(commit.clone()),
            config_sha256: "b".repeat(64),
            plan_sha256: "c".repeat(64),
            raw_config: String::new(),
            plan: json!({"format": "v1-dag", "version": 1}),
        };
        cicd_infra::pipelines::trigger::insert_plan(&mut tx, pipeline.id, &plan)
            .await
            .unwrap();
        let stage = Uuid::new_v4();
        let job = Uuid::new_v4();
        sqlx::query("INSERT INTO stages(id,pipeline_id,name,position,status) VALUES($1,$2,'test',0,'queued')")
            .bind(stage)
            .bind(pipeline.id)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO jobs(id,stage_id,name,image,command,position,status) VALUES($1,$2,'test','alpine:3.21','true',0,'queued')")
            .bind(job)
            .bind(stage)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(store::owns_job(&pool, job).await.unwrap(), protected);
    }
    pool.close().await;
}
