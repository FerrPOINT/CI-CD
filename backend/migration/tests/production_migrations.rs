//! Upgrade the confirmed production prefix without rewriting facts or checksums.
use serde_json::Value;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{borrow::Cow, path::Path, str::FromStr};
use uuid::Uuid;

#[path = "../catalog.rs"]
mod catalog;

fn subset(catalog: &sqlx::migrate::Migrator, maximum: i64) -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator {
        migrations: Cow::Owned(
            catalog
                .iter()
                .filter(|m| m.version <= maximum)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    }
}
async fn snapshot(pool: &PgPool, maximum: i64) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_agg(to_jsonb(m) ORDER BY version) FROM _sqlx_migrations m WHERE version<=$1",
    )
    .bind(maximum)
    .fetch_one(pool)
    .await
    .unwrap()
}
async fn rows(pool: &PgPool) -> Value {
    sqlx::query_scalar("SELECT jsonb_build_object('projects',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM projects t),'pipelines',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM pipelines t),'environments',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM environments t),'deployments',(SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM deployments t))")
        .fetch_one(pool).await.unwrap()
}

fn original_columns(mut observed: Value, original: &Value) -> Value {
    for (table, rows) in observed.as_object_mut().unwrap() {
        let columns = original[table].as_array().unwrap()[0].as_object().unwrap();
        for row in rows.as_array_mut().unwrap() {
            row.as_object_mut()
                .unwrap()
                .retain(|key, _| columns.contains_key(key));
        }
    }
    observed
}

#[tokio::test]
#[ignore = "requires explicit disposable CICD_TEST_DATABASE_URL"]
async fn production_runner_grant_migration_preserves_existing_project() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let catalog = catalog::load(&root.join("migrations")).await.unwrap();
    let url =
        std::env::var("CICD_TEST_DATABASE_URL").expect("explicit disposable PostgreSQL required");
    let options = PgConnectOptions::from_str(&url).unwrap();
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
    let schema = format!("runner_grants_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    subset(&catalog, 132).run(&pool).await.unwrap();
    let runner = Uuid::new_v4();
    let project = Uuid::new_v4();
    let sibling = Uuid::new_v4();
    sqlx::query("INSERT INTO runners(id,name) VALUES($1,'retained runner')")
        .bind(runner)
        .execute(&pool)
        .await
        .unwrap();
    for (id, name) in [
        (project, "retained project"),
        (sibling, "additional project"),
    ] {
        sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,$2,'https://example.test/source.git')")
            .bind(id).bind(name).execute(&pool).await.unwrap();
    }
    let before: Value = sqlx::query_scalar(
        "INSERT INTO external_runner_dispatch_grants(runner_id,project_id,allow_commands,publish_repositories)
         VALUES($1,$2,true,ARRAY['registry.test/retained/control']) RETURNING to_jsonb(external_runner_dispatch_grants.*)",
    ).bind(runner).bind(project).fetch_one(&pool).await.unwrap();
    let history = snapshot(&pool, 132).await;
    catalog.run(&pool).await.unwrap();
    assert_eq!(snapshot(&pool, 132).await, history);
    sqlx::query("INSERT INTO external_runner_dispatch_grants(runner_id,project_id,allow_commands) VALUES($1,$2,true)")
        .bind(runner).bind(sibling).execute(&pool).await.unwrap();
    let after: Value = sqlx::query_scalar(
        "SELECT to_jsonb(g) FROM external_runner_dispatch_grants g WHERE runner_id=$1 AND project_id=$2",
    ).bind(runner).bind(project).fetch_one(&pool).await.unwrap();
    assert_eq!(after, before);
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}

#[tokio::test]
#[ignore = "requires explicit disposable CICD_TEST_DATABASE_URL"]
async fn production_prefix_preserves_populated_rows_and_checksums() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let catalog = catalog::load(&root.join("migrations"))
        .await
        .unwrap();
    let historical = 118;
    let mut altered = subset(&catalog, historical);
    altered.migrations.to_mut()[0].checksum = Cow::Owned(vec![0; 48]);
    let url =
        std::env::var("CICD_TEST_DATABASE_URL").expect("explicit disposable PostgreSQL required");
    let options = PgConnectOptions::from_str(&url).unwrap();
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
        let name = format!("forge_test_production_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options.clone().database(&name))
            .await
            .unwrap();
        subset(&catalog, 95).run(&pool).await.unwrap();
        let project = Uuid::new_v4();
        let environment = Uuid::new_v4();
        let pipeline = Uuid::new_v4();
        sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,'retained-production','https://example.test/source.git')")
            .bind(project).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO environments(id,project_id,name) VALUES($1,$2,'retained')")
            .bind(environment)
            .bind(project)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO pipelines(id,project_id,git_ref,status) VALUES($1,$2,'main','success')",
        )
        .bind(pipeline)
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO deployments(id,environment_id,pipeline_id,git_ref,status,request_key) VALUES($1,$2,$3,'main','success',$4)")
            .bind(Uuid::new_v4()).bind(environment).bind(pipeline).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
        subset(&catalog, historical).run(&pool).await.unwrap();
        let original_plan: Value = sqlx::query_scalar(
            "INSERT INTO pipeline_plans(pipeline_id,config_source,parser_version,git_ref,
                 config_sha256,plan_sha256,raw_config,plan)
             VALUES($1,'legacy_template','forge-legacy-linear/1','main',
                 repeat('c',64),repeat('d',64),'retained evidence',
                 '{\"format\":\"legacy-linear\",\"stages\":[]}'::jsonb)
             RETURNING to_jsonb(pipeline_plans.*)",
        )
        .bind(pipeline)
        .fetch_one(&pool)
        .await
        .unwrap();
        let before = rows(&pool).await;
        let history = snapshot(&pool, historical).await;
        // Close the failed-validation connection: SQLx retains its advisory lock on errors.
        let mut connection = pool.acquire().await.unwrap();
        assert!(
            altered.run_direct(&mut *connection).await.is_err(),
            "an altered published checksum must be rejected"
        );
        connection.close().await.unwrap();
        assert_eq!(snapshot(&pool, historical).await, history);
        catalog.run(&pool).await.unwrap();
        assert_eq!(snapshot(&pool, historical).await, history);
        assert_eq!(original_columns(rows(&pool).await, &before), before);
        let (operational_plan_exists, evidence): (bool, Value) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM pipeline_plans WHERE pipeline_id=$1),
                    evidence->'planning_snapshot'
             FROM audit_log WHERE action='pipeline.plan_retired' AND resource_id=$1",
        )
        .bind(pipeline)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!operational_plan_exists);
        assert_eq!(evidence, original_plan);
        let applied = snapshot(&pool, i64::MAX).await;
        catalog.run(&pool).await.unwrap();
        assert_eq!(snapshot(&pool, i64::MAX).await, applied);
        assert_eq!(original_columns(rows(&pool).await, &before), before);
        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
    admin.close().await;
}
