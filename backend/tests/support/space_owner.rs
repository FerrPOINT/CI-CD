//! Real owner routes and full schema: no implicit group, durable replay and confirmed drain.
use super::{Profile, ProfileRole, group_drain};
use pdlc_shared::{
    resource_context::{ResourceKind, ResourceRef},
    space_access::SpaceRef,
    space_lifecycle::*,
};
use sqlx::PgPool;
use std::sync::{Arc, RwLock};
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "pdlc_pat_fixture_product_roles";

// Reuse an existing human profile; owner calls must never JIT a new human.
async fn catalog_projection(
    http: &reqwest::Client,
    origin: &str,
    profile: &Arc<RwLock<Profile>>,
    human: &Profile,
    expected: (Uuid, Uuid, SpaceRef, &str),
) {
    let (group, repository, space, state) = expected;
    let owner = profile.read().unwrap().clone();
    let mut reader = human.clone();
    reader.expires_in = 300;
    reader.scopes = vec!["ci-cd:read"];
    *profile.write().unwrap() = reader;
    for path in [
        format!("/api/v1/catalog/repositories?group_id={group}&managed=true&limit=1"),
        format!("/api/v1/git-groups/{group}/repositories?limit=1"),
    ] {
        let response = http
            .get(format!("{origin}{path}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "{path}: {text}");
        let page: cicd::repository_catalog::CatalogPage = serde_json::from_str(&text).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, repository);
        assert_eq!(page.items[0].state.as_deref(), Some(state));
        let namespace = page.items[0].namespace.as_ref().unwrap();
        assert_eq!(namespace.registry_instance_id, space.registry_instance_id);
        assert_eq!(namespace.namespace_id, space.space_id);
    }
    let response = http
        .get(format!("{origin}/api/v1/catalog/repositories/{repository}"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let item: cicd::repository_catalog::CatalogRepository = response.json().await.unwrap();
    assert_eq!(item.id, repository);
    assert_eq!(item.group_id, Some(group));
    assert_eq!(item.state.as_deref(), Some(state));
    let response = http
        .get(format!(
            "{origin}/api/v1/catalog/repositories?group_id={group}&sync_available=true&limit=1"
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let page: cicd::repository_catalog::CatalogPage = response.json().await.unwrap();
    assert_eq!(page.total, i64::from(state == "active"));
    assert_eq!(page.items.len(), usize::from(state == "active"));
    let response = http
        .get(format!(
            "{origin}/api/v1/catalog/repositories?group_id={group}&limit=1&offset=1"
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let page: cicd::repository_catalog::CatalogPage = response.json().await.unwrap();
    assert_eq!(page.total, 1);
    assert!(
        page.items.is_empty(),
        "lifecycle projection must not duplicate pagination rows"
    );
    let protected_catalog = format!(
        "{origin}/api/v2/spaces/{}/{}/repositories",
        space.registry_instance_id, space.space_id
    );
    let response = http
        .get(&protected_catalog)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
    let mut machine = owner.clone();
    machine.role = ProfileRole::Service;
    machine.scopes = vec!["ci-cd:read"];
    *profile.write().unwrap() = machine;
    let response = http
        .get(&protected_catalog)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    if state == "active" {
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(
            status,
            reqwest::StatusCode::OK,
            "{protected_catalog}: {body}"
        );
        let page: pdlc_shared::resource_context::SpaceRepositoryPage =
            serde_json::from_str(&body).unwrap();
        assert_eq!(page.space, space);
        assert_eq!(page.repositories.len(), 1);
        assert_eq!(page.repositories[0].repository_id, repository);
        let response = http
            .get(format!("{protected_catalog}?offset=50"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let empty: pdlc_shared::resource_context::SpaceRepositoryPage =
            response.json().await.unwrap();
        assert_eq!(empty.space, space);
        assert!(empty.repositories.is_empty());
        let response = http
            .get(format!(
                "{origin}/api/v2/spaces/{}/{}/repositories",
                space.registry_instance_id,
                Uuid::new_v4()
            ))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
        let response = http
            .get(format!(
                "{origin}/api/v2/spaces/{}/{}/task-evidence/{}/{}",
                space.registry_instance_id,
                space.space_id,
                Uuid::new_v4(),
                Uuid::new_v4()
            ))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let empty: serde_json::Value = response.json().await.unwrap();
        assert_eq!(empty, serde_json::json!({"items": [], "total": 0}));
    } else {
        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
    }
    *profile.write().unwrap() = owner;
}

fn command(registry: Uuid, instance: Uuid, space: Uuid) -> SpaceOwnerCommandV2 {
    SpaceOwnerCommandV2 {
        schema_version: 2,
        space: SpaceRef {
            registry_instance_id: registry,
            space_id: space,
        },
        participant_instance_id: instance,
        operation_id: Uuid::new_v4(),
        revision: 1,
        desired_state: DesiredSpaceState::Active,
        metadata: SpaceMetadata {
            slug: format!("space-{}", space.simple()),
            name: "Общее пространство".into(),
            description: "Без обязательного проекта или группы".into(),
            responsible_subject: "confirmed-responsible".into(),
        },
    }
}
fn next(c: &SpaceOwnerCommandV2, state: DesiredSpaceState) -> SpaceOwnerCommandV2 {
    let mut c = c.clone();
    c.revision += 1;
    c.operation_id = Uuid::new_v4();
    c.desired_state = state;
    c
}
async fn send(http: &reqwest::Client, origin: &str, c: &SpaceOwnerCommandV2) -> reqwest::Response {
    http.put(format!(
        "{origin}/api/v2/spaces/{}/{}/owner-state",
        c.space.registry_instance_id, c.space.space_id
    ))
    .bearer_auth(TOKEN)
    .json(c)
    .send()
    .await
    .unwrap()
}
async fn ack(response: reqwest::Response, c: &SpaceOwnerCommandV2) -> SpaceOwnerReadbackV2 {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "owner response: {body}");
    let receipt: SpaceOwnerReadbackV2 = serde_json::from_str(&body).unwrap();
    let mut checked = receipt.clone();
    checked.drained = true;
    assert!(checked.matches(c));
    receipt
}
pub(super) async fn send_attachment(
    http: &reqwest::Client,
    origin: &str,
    owner: &SpaceOwnerCommandV2,
    group: Uuid,
    slug: &str,
) -> reqwest::Response {
    http.put(format!(
        "{origin}/api/v2/spaces/{}/{}/git-group",
        owner.space.registry_instance_id, owner.space.space_id
    ))
    .bearer_auth(TOKEN)
    .json(&serde_json::json!({
        "group_id": group, "slug": slug, "expected_space_revision": owner.revision,
    }))
    .send()
    .await
    .unwrap()
}

async fn attached(response: reqwest::Response, group: Uuid, instance: Uuid) {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "group attachment: {body}");
    let attached: ResourceRef = serde_json::from_str(&body).unwrap();
    assert_eq!(
        attached,
        ResourceRef {
            kind: ResourceKind::GitGroup,
            instance_id: instance,
            resource_id: group
        }
    );
}

pub(super) async fn verify(pool: &PgPool, profile: Arc<RwLock<Profile>>, runner_owner: Uuid) {
    let original = profile.read().unwrap().clone();
    let owner = Uuid::new_v4();
    let registry = Uuid::new_v4();
    let instance = Uuid::new_v4();
    unsafe {
        std::env::set_var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID", registry.to_string());
        std::env::set_var("CICD_NAMESPACE__INSTANCE_ID", instance.to_string());
        std::env::set_var("CICD_NAMESPACE__OWNER_SUBJECTS", owner.to_string());
        std::env::set_var("CICD_NAMESPACE__READER_SUBJECTS", owner.to_string());
    }
    *profile.write().unwrap() = Profile {
        subject: owner,
        role: ProfileRole::Human("user"),
        expires_in: 300,
        scopes: vec!["ci-cd:write"],
    };
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(pool)
        .await
        .unwrap();
    let app =
        cicd::api::app_with_auth_secret(Some(pool.clone()), Some("fixture-owner-secret".into()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let previous_origin = std::env::var("CICD_NAMESPACE__PUBLIC_GIT_ORIGIN").ok();
    unsafe {
        std::env::set_var("CICD_NAMESPACE__PUBLIC_GIT_ORIGIN", &origin);
    }
    let served = app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    let empty = command(registry, instance, Uuid::new_v4());
    assert_eq!(
        send(&http, &origin, &empty).await.status(),
        reqwest::StatusCode::FORBIDDEN,
        "allowlisted human is not a machine owner"
    );
    profile.write().unwrap().role = ProfileRole::Agent;
    assert_eq!(
        send(&http, &origin, &empty).await.status(),
        reqwest::StatusCode::FORBIDDEN,
        "allowlisted agent is not a service owner"
    );
    profile.write().unwrap().role = ProfileRole::Service;
    let owner_profile = profile.read().unwrap().clone();
    *profile.write().unwrap() = Profile {
        role: ProfileRole::Service,
        scopes: vec!["ci-cd:read"],
        ..owner_profile.clone()
    };
    assert_eq!(
        send(&http, &origin, &empty).await.status(),
        reqwest::StatusCode::FORBIDDEN
    );
    *profile.write().unwrap() = owner_profile;
    profile.write().unwrap().subject = Uuid::new_v4();
    assert_eq!(
        send(&http, &origin, &empty).await.status(),
        reqwest::StatusCode::FORBIDDEN,
        "unregistered machine has no owner capability"
    );
    profile.write().unwrap().subject = owner;
    let groups: i64 = sqlx::query_scalar("SELECT count(*) FROM git_groups")
        .fetch_one(pool)
        .await
        .unwrap();
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(pool)
        .await
        .unwrap();
    let receipt = ack(send(&http, &origin, &empty).await, &empty).await;
    assert!(receipt.local_resource.is_none() && receipt.drained);
    assert_eq!(
        ack(send(&http, &origin, &empty).await, &empty).await,
        receipt
    );
    assert_eq!(
        groups,
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM git_groups")
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert_eq!(
        projects,
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects")
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let mut conflict = empty.clone();
    conflict.metadata.name = "Different payload".into();
    assert_eq!(
        send(&http, &origin, &conflict).await.status(),
        reqwest::StatusCode::CONFLICT
    );
    let mut foreign = command(registry, instance, Uuid::new_v4());
    foreign.operation_id = empty.operation_id;
    assert_eq!(
        send(&http, &origin, &foreign).await.status(),
        reqwest::StatusCode::CONFLICT
    );
    let archived_empty = next(&empty, DesiredSpaceState::Archived);
    assert!(
        ack(send(&http, &origin, &archived_empty).await, &archived_empty)
            .await
            .drained
    );
    let restored_empty = next(&archived_empty, DesiredSpaceState::Active);
    assert!(
        ack(send(&http, &origin, &restored_empty).await, &restored_empty)
            .await
            .drained
    );
    let stale = Uuid::new_v4();
    assert_eq!(
        send_attachment(&http, &origin, &empty, stale, "must-not-create")
            .await
            .status(),
        reqwest::StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM git_groups WHERE id=$1")
            .bind(stale)
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );

    // The first exact attachment owns the only group slot of a confirmed space.
    let racing = command(registry, instance, Uuid::new_v4());
    assert!(
        ack(send(&http, &origin, &racing).await, &racing)
            .await
            .local_resource
            .is_none()
    );
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let (first, second) = tokio::join!(
        send_attachment(&http, &origin, &racing, a, "first-racing-group"),
        send_attachment(&http, &origin, &racing, b, "second-racing-group")
    );
    let attached_group = match (first.status(), second.status()) {
        (reqwest::StatusCode::OK, reqwest::StatusCode::CONFLICT) => a,
        (reqwest::StatusCode::CONFLICT, reqwest::StatusCode::OK) => b,
        pair => panic!("unexpected attachment race outcome: {pair:?}"),
    };
    assert_eq!(
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT group_id FROM forge_space_catalog WHERE registry_instance_id=$1 AND space_id=$2"
        )
        .bind(registry)
        .bind(racing.space.space_id)
        .fetch_one(pool)
        .await
        .unwrap(),
        Some(attached_group)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM git_groups WHERE id=ANY($1)")
            .bind([a, b])
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );

    let runner = Uuid::new_v4();
    let credential = "space-owner-runner-fixture";
    sqlx::query("INSERT INTO runners(id,name,credential_hash,credential_expires_at,status,capabilities)
                 VALUES($1,$2,$3,now()+interval '1 hour','online','{\"executorKinds\":[\"shell\"]}')")
        .bind(runner)
        .bind(format!("space-owner-{runner}"))
        .bind(cicd_app::auth::hash_token(credential))
        .execute(pool)
        .await
        .unwrap();
    let restored_space = command(registry, instance, Uuid::new_v4());
    let restored_work = group_drain::work(pool, None).await;
    crate::runner_dispatch_grant::grant(pool, runner, restored_work.project, true, &[], &[]).await;
    restored_work.prepare_execution(pool, runner_owner).await;
    let restored_group = restored_work.group;
    assert!(
        ack(send(&http, &origin, &restored_space).await, &restored_space)
            .await
            .local_resource
            .is_none()
    );
    attached(
        send_attachment(
            &http,
            &origin,
            &restored_space,
            restored_group,
            &format!("drain-{}", restored_group.simple()),
        )
        .await,
        restored_group,
        instance,
    )
    .await;
    let restored_repo = sqlx::query_scalar("SELECT repository_id FROM projects WHERE id=$1")
        .bind(restored_work.project)
        .fetch_one(pool)
        .await
        .unwrap();
    catalog_projection(
        &http,
        &origin,
        &profile,
        &original,
        (
            restored_group,
            restored_repo,
            restored_space.space.clone(),
            "active",
        ),
    )
    .await;
    let pull = super::pull_fixture::insert(
        pool,
        &restored_work.storage,
        1,
        "Retained PR evidence",
        ("topic", "main"),
        "closed",
        "fixture",
    )
    .await;
    let (tracker, task): (Uuid, Uuid) = sqlx::query_as(
        "SELECT tracker_instance_id,task_id FROM pull_task_links WHERE pull_request_id=$1",
    )
    .bind(pull)
    .fetch_one(pool)
    .await
    .unwrap();
    let mut rename_archived = next(&restored_space, DesiredSpaceState::Archived);
    rename_archived.metadata.name = "Архив знаний".into();
    assert!(
        ack(
            send(&http, &origin, &rename_archived).await,
            &rename_archived
        )
        .await
        .drained
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT name FROM git_groups WHERE id=$1")
            .bind(restored_group)
            .fetch_one(pool)
            .await
            .unwrap(),
        "Архив знаний"
    );

    catalog_projection(
        &http,
        &origin,
        &profile,
        &original,
        (
            restored_group,
            restored_repo,
            restored_space.space.clone(),
            "archived",
        ),
    )
    .await;
    profile.write().unwrap().scopes = vec!["ci-cd:read"];
    let response = http
        .get(format!(
            "{origin}/api/v2/spaces/{registry}/{}/task-evidence/{tracker}/{task}",
            restored_space.space.space_id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let page: serde_json::Value = response.json().await.unwrap();
    assert_eq!(page["total"], 1);
    let evidence: Vec<pdlc_shared::resource_context::TaskPullEvidence> =
        serde_json::from_value(page["items"].clone()).unwrap();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].space, restored_space.space);
    assert_eq!(evidence[0].pull_request_id, pull);
    assert_eq!(evidence[0].repository.repository_id, restored_repo);
    assert_eq!(evidence[0].commits, vec!["a".repeat(40)]);
    profile.write().unwrap().scopes = vec!["ci-cd:write"];

    let poll = || {
        http.post(format!("{origin}/api/v1/runner/work:poll"))
            .bearer_auth(credential)
            .json(&serde_json::json!({
                "protocolVersion": 1, "capacity": {"freeSlots": 1}, "waitSeconds": 0
            }))
            .send()
    };
    assert_eq!(
        poll().await.unwrap().status(),
        reqwest::StatusCode::NO_CONTENT
    );
    let resume = next(&rename_archived, DesiredSpaceState::Active);
    assert!(
        ack(send(&http, &origin, &resume).await, &resume)
            .await
            .drained
    );
    let offered = poll().await.unwrap();
    let status = offered.status();
    let payload = offered.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "restored job: {payload}");
    let offer: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(offer["attempt"]["id"], restored_work.attempt.to_string());

    let work = group_drain::work(pool, Some(runner)).await;
    let active = command(registry, instance, Uuid::new_v4());
    let original_receipt = ack(send(&http, &origin, &active).await, &active).await;
    assert!(original_receipt.local_resource.is_none());
    let work_slug = format!("drain-{}", work.group.simple());
    for _ in 0..2 {
        attached(
            send_attachment(&http, &origin, &active, work.group, &work_slug).await,
            work.group,
            instance,
        )
        .await;
    }
    assert_eq!(
        ack(send(&http, &origin, &active).await, &active).await,
        original_receipt,
        "attachment preserves the original Admin operation receipt"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_log WHERE action='space.group_attached' AND resource_id=$1"
        )
        .bind(work.group)
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    let work_repository: Uuid =
        sqlx::query_scalar("SELECT repository_id FROM projects WHERE id=$1")
            .bind(work.project)
            .fetch_one(pool)
            .await
            .unwrap();
    catalog_projection(
        &http,
        &origin,
        &profile,
        &original,
        (work.group, work_repository, active.space.clone(), "active"),
    )
    .await;
    let role_write = sqlx::query("UPDATE git_groups SET name='Unauthorized rename' WHERE id=$1")
        .bind(work.group)
        .execute(pool)
        .await
        .unwrap_err();
    assert_eq!(
        role_write.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );

    // Hold the same lease used by native Git until the archive waiter is visible.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
        .bind(work.group.to_string())
        .execute(&mut *writer)
        .await
        .unwrap();
    let archive = next(&active, DesiredSpaceState::Archived);
    let started = archive.clone();
    let delayed_http = http.clone();
    let delayed_origin = origin.clone();
    let delayed = tokio::spawn(async move { send(&delayed_http, &delayed_origin, &started).await });
    tokio::time::timeout(std::time::Duration::from_secs(2),async{loop{
        let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT pg_advisory_xact_lock(hashtextextended%')").fetch_one(pool).await.unwrap();
        if waiting{break;}assert!(!delayed.is_finished());tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }}).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM forge_space_catalog WHERE group_id=$1")
            .bind(work.group)
            .fetch_one(pool)
            .await
            .unwrap(),
        "active"
    );
    writer.rollback().await.unwrap();
    let pending = ack(delayed.await.unwrap(), &archive).await;
    assert!(
        !pending.drained,
        "running attempt requires its accepted receipt"
    );
    assert!(
        !ack(send(&http, &origin, &archive).await, &archive)
            .await
            .drained
    );
    catalog_projection(
        &http,
        &origin,
        &profile,
        &original,
        (
            work.group,
            work_repository,
            active.space.clone(),
            "archiving",
        ),
    )
    .await;
    let restore = next(&archive, DesiredSpaceState::Active);
    assert_eq!(
        send(&http, &origin, &restore).await.status(),
        reqwest::StatusCode::CONFLICT,
        "cannot skip an unconfirmed archive"
    );
    let denied = sqlx::query(
        "INSERT INTO pipelines(id,project_id,git_ref,status) VALUES($1,$2,'main','queued')",
    )
    .bind(Uuid::new_v4())
    .bind(work.project)
    .execute(pool)
    .await
    .unwrap_err();
    assert_eq!(
        denied.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
    let complete = app
        .clone()
        .oneshot(group_drain::completion(&work, credential))
        .await
        .unwrap();
    assert_eq!(
        complete.status(),
        axum::http::StatusCode::OK,
        "terminal/control receipt remains reachable while archiving"
    );
    let finished = ack(send(&http, &origin, &archive).await, &archive).await;
    assert!(finished.drained);
    let status: String =
        sqlx::query_scalar("SELECT state FROM forge_space_catalog WHERE group_id=$1")
            .bind(work.group)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(status, "archived");
    assert_eq!(
        ack(send(&http, &origin, &archive).await, &archive).await,
        finished
    );
    let restored = ack(send(&http, &origin, &restore).await, &restore).await;
    assert!(restored.drained);
    sqlx::query(
        "INSERT INTO pipelines(id,project_id,git_ref,status) VALUES($1,$2,'main','queued')",
    )
    .bind(Uuid::new_v4())
    .bind(work.project)
    .execute(pool)
    .await
    .unwrap();
    let mut rename = next(&restore, DesiredSpaceState::Active);
    rename.metadata.name = "Имя общего пространства".into();
    ack(send(&http, &origin, &rename).await, &rename).await;
    let name: String = sqlx::query_scalar("SELECT name FROM git_groups WHERE id=$1")
        .bind(work.group)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(name, rename.metadata.name);
    assert_eq!(
        users + 1, // The retained PR fixture adds its author explicitly.
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users")
            .fetch_one(pool)
            .await
            .unwrap(),
        "owner service account never JITs a human profile"
    );
    // Readback is the current persisted receipt. GET never guesses drain from a timer.
    let get = http
        .get(format!(
            "{origin}/api/v2/spaces/{registry}/{}/owner-state",
            active.space.space_id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(ack(get, &rename).await.operation_id, rename.operation_id);
    // Expiry while waiting for the native-Git barrier rolls back every metadata effect.
    let before_name = rename.metadata.name.clone();
    let mut expired_rename = next(&rename, DesiredSpaceState::Active);
    expired_rename.metadata.name = "Must roll back".into();
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
        .bind(work.group.to_string())
        .execute(&mut *writer)
        .await
        .unwrap();
    // Leave room for the SDK's conservative whole-second expiry and admission IO.
    profile.write().unwrap().expires_in = 3;
    let delayed_http = http.clone();
    let delayed_origin = origin.clone();
    let delayed =
        tokio::spawn(async move { send(&delayed_http, &delayed_origin, &expired_rename).await });
    tokio::time::timeout(std::time::Duration::from_secs(2),async{loop{
        let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT pg_advisory_xact_lock(hashtextextended%')").fetch_one(pool).await.unwrap();
        if waiting{break;}assert!(!delayed.is_finished());tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }}).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(3200)).await;
    writer.rollback().await.unwrap();
    assert_eq!(
        delayed.await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT name FROM git_groups WHERE id=$1")
            .bind(work.group)
            .fetch_one(pool)
            .await
            .unwrap(),
        before_name
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT revision FROM forge_space_catalog WHERE group_id=$1")
            .bind(work.group)
            .fetch_one(pool)
            .await
            .unwrap(),
        rename.revision
    );
    profile.write().unwrap().expires_in = 300;
    let doc: serde_json::Value = http
        .get(format!("{origin}/api/v1/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let owner_path = &doc["paths"]["/api/v2/spaces/{registry}/{space}/owner-state"];
    assert_eq!(
        owner_path["put"]["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/SpaceOwnerCommandV2"
    );
    for schema in [
        "SpaceOwnerCommandV2",
        "SpaceOwnerReadbackV2",
        "SpaceRef",
        "SpaceMetadata",
    ] {
        assert!(
            doc["components"]["schemas"][schema].is_object(),
            "missing schema {schema}"
        );
    }
    let mut operations = std::collections::HashSet::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in ["get", "post", "put", "patch", "delete", "head", "options"] {
            if let Some(op) = item.get(method) {
                assert!(
                    cicd_app::route_access(&method.to_ascii_uppercase(), path).is_some(),
                    "missing route policy {method} {path}"
                );
                assert!(
                    operations.insert(op["operationId"].as_str().unwrap().to_owned()),
                    "duplicate operation ID"
                );
            }
        }
    }
    for method in ["GET", "PUT"] {
        let path = format!(
            "/api/v2/spaces/{registry}/{}/owner-state",
            active.space.space_id
        );
        assert_eq!(
            cicd_app::route_access(method, &path),
            Some(cicd_app::RouteAccess::NamespaceOwner)
        );
        assert!(!cicd_app::allows(cicd_app::Role::Admin, method, &path));
    }
    unsafe {
        std::env::set_var("CICD_NAMESPACE__INSTANCE_ID", Uuid::new_v4().to_string());
    }
    let wrong_instance = http
        .get(format!(
            "{origin}/api/v2/spaces/{registry}/{}/owner-state",
            active.space.space_id
        ))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(
        wrong_instance.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        "a different configured participant must not acknowledge old receipts"
    );
    unsafe {
        std::env::set_var("CICD_NAMESPACE__INSTANCE_ID", instance.to_string());
    }
    cicd::migrations().await.unwrap().run(pool).await.unwrap();
    server.abort();
    let _ = server.await;
    *profile.write().unwrap() = original;
    unsafe {
        std::env::remove_var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID");
        std::env::remove_var("CICD_NAMESPACE__INSTANCE_ID");
        std::env::remove_var("CICD_NAMESPACE__OWNER_SUBJECTS");
        std::env::remove_var("CICD_NAMESPACE__READER_SUBJECTS");
        if let Some(previous) = previous_origin {
            std::env::set_var("CICD_NAMESPACE__PUBLIC_GIT_ORIGIN", previous);
        } else {
            std::env::remove_var("CICD_NAMESPACE__PUBLIC_GIT_ORIGIN");
        }
    }
}
