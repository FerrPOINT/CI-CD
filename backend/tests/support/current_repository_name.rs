use super::*;

const SNAPSHOT: &str = "SELECT jsonb_build_object(
    'repositories',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM repositories r),
    'catalog',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM repository_catalog r),
    'groups',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM git_groups r),
    'projects',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM projects r),
    'pipelines',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM pipelines r),
    'pulls',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM pull_requests r),
    'tasks',(SELECT jsonb_agg(to_jsonb(r) ORDER BY pull_request_id,task_id) FROM pull_task_links r),
    'spaces',(SELECT jsonb_agg(to_jsonb(r) ORDER BY registry_instance_id,space_id) FROM forge_space_catalog r),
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
    pull_fixture::configure_fixture_environment();
    let registry = std::env::var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let space = Uuid::new_v4();
    let instance = std::env::var("CICD_NAMESPACE__INSTANCE_ID")
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let resource = serde_json::json!({
        "kind":"git_group", "instance_id":instance, "resource_id":group
    });
    let binding_command = serde_json::json!({
        "schema_version":1,
        "namespace":{"registry_instance_id":registry,"namespace_id":space},
        "resource":resource.clone(), "operation_id":Uuid::new_v4(),
        "generation":1, "state":"active", "create_spec":null
    });
    sqlx::query("INSERT INTO forge_namespace_bindings(resource_id,registry_instance_id,namespace_id,generation,state,command) VALUES($1,$2,$3,1,'active',$4)")
        .bind(group).bind(registry).bind(space).bind(binding_command)
        .execute(&pool).await.unwrap();
    let original_binding: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM forge_namespace_bindings b WHERE resource_id=$1",
    )
    .bind(group)
    .fetch_one(&pool)
    .await
    .unwrap();
    let owner_operation = Uuid::new_v4();
    let space_ref = serde_json::json!({"registry_instance_id":registry,"space_id":space});
    let owner_command = serde_json::json!({
        "schema_version":2, "space":space_ref.clone(), "participant_instance_id":instance,
        "operation_id":owner_operation, "revision":1, "desired_state":"active",
        "metadata":{"slug":"alpha","name":"alpha","description":"","responsible_subject":"fixture"}
    });
    let owner_receipt = serde_json::json!({
        "schema_version":2, "space":space_ref, "participant_instance_id":instance,
        "operation_id":owner_operation, "revision":1, "state":"active",
        "drained":true, "local_resource":resource
    });
    sqlx::query("INSERT INTO forge_space_catalog(registry_instance_id,space_id,group_id,revision,state,operation_id,command) VALUES($1,$2,$3,1,'active',$4,$5)")
        .bind(registry).bind(space).bind(group).bind(owner_operation).bind(&owner_command)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO forge_space_owner_operations(operation_id,registry_instance_id,space_id,revision,command,readback,owner_issuer,owner_subject) VALUES($1,$2,$3,1,$4,$5,'https://owner.fixture.invalid','fixture')")
        .bind(owner_operation).bind(registry).bind(space).bind(owner_command).bind(owner_receipt)
        .execute(&pool).await.unwrap();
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
    migration_catalog_subset(&catalog, 122)
        .run(&pool)
        .await
        .unwrap();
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
    let retired_binding: serde_json::Value = sqlx::query_scalar(
        "SELECT evidence FROM audit_log WHERE action='space.group_binding_retired' AND resource_id=$1",
    ).bind(group).fetch_one(&pool).await.unwrap();
    assert_eq!(
        retired_binding, original_binding,
        "the exact original binding remains in audit"
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('forge_namespace_bindings') IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap()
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
