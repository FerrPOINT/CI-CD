//! Synthetic task-bound PR rows for tests of unrelated reads/merge/identity fences.
use sqlx::PgPool;
use uuid::Uuid;

const REGISTRY: Uuid = Uuid::from_u128(0x10000000000040008000000000000001);
const INSTANCE: Uuid = Uuid::from_u128(0x10000000000040008000000000000002);

/// The integration binaries run serially against disposable databases.
#[allow(dead_code)]
pub fn configure_fixture_environment() {
    for (name, value) in [
        ("CICD_NAMESPACE__REGISTRY_INSTANCE_ID", REGISTRY.to_string()),
        ("CICD_NAMESPACE__INSTANCE_ID", INSTANCE.to_string()),
        (
            "CICD_NAMESPACE__PUBLIC_GIT_ORIGIN",
            "https://forge.fixture.invalid".into(),
        ),
    ] {
        if std::env::var_os(name).is_none() {
            // SAFETY: called by the serial real-DB test harness before starting the API.
            unsafe { std::env::set_var(name, value) };
        }
    }
}

#[allow(dead_code)]
pub async fn insert(
    pool: &PgPool,
    storage: &str,
    number: i32,
    title: &str,
    branches: (&str, &str),
    status: &str,
    author: &str,
) -> Uuid {
    let (repository, registry, namespace) = scope(pool, storage).await;
    let actor = Uuid::new_v4();
    sqlx::query("INSERT INTO users(id,username,role,central_sub) VALUES($1,$2,'developer',$3)")
        .bind(actor)
        .bind(format!("pr-fixture-{}", actor.simple()))
        .bind(Uuid::new_v4().to_string())
        .execute(pool)
        .await
        .unwrap();
    let pull = Uuid::now_v7();
    let tracker = Uuid::new_v4();
    let task = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO pull_requests(id,repository_name,number,title,source_branch,target_branch,status,created_by,primary_tracker_instance_id,primary_task_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind(pull).bind(storage).bind(number).bind(title).bind(branches.0).bind(branches.1).bind(status).bind(author).bind(tracker).bind(task).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO pull_task_links(pull_request_id,repository_id,tracker_instance_id,task_id,registry_instance_id,namespace_id,source_commit_sha,task_key_snapshot,created_by_user_id) VALUES($1,$2,$3,$4,$5,$6,$7,'FIXTURE-1',$8)")
        .bind(pull).bind(repository).bind(tracker).bind(task).bind(registry).bind(namespace).bind("a".repeat(40)).bind(actor).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO repository_pr_counters(repository_id,high_water_mark) VALUES($1,$2) ON CONFLICT(repository_id) DO UPDATE SET high_water_mark=GREATEST(repository_pr_counters.high_water_mark,EXCLUDED.high_water_mark)")
        .bind(repository).bind(number).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    pull
}

pub(super) async fn scope(pool: &PgPool, storage: &str) -> (Uuid, Uuid, Uuid) {
    let (repository, group): (Uuid, Option<Uuid>) =
        sqlx::query_as("SELECT id,group_id FROM repository_catalog WHERE storage_name=$1")
            .bind(storage)
            .fetch_one(pool)
            .await
            .unwrap();
    let group = match group {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,$2,'PR fixture')")
                .bind(id)
                .bind(format!("pr-{}", id.simple()))
                .execute(pool)
                .await
                .unwrap();
            sqlx::query("UPDATE repository_catalog SET group_id=$2 WHERE id=$1")
                .bind(repository)
                .bind(id)
                .execute(pool)
                .await
                .unwrap();
            id
        }
    };
    let binding: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT registry_instance_id,space_id FROM forge_space_catalog WHERE group_id=$1",
    )
    .bind(group)
    .fetch_optional(pool)
    .await
    .unwrap();
    let (registry, namespace) = if let Some(binding) = binding {
        binding
    } else {
        let registry = std::env::var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")
            .ok()
            .map(|v| v.parse::<Uuid>().unwrap())
            .unwrap_or(REGISTRY);
        let instance = std::env::var("CICD_NAMESPACE__INSTANCE_ID")
            .ok()
            .map(|v| v.parse::<Uuid>().unwrap())
            .unwrap_or(INSTANCE);
        let namespace = Uuid::new_v4();
        let operation = Uuid::new_v4();
        let slug: String = sqlx::query_scalar("SELECT slug FROM git_groups WHERE id=$1")
            .bind(group)
            .fetch_one(pool)
            .await
            .unwrap();
        let space = serde_json::json!({"registry_instance_id":registry,"space_id":namespace});
        let command = serde_json::json!({"schema_version":2,"space":space,
            "participant_instance_id":instance,"operation_id":operation,"revision":1,"desired_state":"active",
            "metadata":{"slug":slug,"name":"PR fixture","description":"","responsible_subject":"pr-fixture"}});
        let receipt = serde_json::json!({"schema_version":2,"space":space,
            "participant_instance_id":instance,"operation_id":operation,"revision":1,"state":"active","drained":true,
            "local_resource":{"instance_id":instance,"resource_id":group,"kind":"git_group"}});
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO forge_space_catalog(registry_instance_id,space_id,group_id,revision,state,operation_id,command)
                     VALUES($1,$2,$3,1,'active',$4,$5)")
            .bind(registry).bind(namespace).bind(group).bind(operation).bind(&command)
            .execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO forge_space_owner_operations(operation_id,registry_instance_id,space_id,revision,command,readback,owner_issuer,owner_subject)
                     VALUES($1,$2,$3,1,$4,$5,'https://auth.example.test','pr-fixture')")
            .bind(operation).bind(registry).bind(namespace).bind(command).bind(receipt)
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        (registry, namespace)
    };
    let instance: Uuid = sqlx::query_scalar("SELECT (command->>'participant_instance_id')::uuid FROM forge_space_catalog WHERE group_id=$1")
        .bind(group).fetch_one(pool).await.unwrap();
    // Namespace admission fixtures run serially/in isolated processes, as their
    // existing Central/namespace environment configuration already requires.
    for (name, value) in [
        ("CICD_NAMESPACE__INSTANCE_ID", instance),
        ("CICD_NAMESPACE__REGISTRY_INSTANCE_ID", registry),
    ] {
        match std::env::var(name) {
            Ok(configured) => assert_eq!(
                configured,
                value.to_string(),
                "fixture installation must match its namespace binding"
            ),
            Err(_) => unsafe {
                std::env::set_var(name, value.to_string());
            },
        }
    }
    (repository, registry, namespace)
}

/// Isolated admission fixtures use a real HTTP reader with synthetic Task metadata.
#[allow(dead_code)]
pub async fn task_reader(
    pool: &PgPool,
    storage: &str,
) -> (
    serde_json::Value,
    tokio::task::JoinHandle<()>,
    tempfile::NamedTempFile,
) {
    use std::io::Write;
    let (repository, registry, namespace) = scope(pool, storage).await;
    let instance: Uuid = sqlx::query_scalar("SELECT (b.command->>'participant_instance_id')::uuid FROM forge_space_catalog b JOIN repository_catalog r ON r.group_id=b.group_id WHERE r.id=$1")
        .bind(repository).fetch_one(pool).await.unwrap();
    let tracker = Uuid::new_v4();
    let task = Uuid::new_v4();
    let reference = serde_json::json!({"tracker_instance_id":tracker,"task_id":task});
    let now = sqlx::types::time::OffsetDateTime::now_utc().unix_timestamp();
    let readback = serde_json::json!({
        "space":{"registry_instance_id":registry,"space_id":namespace},
        "project":{"tracker_instance_id":tracker,"project_id":Uuid::new_v4()},
        "task":reference,"task_key":"FIXTURE-1","links_revision":1,"lifecycle_revision":1,"archived":false,
        "validity":{"observed_at":now,"valid_until":now+60}
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = axum::Router::new().route(
        "/api/v2/project-contexts/readback",
        axum::routing::post(move || {
            let readback = readback.clone();
            async move { axum::Json(readback) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut token = tempfile::NamedTempFile::new().unwrap();
    token.write_all(b"synthetic-task-reader").unwrap();
    // Callers run in a dedicated process, like the existing Central/admission fixtures.
    unsafe {
        std::env::set_var("CICD_NAMESPACE__INSTANCE_ID", instance.to_string());
        std::env::set_var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID", registry.to_string());
        std::env::set_var("CICD_NAMESPACE__TRACKER_INSTANCE_ID", tracker.to_string());
        std::env::set_var("CICD_NAMESPACE__TRACKER_URL", format!("http://{address}"));
        std::env::set_var("CICD_NAMESPACE__TRACKER_TOKEN_FILE", token.path());
    }
    (reference, server, token)
}
