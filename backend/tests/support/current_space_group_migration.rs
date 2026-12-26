//! Populated 0121 to 0122 upgrade and transactional rejection of unconfirmed links.
use super::*;
use pdlc_shared::{
    resource_context::{NamespaceRef, OwnerCommand, ResourceKind, ResourceRef},
    space_access::SpaceRef,
    space_lifecycle::{
        DesiredSpaceState, SpaceMetadata, SpaceOwnerCommandV2, SpaceOwnerReadbackV2,
    },
};

#[tokio::test]
#[ignore = "requires a disposable CICD_TEST_DATABASE_URL"]
async fn group_cutover_preserves_audit_and_pending_archive() {
    let all = cicd::migrations().await.unwrap();
    let prior = migration_catalog_subset(&all, 121);
    let (pool, admin, schema) = migration_catalog_empty_pool().await;
    prior.run(&pool).await.unwrap();
    let registry = Uuid::new_v4();
    let space = Uuid::new_v4();
    let group = Uuid::new_v4();
    let instance = Uuid::new_v4();
    let resource = ResourceRef {
        kind: ResourceKind::GitGroup,
        instance_id: instance,
        resource_id: group,
    };
    let old = OwnerCommand {
        schema_version: 1,
        namespace: NamespaceRef {
            registry_instance_id: registry,
            namespace_id: space,
        },
        resource: resource.clone(),
        operation_id: Uuid::new_v4(),
        generation: 1,
        state: "active".into(),
        create_spec: None,
    };
    sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,'upgrade-group','Group')")
        .bind(group)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO forge_namespace_bindings(resource_id,registry_instance_id,namespace_id,generation,state,command)
         VALUES($1,$2,$3,1,'active',$4)",
    ).bind(group).bind(registry).bind(space).bind(serde_json::to_value(&old).unwrap())
        .execute(&pool).await.unwrap();
    let original: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM forge_namespace_bindings b WHERE resource_id=$1",
    )
    .bind(group)
    .fetch_one(&pool)
    .await
    .unwrap();
    let error = all.run(&pool).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("forge_group_cutover_requires_confirmed_space")
    );
    let unchanged: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM forge_namespace_bindings b WHERE resource_id=$1",
    )
    .bind(group)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(original, unchanged);

    let command = SpaceOwnerCommandV2 {
        schema_version: 2,
        space: SpaceRef {
            registry_instance_id: registry,
            space_id: space,
        },
        participant_instance_id: instance,
        operation_id: Uuid::new_v4(),
        revision: 3,
        desired_state: DesiredSpaceState::Archived,
        metadata: SpaceMetadata {
            slug: "upgrade-group".into(),
            name: "Group".into(),
            description: "Fixture".into(),
            responsible_subject: "owner".into(),
        },
    };
    let pending = SpaceOwnerReadbackV2 {
        schema_version: 2,
        space: command.space.clone(),
        participant_instance_id: instance,
        operation_id: command.operation_id,
        revision: command.revision,
        state: command.desired_state,
        drained: false,
        local_resource: Some(resource),
    };
    let command_json = serde_json::to_value(&command).unwrap();
    let pending_json = serde_json::to_value(&pending).unwrap();
    sqlx::query(
        "INSERT INTO forge_space_catalog(registry_instance_id,space_id,group_id,revision,state,operation_id,command)
         VALUES($1,$2,$3,$4,'archiving',$5,$6)",
    ).bind(registry).bind(space).bind(group).bind(command.revision).bind(command.operation_id).bind(&command_json)
        .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO forge_space_owner_operations(operation_id,registry_instance_id,space_id,revision,
            command,readback,owner_issuer,owner_subject) VALUES($1,$2,$3,$4,$5,$6,'https://auth.example.test','owner')",
    ).bind(command.operation_id).bind(registry).bind(space).bind(command.revision).bind(&command_json).bind(&pending_json)
        .execute(&pool).await.unwrap();
    all.run(&pool).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('forge_namespace_bindings') IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let preserved: serde_json::Value =
        sqlx::query_scalar("SELECT evidence FROM audit_log WHERE action='space.group_binding_retired' AND resource_id=$1")
            .bind(group).fetch_one(&pool).await.unwrap();
    assert_eq!(preserved, original);
    let (state, receipt): (String, serde_json::Value) = sqlx::query_as(
        "SELECT forge_effective_group_state($1),readback FROM forge_space_owner_operations WHERE operation_id=$2",
    ).bind(group).bind(command.operation_id).fetch_one(&pool).await.unwrap();
    assert_eq!(state, "archiving");
    assert_eq!(receipt, pending_json);
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}
