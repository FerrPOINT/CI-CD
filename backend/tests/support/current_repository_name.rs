use super::*;

const SNAPSHOT: &str = "SELECT jsonb_build_object(
    'repositories',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM repositories r),
    'catalog',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM repository_catalog r),
    'groups',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM git_groups r),
    'projects',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM projects r),
    'pipelines',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM pipelines r),
    'pulls',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM pull_requests r),
    'tasks',(SELECT jsonb_agg(to_jsonb(r) ORDER BY pull_request_id,task_id) FROM pull_task_links r),
    'bindings',(SELECT jsonb_agg(to_jsonb(r) ORDER BY resource_id) FROM forge_namespace_bindings r),
    'users',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM users r),
    'counters',(SELECT jsonb_agg(to_jsonb(r) ORDER BY repository_id) FROM repository_pr_counters r),
    'attach',(SELECT jsonb_agg(to_jsonb(r) ORDER BY operation_id) FROM repository_attach_operations r))";

#[tokio::test]
async fn populated_catalog_retires_aliases_without_changing_identity_or_history() {
    let catalog = cicd::migrations().await.unwrap();
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    migration_catalog_subset(&catalog, 118)
        .run(&pool)
        .await
        .unwrap();
    let group = Uuid::new_v4();
    let other_group = Uuid::new_v4();
    for (id, slug) in [(group, "alpha"), (other_group, "beta")] {
        sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,$2,$2)")
            .bind(id)
            .bind(slug)
            .execute(&pool)
            .await
            .unwrap();
    }
    let loose = Uuid::new_v4();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for (id, name) in [
        (loose, "loose"),
        (first, "former-flat"),
        (second, "other-storage"),
    ] {
        sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
            .bind(id)
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (id, owner) in [(first, group), (second, other_group)] {
        sqlx::query("UPDATE repository_catalog SET group_id=$2,slug='repository' WHERE id=$1")
            .bind(id)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO repository_aliases(alias,repository_id) VALUES('alpha/repository',$1),('past-address',$1),('beta/repository',$2)")
        .bind(first).bind(second).execute(&pool).await.unwrap();
    let configuration = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,name,repository_url,repository_id) VALUES($1,'Current delivery','https://fixture.invalid/former.git',$2)")
        .bind(configuration).bind(first).execute(&pool).await.unwrap();
    let pipeline = Uuid::new_v4();
    sqlx::query("INSERT INTO pipelines(id,project_id,git_ref,status,commit_sha) VALUES($1,$2,'main','success',$3)")
        .bind(pipeline).bind(configuration).bind("a".repeat(40)).execute(&pool).await.unwrap();
    pull_fixture::insert(
        &pool,
        "former-flat",
        7,
        "Retained review",
        ("feature", "main"),
        "merged",
        "fixture",
    )
    .await;
    sqlx::query("INSERT INTO repository_pr_counters(repository_id,high_water_mark) VALUES($1,9) ON CONFLICT(repository_id) DO UPDATE SET high_water_mark=EXCLUDED.high_water_mark")
        .bind(first)
        .execute(&pool)
        .await
        .unwrap();
    let operation = Uuid::new_v4();
    let payload =
        serde_json::json!({"operation_id":operation,"group_id":group,"slug":"repository"});
    let readback = serde_json::json!({"operation_id":operation,"repository_id":first,"group_id":group,"slug":"repository"});
    sqlx::query("INSERT INTO repository_attach_operations(operation_id,repository_id,actor_id,command,readback) VALUES($1,$2,$3,$4,$5)")
        .bind(operation).bind(first).bind(Uuid::new_v4()).bind(payload).bind(readback).execute(&pool).await.unwrap();
    let before: serde_json::Value = sqlx::query_scalar(SNAPSHOT).fetch_one(&pool).await.unwrap();
    let guard: String = sqlx::query_scalar(
        "SELECT pg_get_functiondef('forge_namespace_mutation_guard()'::regprocedure)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    catalog.run(&pool).await.unwrap();
    let after: serde_json::Value = sqlx::query_scalar(SNAPSHOT).fetch_one(&pool).await.unwrap();
    assert_eq!(
        after, before,
        "catalog, delivery, reviews and execution history stay identical"
    );
    let updated_guard: String = sqlx::query_scalar(
        "SELECT pg_get_functiondef('forge_namespace_mutation_guard()'::regprocedure)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        updated_guard,
        guard.replace("'repository_aliases',", ""),
        "retiring an address table must preserve unrelated owner/lifecycle guards"
    );
    for (name, expected) in [
        ("loose", Some(loose)),
        ("alpha/repository", Some(first)),
        ("beta/repository", Some(second)),
        ("former-flat", None),
        ("other-storage", None),
        ("past-address", None),
        ("alpha/repository/extra", None),
        ("missing", None),
    ] {
        let actual: Option<Uuid> = sqlx::query_scalar("SELECT forge_repository_public_id($1)")
            .bind(name)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(actual, expected, "{name}");
    }
    assert!(sqlx::query_scalar::<_,bool>("SELECT to_regclass('repository_aliases') IS NULL AND to_regprocedure('forge_legacy_repository_catalog()') IS NULL")
        .fetch_one(&pool).await.unwrap());
    let created = Uuid::new_v4();
    sqlx::query("INSERT INTO repositories(id,name) VALUES($1,'new-loose')")
        .bind(created)
        .execute(&pool)
        .await
        .unwrap();
    let projected: Uuid = sqlx::query_scalar("SELECT forge_repository_public_id('new-loose')")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        projected, created,
        "ordinary creation projects the current catalog directly"
    );
    migration_catalog_cleanup(pool, admin, schema).await;
}

#[tokio::test]
async fn ambiguous_public_names_abort_cutover_without_partial_data_changes() {
    let catalog = cicd::migrations().await.unwrap();
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    migration_catalog_subset(&catalog, 118)
        .run(&pool)
        .await
        .unwrap();
    for name in ["first-loose", "second-loose"] {
        sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
            .bind(Uuid::new_v4())
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE repository_catalog SET slug='ambiguous'")
        .execute(&pool)
        .await
        .unwrap();
    let before: serde_json::Value = sqlx::query_scalar(SNAPSHOT).fetch_one(&pool).await.unwrap();
    assert!(catalog.run(&pool).await.is_err());
    let after: serde_json::Value = sqlx::query_scalar(SNAPSHOT).fetch_one(&pool).await.unwrap();
    assert_eq!(after, before);
    assert!(sqlx::query_scalar::<_,bool>("SELECT to_regclass('repository_aliases') IS NOT NULL AND to_regprocedure('forge_repository_public_id(text)') IS NULL")
        .fetch_one(&pool).await.unwrap());
    let applied: i64 =
        sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE version=123")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(applied, 0, "failed cutover must not be recorded as applied");
    migration_catalog_cleanup(pool, admin, schema).await;
}
