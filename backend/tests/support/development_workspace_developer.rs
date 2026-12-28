//! Real public HTTP, Central PAT verification, PostgreSQL and workspace worker.
use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use std::sync::{Arc, RwLock};

const TOKEN: &str = "pdlc_pat_workspace_developer_fixture";
const DEVOPS_TOKEN: &str = "pdlc_pat_workspace_devops_fixture";
const REVIEWER_TOKEN: &str = "pdlc_pat_workspace_reviewer_fixture";
const SOURCE_READER: &str = "pdlc_pat_workspace_source_reader_fixture";
const PROVISIONER: &str = "pdlc_pat_workspace_provisioner_fixture";
const PROJECT_OWNER: &str = "pdlc_pat_workspace_project_owner_fixture";
const OWNER_READER: &str = "workspace-current-owner-reader-fixture";
const OTHER_HUMAN: &str = "pdlc_pat_workspace_other_human_fixture";
const CHILD: &str = "FORGE_WORKSPACE_DEVELOPER_TEST";
const SELECTOR: &str =
    "developer::configured_developer_is_fenced_by_assignment_and_keeps_humans_separate";

#[path = "development_workspace_developer_checks.rs"]
mod checks;

#[derive(Clone)]
struct Owner {
    context: serde_json::Value,
    subject: Uuid,
    devops_subject: Uuid,
    reviewer_subject: Uuid,
    source_reader: Uuid,
    repository: Uuid,
    planned_repository: Uuid,
    collision_repository: Uuid,
    project_owner: Uuid,
    other_human: Uuid,
    revoked: bool,
    persistent: bool,
    revoke_merge_assignment: bool,
}

fn current_application_access(subject: Uuid, role: &str, headers: &HeaderMap) -> Value {
    let now = time::OffsetDateTime::now_utc();
    json!({"schema_version":1,"issuer":format!("http://{}",headers["host"].to_str().unwrap()),
        "subject":subject,"role":role,"applications":["ci-cd"],"revision":1,"enforced":true,
        "observed_at":now.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"expires_at":(now+time::Duration::seconds(30)).format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")})
}

#[tokio::test]
async fn configured_developer_is_fenced_by_assignment_and_keeps_humans_separate() {
    if let Ok(raw) = std::env::var(CHILD) {
        child(serde_json::from_str(&raw).unwrap()).await;
        return;
    }
    let f = Fixture::new().await;
    let workspace = store::workspace(&f.pool, f.workspace).await.unwrap();
    let registry = Uuid::new_v4();
    let namespace = Uuid::new_v4();
    let subject = Uuid::new_v4();
    let forge_instance = Uuid::new_v4();
    let source_reader = Uuid::new_v4();
    let planned_repository = Uuid::new_v4();
    let collision_repository = Uuid::new_v4();
    let task = Uuid::new_v4();
    let namespace = json!({"registry_instance_id":registry,"namespace_id":namespace});
    let group = Uuid::new_v4();
    sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,$2,'Workspace Developer fixture')")
        .bind(group)
        .bind(format!("workspace-{}", group.simple()))
        .execute(&f.pool)
        .await
        .unwrap();
    let space_operation = Uuid::new_v4();
    let space_command = json!({"schema_version":2,"space":{"registry_instance_id":registry,"space_id":namespace["namespace_id"]},
        "participant_instance_id":forge_instance,"operation_id":space_operation,"revision":1,"desired_state":"active",
        "metadata":{"slug":"workspace-developer","name":"Workspace Developer fixture","description":"","responsible_subject":source_reader}});
    sqlx::query("INSERT INTO forge_space_catalog(registry_instance_id,space_id,group_id,revision,state,operation_id,command) VALUES($1,$2,$3,1,'active',$4,$5)")
        .bind(registry).bind(namespace["namespace_id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .bind(group).bind(space_operation).bind(space_command).execute(&f.pool).await.unwrap();
    sqlx::query(
        "UPDATE repository_catalog SET group_id=$2,ready=true WHERE id=$1 AND group_id IS NULL",
    )
    .bind(workspace.repository_id)
    .bind(group)
    .execute(&f.pool)
    .await
    .unwrap();
    let public_name: String = sqlx::query_scalar(
        "SELECT g.slug||'/'||r.slug FROM repository_catalog r JOIN git_groups g ON g.id=r.group_id WHERE r.id=$1",
    )
    .bind(workspace.repository_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let native = tempfile::tempdir().unwrap();
    let checkout = native.path().join("checkout");
    let git_root = native.path().join("repositories");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&git_root).unwrap();
    for args in [
        vec!["init", "--initial-branch=main"],
        vec!["config", "user.name", "Workspace fixture"],
        vec!["config", "user.email", "fixture@invalid.test"],
    ] {
        git(&checkout, None, &args).await;
    }
    std::fs::write(checkout.join("README.md"), "first\n").unwrap();
    git(&checkout, None, &["add", "README.md"]).await;
    git(&checkout, None, &["commit", "-m", "base"]).await;
    let base = git(&checkout, None, &["rev-parse", "HEAD"]).await;
    let storage: String =
        sqlx::query_scalar("SELECT storage_name FROM repository_catalog WHERE id=$1")
            .bind(workspace.repository_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let bare = git_root.join(format!("{storage}.git"));
    git(
        &checkout,
        None,
        &["clone", "--bare", ".", bare.to_str().unwrap()],
    )
    .await;
    std::fs::write(checkout.join("README.md"), "candidate\n").unwrap();
    git(&checkout, None, &["commit", "-am", "candidate"]).await;
    let source = json!({"contract_version":1,"tracker_instance_id":workspace.tracker_instance_id,"development_workspace_id":workspace.id,
        "project_id":workspace.tracker_project_id,"task_id":task,"root_task_id":task,
        "confirmation_id":Uuid::new_v4(),"requirement_revision":1,"content_hash":"a".repeat(64),
        "routing_snapshot_id":Uuid::new_v4(),"namespace":namespace,
        "forge_instance_id":forge_instance,
        "repository_id":workspace.repository_id,"base_ref":"refs/heads/main",
        "candidate_ref":format!("refs/heads/sdlc/{task}"),
        "source_revision":1,"policy_hash":"c".repeat(64),"source_hash":"d".repeat(64),
        "owner_subject":Uuid::new_v4(),"created_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")});
    let owner = Arc::new(RwLock::new(Owner {
        subject,
        devops_subject: Uuid::new_v4(),
        reviewer_subject: Uuid::new_v4(),
        source_reader,
        repository: workspace.repository_id,
        planned_repository,
        collision_repository,
        project_owner: Uuid::new_v4(),
        other_human: Uuid::new_v4(),
        revoked: false,
        persistent: true,
        revoke_merge_assignment: false,
        context: json!({
        "relation":{
            "space":{"registry_instance_id":registry,"space_id":namespace["namespace_id"]},
            "project":{"tracker_instance_id":workspace.tracker_instance_id,"project_id":workspace.tracker_project_id},
            "task":{"tracker_instance_id":workspace.tracker_instance_id,"task_id":task},
            "task_key":"DEV-1","links_revision":1,"lifecycle_revision":1,"archived":false},
        "execution":{"interaction_protocol":"configured-cli-v1","root_task_id":task,
            "stage":"Development","workspace_role":"developer","status":"InProgress",
            "workspace_preparation_commit":null,"requirement_revision":1,"source_binding":source,
            "repository_ids":[workspace.repository_id],
            "assignment":{"assignment_id":Uuid::new_v4(),"execution_id":Uuid::new_v4(),
                "agent_id":Uuid::new_v4(),"version":1,"machine_subject":subject}}}),
    }));
    let router=Router::new()
        .route("/oidc/jwks",get(||async{Json(json!({"keys":[]}))}))
        .route("/auth/tokens/introspect",get(|State(owner):State<Arc<RwLock<Owner>>>, headers:HeaderMap|async move {
            let owner=owner.read().unwrap().clone();
            let (subject,role,email,reader)=match headers["authorization"].to_str().unwrap() {
                value if value==format!("Bearer {SOURCE_READER}") || value==format!("Bearer {PROVISIONER}")=>(owner.source_reader,"service_account","reader@fixture.invalid",true),
                value if value==format!("Bearer {TOKEN}")=>(owner.subject,"service_account","developer@fixture.invalid",false),
                value if value==format!("Bearer {DEVOPS_TOKEN}")=>(owner.devops_subject,"service_account","devops@fixture.invalid",false),
                value if value==format!("Bearer {REVIEWER_TOKEN}")=>(owner.reviewer_subject,"service_account","reviewer@fixture.invalid",false),
                value if value==format!("Bearer {PROJECT_OWNER}")=>(owner.project_owner,"admin","owner@fixture.invalid",false),
                value if value==format!("Bearer {OTHER_HUMAN}")=>(owner.other_human,"user","human@fixture.invalid",false),
                value if value.starts_with("Bearer forge_sat_") =>
                    return (StatusCode::UNAUTHORIZED, Json(json!({}))),
                _=>panic!("unexpected fixture bearer"),
            };
            if owner.revoked {return (StatusCode::UNAUTHORIZED,Json(json!({})));}
            let kind = if reader { "service" } else if role == "service_account" { "agent" } else { "human" };
            let mut profile=json!({"sub":subject,"subject_kind":kind,
                "scopes":if reader && headers["authorization"] != format!("Bearer {PROVISIONER}"){vec!["ci-cd:read"]}else{vec!["ci-cd:read","ci-cd:write"]},
                "observed_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"expires_at":if role != "service_account" || reader || !owner.persistent {
                    json!((time::OffsetDateTime::now_utc()+time::Duration::seconds(300)).format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"))
                } else {Value::Null}});
            if kind != "service" {
                profile["email"] = json!(email);
                profile["subject_role"] = json!(role);
            }
            if kind == "human" {
                profile["application_access"]=current_application_access(subject,role,&headers);
            }
            (StatusCode::OK,Json(profile))
        }))
        // The asynchronous human reconcile reads current Auth authority, never
        // the deliberately unprivileged JIT users.role projection.
        .route("/auth/access/decisions",post(|State(owner):State<Arc<RwLock<Owner>>>,headers:HeaderMap,Json(request):Json<Value>|async move {
            assert_eq!(headers["authorization"],format!("Bearer {OWNER_READER}"));
            assert_eq!(request["schema_version"],1);
            let owner=owner.read().unwrap();
            let decisions=request["subjects"].as_array().unwrap().iter().map(|subject| {
                let role=if *subject==json!(owner.project_owner) {"admin"}
                    else {assert_eq!(*subject,json!(owner.other_human));"user"};
                current_application_access(subject.as_str().unwrap().parse().unwrap(),role,&headers)
            }).collect::<Vec<_>>();
            Json(json!({"schema_version":1,"decisions":decisions}))
        }))
        .route("/auth/directory",get(|State(owner):State<Arc<RwLock<Owner>>>,headers:HeaderMap|async move {
            assert_eq!(headers["authorization"],format!("Bearer {PROJECT_OWNER}"));
            let owner=owner.read().unwrap();
            // Auth's real directory contract contains humans only, with no role field.
            Json(json!([
                {"status":"active","id":owner.project_owner,"email":"owner@fixture.invalid","username":"owner","display_name":"Owner"},
                {"status":"active","id":owner.other_human,"email":"human@fixture.invalid","username":"human","display_name":"Human"}
            ]))
        }))
        .route("/api/v2/project-contexts/readback",post(|State(owner): State<Arc<RwLock<Owner>>>, headers: HeaderMap, Json(query): Json<Value>| async move {
            assert_eq!(headers["authorization"],"Bearer workspace-reader-fixture");
            let owner = owner.read().unwrap();
            let mut relation = owner.context["relation"].clone();
            assert_eq!(query["space"], relation["space"]);
            if query["selector"]["kind"] == "project" {
                assert_eq!(query["selector"], json!({"kind":"project","project":relation["project"]}));
                relation["task"] = Value::Null;
                relation["task_key"] = Value::Null;
            } else {
                assert!(query["selector"] == json!({"kind":"task","task":relation["task"]}) ||
                    query["selector"] == json!({"kind":"task_key","tracker_instance_id":relation["task"]["tracker_instance_id"],
                        "task_key":relation["task_key"]}));
            }
            let now=time::OffsetDateTime::now_utc().unix_timestamp();
            relation["validity"] = json!({"observed_at":now,"valid_until":now+60});
            Json(relation)
        }))
        .route("/api/v2/project-contexts/execution",post(|State(owner):State<Arc<RwLock<Owner>>>, headers:HeaderMap, Json(query):Json<Value>|async move {
            assert_eq!(headers["authorization"],"Bearer workspace-reader-fixture");
            let mut context=owner.read().unwrap().context.clone();
            assert_eq!(query,json!({"space":context["relation"]["space"],
                "project":context["relation"]["project"],"task":context["relation"]["task"]}));
            let now=time::OffsetDateTime::now_utc().unix_timestamp();
            context["relation"]["validity"] = json!({"observed_at":now,"valid_until":now+60});
            if owner.read().unwrap().revoke_merge_assignment {
                context["execution"]["assignment"]["version"]=json!(2);
            }
            Json(context)
        }))
        .route("/api/v2/project-repositories/readback",post(|State(owner):State<Arc<RwLock<Owner>>>,headers:HeaderMap,Json(query):Json<Value>|async move {
            assert_eq!(headers["authorization"],"Bearer workspace-reader-fixture");
            let owner=owner.read().unwrap();
            let context=&owner.context;
            assert_eq!(query,json!({"project":context["relation"]["project"],"space":context["relation"]["space"],
                "forge_instance_id":context["execution"]["source_binding"]["forge_instance_id"]}));
            if context["relation"]["archived"] == true { return (StatusCode::CONFLICT,Json(json!({}))); }
            (StatusCode::OK, Json(json!({"project":query["project"],"space":query["space"],"forge_instance_id":query["forge_instance_id"],
                "repository_ids":context["execution"]["repository_ids"]})))
        }))
        .route("/api/v2/project-repositories/planned-source",post(|State(owner):State<Arc<RwLock<Owner>>>,headers:HeaderMap,Json(query):Json<Value>|async move {
            assert_eq!(headers["authorization"],"Bearer workspace-reader-fixture");
            let owner=owner.read().unwrap();
            let context=&owner.context;
            let (repository,slug)=if query["repository_id"]==json!(owner.planned_repository) {(owner.planned_repository,"planned-component")}
                else if query["repository_id"]==json!(owner.collision_repository) {(owner.collision_repository,"occupied-component")}
                else {return (StatusCode::FORBIDDEN,Json(json!({})));};
            if query!=json!({"project":context["relation"]["project"],"space":context["relation"]["space"],
                "parent_task_id":context["relation"]["task"]["task_id"],"forge_instance_id":context["execution"]["source_binding"]["forge_instance_id"],
                "repository_id":repository}) {return (StatusCode::FORBIDDEN,Json(json!({})));}
            (StatusCode::OK,Json(json!({"query":query,"slug":slug,"plan_revision":1,"approval_revision":2,"approval_key":"approved",
                "approved_by":owner.project_owner,"anchor_workspace_id":context["execution"]["source_binding"]["development_workspace_id"],"workspace_id":repository,"children":[Uuid::from_u128(1)]})))
        }))
        .route("/fixture/repositories",post(|State(owner):State<Arc<RwLock<Owner>>>,Json(ids):Json<Vec<Uuid>>|async move {
            owner.write().unwrap().context["execution"]["repository_ids"]=json!(ids);
            StatusCode::NO_CONTENT
        }))
        .route("/fixture",post(|State(owner):State<Arc<RwLock<Owner>>>,Json(mode):Json<String>|async move {
            let mut owner=owner.write().unwrap();
            match mode.as_str() {
                "foreign_repository"=>owner.context["execution"]["source_binding"]["repository_id"]=json!(Uuid::new_v4()),
                "restore_repository"=>{ let repository=owner.repository; owner.context["execution"]["source_binding"]["repository_id"]=json!(repository); },
                "stale"=>owner.context["execution"]["assignment"]["version"]=json!(2),
                "restore"=>owner.context["execution"]["assignment"]["version"]=json!(1),
                "archive_project"=>owner.context["relation"]["archived"]=json!(true),
                "restore_project"=>owner.context["relation"]["archived"]=json!(false),
                "deployment_ready"=>{
                    owner.context["execution"]["stage"]=json!("Deployment");
                    owner.context["execution"]["workspace_role"]=json!("devops");
                    owner.context["execution"]["status"]=json!("Ready");
                    let subject=owner.devops_subject;
                    owner.context["execution"]["assignment"]["machine_subject"]=json!(subject);
                    owner.context["execution"]["assignment"]["assignment_id"]=json!(Uuid::new_v4());
                    owner.context["execution"]["assignment"]["execution_id"]=json!(Uuid::new_v4());
                },
                "deployment_running"=>owner.context["execution"]["status"]=json!("InProgress"),
                "revoke_before_merge_publication"=>owner.revoke_merge_assignment=true,
                "restore_merge_assignment"=>owner.revoke_merge_assignment=false,
                "revoked"=>owner.revoked=true,
                "dated"=>owner.persistent=false,
                "persistent"=>owner.persistent=true,
                _=>panic!("unknown fixture mode"),
            }
            StatusCode::NO_CONTENT
        })).route("/fixture/tested-candidate",post(|State(owner):State<Arc<RwLock<Owner>>>,Json(pulls):Json<Value>|async move {
            owner.write().unwrap().context["execution"]["tested_pull_requests"]=pulls;
            StatusCode::NO_CONTENT
        })).with_state(owner.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut reader = tempfile::NamedTempFile::new().unwrap();
    use std::io::Write;
    reader.write_all(b"workspace-reader-fixture").unwrap();
    let data = json!({"database":f.database,"workspace":f.workspace,"other_workspace":f.other_workspace,"project":f.project,"subject":subject,"reviewer_subject":owner.read().unwrap().reviewer_subject,"devops_subject":owner.read().unwrap().devops_subject,"task":task,"origin":origin,
        "git_root":git_root,"checkout":checkout,"repository":public_name,
        "registry":registry,"namespace":namespace["namespace_id"],"repository_id":workspace.repository_id,"planned_repository":planned_repository,"collision_repository":collision_repository,"forge_instance":forge_instance,
        "tracker_instance_id":workspace.tracker_instance_id,"tracker_project_id":workspace.tracker_project_id,"base_commit":base});
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(90),
        tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", SELECTOR, "--nocapture"])
            .env(CHILD, data.to_string())
            .env("CICD_AUTH__CENTRAL_JWKS_URI", format!("{origin}/oidc/jwks"))
            .env("CICD_AUTH__CENTRAL_ISSUER", &origin)
            .env_remove("CICD_DEFAULT_AGENT_SUBJECTS_JSON")
            .env("CICD_AUTH__CENTRAL_APPLICATION_ACCESS_REQUIRED", "true")
            .env(
                "CICD_AUTH__CENTRAL_APPLICATION_ACCESS_READER_TOKEN",
                OWNER_READER,
            )
            .env("CICD_NAMESPACE__TRACKER_URL", &origin)
            .env(
                "CICD_NAMESPACE__TRACKER_INSTANCE_ID",
                workspace.tracker_instance_id.to_string(),
            )
            .env("CICD_NAMESPACE__REGISTRY_INSTANCE_ID", registry.to_string())
            .env("CICD_NAMESPACE__TRACKER_TOKEN_FILE", reader.path())
            .env("CICD_NAMESPACE__READER_SUBJECTS", source_reader.to_string())
            .env(
                "CICD_NAMESPACE__PLANNED_SOURCE_SUBJECTS",
                source_reader.to_string(),
            )
            .env("CICD_NAMESPACE__INSTANCE_ID", forge_instance.to_string())
            .env(
                "CICD_SECRETS_KEY",
                "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            )
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .kill_on_drop(true)
            .output(),
    )
    .await;
    server.abort();
    let _ = server.await;
    f.close().await;
    let output = output
        .expect("isolated Developer HTTP case timed out")
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let marker = "FORGE_DEVELOPER_PUBLICATION_CHECK=verified";
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| line == marker),
        "isolated Developer case did not confirm publication coverage"
    );
    let child_stderr = String::from_utf8_lossy(&output.stderr);
    let publication_readback = child_stderr
        .lines()
        .find(|line| line.starts_with("FORGE_PUBLICATION_REUSE_METRICS "))
        .expect("isolated Developer case did not report publication readback metrics");
    eprintln!("{publication_readback}");
    let base_marker = "FORGE_BASE_NATIVE_DELIVERY=verified";
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| line == base_marker),
        "isolated DevOps case did not confirm Base-native delivery coverage"
    );
    let adoption_marker = "FORGE_PROFILE_ADOPTION=verified";
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| line == adoption_marker),
        "isolated case did not confirm profile adoption coverage"
    );
    eprintln!("{marker}");
    eprintln!("{base_marker}");
    eprintln!("{adoption_marker}");
    let planned_marker = "FORGE_PLANNED_SOURCE_PROVISION=verified";
    assert!(child_stderr.lines().any(|line| line == planned_marker), "registered source provisioning was not exercised");
    eprintln!("{planned_marker}");
    let enrollment_marker = "FORGE_DEFAULT_AGENT_ENROLLMENT=verified";
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| line == enrollment_marker)
    );
    eprintln!("{enrollment_marker}");
}

async fn child(data: serde_json::Value) {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::ERROR)
        .with_test_writer()
        .try_init();
    let id = |key: &str| data[key].as_str().unwrap().parse::<Uuid>().unwrap();
    let workspace = id("workspace");
    let project = id("project");
    let task = id("task");
    let subject = id("subject");
    let options = PgConnectOptions::from_str(&std::env::var("CICD_TEST_DATABASE_URL").unwrap())
        .unwrap()
        .database(data["database"].as_str().unwrap());
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
        .unwrap();
    let catalog = tempfile::tempdir().unwrap();
    checks::publish(&pool, catalog.path(), workspace, true).await;
    let mut config = cicd::config::RuntimeConfig::from_env_source(
        |key| match key {
            "CICD_NAMESPACE__REGISTRY_INSTANCE_ID"
            | "CICD_NAMESPACE__TRACKER_INSTANCE_ID"
            | "CICD_NAMESPACE__TRACKER_URL"
            | "CICD_NAMESPACE__TRACKER_TOKEN_FILE" => std::env::var(key).ok(),
            _ => None,
        },
        false,
    )
    .unwrap()
    .with_auth_secret(Some("workspace-developer-fixture-only".into()));
    let artifacts = tempfile::tempdir().unwrap();
    config.artifacts.root = artifacts.path().into();
    config.secrets.key = Some([7; 32]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.http.bind = listener.local_addr().unwrap().to_string();
    // This isolated child owns the Git HTTP server and its public origin.
    unsafe {
        std::env::set_var(
            "CICD_NAMESPACE__PUBLIC_GIT_ORIGIN",
            format!("http://{}", config.http.bind),
        );
    }
    config.git.root = data["git_root"].as_str().unwrap().into();
    config.git.internal_token = Some("workspace-fixture-internal".into());
    config.runner.registration_token = Some("workspace-runner-fixture".into());
    let git_url = format!(
        "http://{}/git/{}.git",
        config.http.bind,
        data["repository"].as_str().unwrap()
    );
    config.development_workspaces.catalog_root = Some(catalog.path().into());
    let app = cicd::api::app_with_git_and_config(
        Some(pool.clone()),
        config.git.to_git_config(),
        None,
        config.clone(),
    )
    .unwrap();
    let served = app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let path = format!("/api/v1/development-workspaces/{workspace}");
    let (status, principal) = http(
        &app,
        "GET",
        "/api/v1/auth/principal",
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{principal}");
    assert_eq!(principal["principal_type"], "service_account");
    assert!(principal["project_id"].is_null());
    // An ordinary machine profile grants nothing without explicit membership.
    assert_eq!(
        http(&app, "GET", &path, Some(TOKEN), json!(null)).await.0,
        StatusCode::FORBIDDEN
    );
    let actor: Uuid =
        sqlx::query_scalar("SELECT id FROM users WHERE central_sub=$1 AND role='service_account'")
            .bind(subject.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(principal["sub"], actor.to_string());
    let memberships = format!("/api/v1/projects/{project}/memberships");
    let grant = json!({"user_id":actor,"role":"developer"});
    assert_eq!(
        http(&app, "POST", &memberships, Some(TOKEN), grant.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, users) = http(
        &app,
        "GET",
        "/api/v1/users",
        Some(PROJECT_OWNER),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{users}");
    assert!(
        users
            .as_array()
            .unwrap()
            .iter()
            .all(|user| user["id"] != actor.to_string())
    );
    let (status, human) = http(
        &app,
        "GET",
        "/api/v1/auth/principal",
        Some(OTHER_HUMAN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{human}");
    assert_eq!(
        http(
            &app,
            "POST",
            &memberships,
            Some(PROJECT_OWNER),
            json!({"user_id":human["sub"],"role":"developer"})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http(
            &app,
            "DELETE",
            &format!("{memberships}/{}", human["sub"].as_str().unwrap()),
            Some(PROJECT_OWNER),
            json!(null)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE users SET enabled=false WHERE id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        http(
            &app,
            "POST",
            &memberships,
            Some(PROJECT_OWNER),
            grant.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE users SET enabled=true WHERE id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    // Membership and its audit must either both commit or both roll back.
    sqlx::raw_sql("CREATE FUNCTION reject_membership_fixture_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.action='project_membership.upserted' THEN RAISE EXCEPTION 'fixture audit failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_membership_fixture_audit BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION reject_membership_fixture_audit();")
        .execute(&pool).await.unwrap();
    assert_eq!(
        http(
            &app,
            "POST",
            &memberships,
            Some(PROJECT_OWNER),
            grant.clone()
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM project_memberships WHERE project_id=$1 AND user_id=$2",
    )
    .bind(project)
    .bind(actor)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
    sqlx::raw_sql("DROP TRIGGER reject_membership_fixture_audit ON audit_log; DROP FUNCTION reject_membership_fixture_audit();")
        .execute(&pool).await.unwrap();
    let (status, membership) = http(&app, "POST", &memberships, Some(PROJECT_OWNER), grant).await;
    assert_eq!(status, StatusCode::OK, "{membership}");
    assert_eq!(membership["user_id"], actor.to_string());
    let (status, members) = http(&app, "GET", &memberships, Some(PROJECT_OWNER), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{members}");
    assert!(
        members
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["user_id"] == actor.to_string() && member["role"] == "developer")
    );
    let (status, owner) = http(
        &app,
        "GET",
        "/api/v1/auth/principal",
        Some(PROJECT_OWNER),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT role FROM users WHERE id=$1")
            .bind(owner["sub"].as_str().unwrap().parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
        "developer",
        "current Auth admin must not promote the local profile"
    );
    let audit_actor: String = sqlx::query_scalar(
        "SELECT actor FROM audit_log WHERE resource_id=$1 AND action='project_membership.upserted'",
    )
    .bind(project)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        audit_actor,
        format!("{}:{actor}:developer", owner["sub"].as_str().unwrap())
    );
    let machine_role: String = sqlx::query_scalar("SELECT role FROM users WHERE id=$1")
        .bind(actor)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(machine_role, "service_account");
    let (status, card) = http(&app, "GET", &path, Some(TOKEN), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "persistent root ingress: {card}");
    let client = reqwest::Client::new();
    let control = format!("{}/fixture", data["origin"].as_str().unwrap());
    // Same real bridge, router and DB principal: a dated root still works;
    // switching back to explicit null must preserve current project rights.
    for mode in ["dated", "persistent"] {
        client
            .post(&control)
            .json(mode)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let (status, principal) = http(
            &app,
            "GET",
            "/api/v1/auth/principal",
            Some(TOKEN),
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{mode}: {principal}");
        assert_eq!(principal["sub"], actor.to_string());
        assert_eq!(principal["principal_type"], "service_account");
        let (status, current) = http(&app, "GET", &path, Some(TOKEN), json!(null)).await;
        assert_eq!(status, StatusCode::OK, "{mode}: {current}");
        assert_eq!(current, card);
    }
    let mut observation = reqwest::Url::parse(&format!(
        "http://fixture/api/v1/namespace-repositories/{}/source",
        id("repository_id")
    ))
    .unwrap();
    observation
        .query_pairs_mut()
        .append_pair("registry_instance_id", data["registry"].as_str().unwrap())
        .append_pair("namespace_id", data["namespace"].as_str().unwrap())
        .append_pair("base_ref", "refs/heads/main")
        .append_pair("development_workspace_id", &workspace.to_string())
        .append_pair(
            "tracker_instance_id",
            data["tracker_instance_id"].as_str().unwrap(),
        )
        .append_pair("project_id", data["tracker_project_id"].as_str().unwrap());
    let endpoint = format!("{}?{}", observation.path(), observation.query().unwrap());
    let (status, proof) = http(&app, "GET", &endpoint, Some(SOURCE_READER), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{proof}");
    assert_eq!(proof["development_workspace_id"], workspace.to_string());
    for (mode, expected) in [
        ("archive_project", StatusCode::CONFLICT),
        ("restore_project", StatusCode::OK),
    ] {
        client
            .post(&control)
            .json(mode)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(
            http(&app, "GET", &endpoint, Some(SOURCE_READER), json!(null))
                .await
                .0,
            expected
        );
    }
    assert_eq!(
        http(
            &app,
            "GET",
            &endpoint.replace(&workspace.to_string(), &Uuid::new_v4().to_string()),
            Some(SOURCE_READER),
            json!(null)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http(&app, "GET", &endpoint, Some(TOKEN), json!(null))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for action in [
        "start",
        "stop",
        "observe",
        "recover_session",
        "reconcile",
        "build",
    ] {
        assert_eq!(
            card["actions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["action"] == action)
                .unwrap()["allowed"],
            false
        );
    }
    assert_eq!(
        http(
            &app,
            "GET",
            &format!("/api/v1/projects/{}/development-workspaces", Uuid::new_v4()),
            Some(TOKEN),
            json!(null)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for command in [
        json!({"action":"start"}),
        json!({"action":"stop"}),
        json!({"action":"build","source_commit":"a".repeat(40)}),
        json!({"action":"recover_session","session_id":Uuid::new_v4()}),
    ] {
        assert_eq!(
            http(
                &app,
                "POST",
                &format!("{path}/operations"),
                Some(TOKEN),
                json!({"operation_id":Uuid::new_v4(),"expected_version":1,"command":command})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    for denied in [
        format!("/api/v1/projects/{project}/development-workspaces"),
        format!("/api/v1/projects/{project}/pipelines"),
    ] {
        assert_eq!(
            http(&app, "POST", &denied, Some(TOKEN), json!({})).await.0,
            StatusCode::FORBIDDEN
        );
    }
    checks::publish(&pool, catalog.path(), workspace, false).await;
    let unsupported = Uuid::new_v4();
    let (status, denied) = http(
        &app, "POST", &format!("{path}/operations"), Some(TOKEN),
        json!({"operation_id":unsupported,"expected_version":1,"command":{"action":"begin_session","task":task.to_string()}}),
    ).await;
    assert_eq!(status, StatusCode::CONFLICT, "{denied}");
    assert!(
        denied
            .to_string()
            .contains("workspace_required_developer_checks_missing"),
        "{denied}"
    );
    assert!(store::session(&pool, workspace).await.unwrap().is_none());
    let recorded: i64 =
        sqlx::query_scalar("SELECT count(*) FROM development_workspace_operations WHERE id=$1")
            .bind(unsupported)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded, 0);
    checks::publish(&pool, catalog.path(), workspace, true).await;
    let begin = Uuid::new_v4();
    assert_eq!(http(&app,"POST",&format!("/api/v1/development-workspaces/{}/operations",id("other_workspace")),Some(TOKEN),json!({"operation_id":Uuid::new_v4(),"expected_version":1,"command":{"action":"begin_session","task":task.to_string()}})).await.0,StatusCode::FORBIDDEN);
    let request = json!({"operation_id":begin,"expected_version":1,"command":{"action":"begin_session","task":task.to_string()}});
    let (status, result) = http(
        &app,
        "POST",
        &format!("{path}/operations"),
        Some(TOKEN),
        request.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(!result.to_string().contains(TOKEN));
    assert!(!result.to_string().contains("sealed"));
    checks::publish(&pool, catalog.path(), workspace, false).await;
    let (status, replay) = http(
        &app,
        "POST",
        &format!("{path}/operations"),
        Some(TOKEN),
        request.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay, result);
    checks::publish(&pool, catalog.path(), workspace, true).await;
    let plan: serde_json::Value = sqlx::query_scalar(
        "SELECT execution_plan FROM development_workspace_operations WHERE id=$1",
    )
    .bind(begin)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(plan["developerAuthority"]["sealed"].is_string());
    assert!(!plan.to_string().contains(TOKEN));
    let (neighbor, neighbor_recipes) =
        checks::register_and_adopt_neighbor_recipe(&app, &pool, catalog.path(), workspace).await;
    let worker = tokio::spawn(cicd::development_workspaces::worker::supervisor(
        pool.clone(),
        config.clone(),
    ));
    let wait = |operation| {
        let pool = pool.clone();
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                loop {
                    let operation = store::operation(&pool, workspace, operation).await.unwrap();
                    if matches!(operation.state.as_str(), "succeeded" | "failed" | "unknown") {
                        return operation;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    let accepted = wait(begin).await;
    assert_eq!(accepted.state, "succeeded", "{:?}", accepted.result);
    let check_policy = accepted.result.as_ref().unwrap()["developerCheckPolicy"].clone();
    assert_eq!(
        check_policy,
        json!({"profile_hash":store::workspace(&pool, workspace).await.unwrap().profile_hash,
               "recipes":["unit"]})
    );
    let session = store::session(&pool, workspace).await.unwrap().unwrap();
    assert_eq!(session.id, begin);
    assert_eq!(session.owner_subject, subject);
    assert_eq!(session.task_id, task);
    assert_eq!(
        session.machine_assignment.as_ref().unwrap()["machine_subject"],
        subject.to_string()
    );
    assert!(
        sqlx::query(
            "UPDATE development_workspace_sessions SET machine_assignment='{}' WHERE id=$1"
        )
        .bind(begin)
        .execute(&pool)
        .await
        .is_err()
    );
    let checkout = std::path::Path::new(data["checkout"].as_str().unwrap());
    git(checkout, None, &["remote", "add", "origin", &git_url]).await;
    let candidate = format!("refs/heads/sdlc/{task}");
    let unprepared = git_output(
        checkout,
        Some(workspace),
        &["push", "origin", &format!("HEAD:{candidate}")],
    )
    .await;
    assert!(
        !unprepared.status.success(),
        "unprepared workspace allowed a push"
    );
    // Existing prepared checkout is fixture input. The actual prepare/runner
    // contract is exercised below; Git authority uses its observed base.
    let sources = json!([{"key":"source","repository_id":id("repository_id"),
        "commit":data["base_commit"]}]);
    let mut prepared = pool.begin().await.unwrap();
    sqlx::query("UPDATE development_workspaces SET sources=$2,preparation='prepared' WHERE id=$1")
        .bind(workspace)
        .bind(&sources)
        .execute(&mut *prepared)
        .await
        .unwrap();
    sqlx::query("UPDATE development_workspace_sessions SET sources=$2 WHERE id=$1")
        .bind(begin)
        .bind(&sources)
        .execute(&mut *prepared)
        .await
        .unwrap();
    prepared.commit().await.unwrap();
    git(
        checkout,
        Some(workspace),
        &["push", "origin", &format!("HEAD:{candidate}")],
    )
    .await;
    let remote = git(
        checkout,
        Some(workspace),
        &["ls-remote", "origin", &candidate],
    )
    .await;
    assert!(remote.starts_with(&git(checkout, None, &["rev-parse", "HEAD"]).await));
    let denied = git_output(
        checkout,
        Some(workspace),
        &["push", "origin", "HEAD:refs/heads/foreign"],
    )
    .await;
    assert!(!denied.status.success(), "foreign branch was accepted");
    let auxiliary = Uuid::new_v4();
    let storage = format!("workspace-infra-{}", auxiliary.simple());
    let (group, group_slug): (Uuid, String) = sqlx::query_as(
        "SELECT g.id,g.slug FROM git_groups g JOIN repository_catalog r ON r.group_id=g.id WHERE r.id=$1",
    )
    .bind(id("repository_id"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
        .bind(auxiliary)
        .bind(&storage)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE repository_catalog SET group_id=$2,slug='infra',ready=true WHERE id=$1")
        .bind(auxiliary)
        .bind(group)
        .execute(&pool)
        .await
        .unwrap();
    let alias = format!("{group_slug}/infra");
    let bare =
        std::path::Path::new(data["git_root"].as_str().unwrap()).join(format!("{storage}.git"));
    git(
        checkout,
        None,
        &["clone", "--bare", ".", bare.to_str().unwrap()],
    )
    .await;
    let auxiliary_commit = data["base_commit"].as_str().unwrap();
    git(
        checkout,
        None,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "HEAD",
            auxiliary_commit,
        ],
    )
    .await;
    let auxiliary_url = git_url.replace(
        &format!("/git/{}.git", data["repository"].as_str().unwrap()),
        &format!("/git/{alias}.git"),
    );
    let (status, unlinked_profiles) = http(
        &app,
        "GET",
        &format!("/api/v1/projects/{project}/development-workspace-profiles"),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{unlinked_profiles}");
    assert!(
        unlinked_profiles["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|profile| profile["repositories"]
                .as_array()
                .unwrap()
                .iter()
                .all(|source| source["repository_id"] != auxiliary.to_string()))
    );
    assert_eq!(
        http(
            &app,
            "GET",
            &format!("/api/v1/catalog/repositories/{auxiliary}"),
            Some(TOKEN),
            json!(null)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert!(
        !git_output(
            checkout,
            Some(workspace),
            &["ls-remote", &auxiliary_url, "HEAD"]
        )
        .await
        .status
        .success(),
        "workspace read an unlinked repository in the same Space"
    );
    let repository_control = format!("{}/fixture/repositories", data["origin"].as_str().unwrap());
    client
        .post(&repository_control)
        .json(&[id("repository_id"), auxiliary])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let (status, profiles) = http(
        &app,
        "GET",
        &format!("/api/v1/projects/{project}/development-workspace-profiles"),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profiles}");
    let target = store::workspace(&pool, workspace)
        .await
        .unwrap()
        .catalog_target_id;
    let selected = profiles["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|profile| profile["id"] == target.to_string())
        .unwrap();
    let sources = selected["repositories"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert!(
        sources
            .iter()
            .any(|source| source["repository_id"] == data["repository_id"]
                && source["key"] == "source"
                && source["checkout_path"] == "source")
    );
    let binding = sources
        .iter()
        .find(|source| source["repository_id"] == auxiliary.to_string())
        .unwrap();
    assert_eq!(
        binding["checkout_path"],
        format!("repositories/{group_slug}/infra")
    );
    assert_eq!(binding["clone_url"], auxiliary_url);
    let auxiliary_head = git(
        checkout,
        Some(workspace),
        &["ls-remote", &auxiliary_url, "HEAD"],
    )
    .await;
    assert_eq!(auxiliary_head, format!("{auxiliary_commit}\tHEAD"));
    let push_primary = ["push", "origin", &format!("HEAD:{candidate}")];
    // A newly available repository does not invalidate an already prepared source.
    assert!(
        git_output(checkout, Some(workspace), &push_primary)
            .await
            .status
            .success()
    );
    let push = git_output(
        checkout,
        Some(workspace),
        &["push", &auxiliary_url, &format!("HEAD:{candidate}")],
    )
    .await;
    assert!(
        !push.status.success(),
        "workspace credentials allowed a push to an unprepared source"
    );
    assert!(
        git(
            checkout,
            Some(workspace),
            &["ls-remote", &auxiliary_url, &candidate]
        )
        .await
        .is_empty()
    );
    checks::exercise(
        &app,
        &pool,
        workspace,
        &data,
        binding,
        auxiliary_commit,
        None,
    )
    .await;
    let pipeline_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipelines WHERE project_id=$1")
            .bind(project)
            .fetch_one(&pool)
            .await
            .unwrap();
    git(checkout, Some(workspace), &push_primary).await;
    let head = git(checkout, None, &["rev-parse", "HEAD"]).await;
    let remote = git(
        checkout,
        Some(workspace),
        &["ls-remote", "origin", &candidate],
    )
    .await;
    assert!(remote.starts_with(&head));
    let denied = git_output(
        checkout,
        Some(workspace),
        &["push", "origin", "HEAD:refs/heads/foreign"],
    )
    .await;
    assert!(!denied.status.success(), "foreign branch was accepted");
    let pulls = format!("/api/v1/catalog/repositories/{}/pulls", id("repository_id"));
    let (status, pull) = http(
        &app,
        "POST",
        &pulls,
        Some(TOKEN),
        json!({"title":"Developer fixture","source_branch":candidate,"target_branch":"main",
               "primary_task":{"tracker_instance_id":id("tracker_instance_id"),"task_id":task}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pull}");
    assert_eq!(
        pull["primary_tracker_instance_id"],
        data["tracker_instance_id"]
    );
    assert_eq!(pull["primary_task_id"], task.to_string());
    assert_eq!(pull["repository_id"], data["repository_id"]);
    let (status, readback) = http(
        &app,
        "GET",
        &format!("{pulls}/{}", pull["number"]),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{readback}");
    assert_eq!(readback, pull);
    let pipelines: i64 = sqlx::query_scalar("SELECT count(*) FROM pipelines WHERE project_id=$1")
        .bind(project)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        pipelines, pipeline_count,
        "Developer Git must not invoke ordinary delivery"
    );
    let foreign_group = Uuid::new_v4();
    let foreign_repo = Uuid::new_v4();
    let foreign_storage = format!("workspace-foreign-{}", foreign_repo.simple());
    let foreign_slug = format!("foreign-{}", foreign_group.simple());
    sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,$2,'Foreign workspace fixture')")
        .bind(foreign_group)
        .bind(&foreign_slug)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO repositories(id,name) VALUES($1,$2)")
        .bind(foreign_repo)
        .bind(&foreign_storage)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE repository_catalog SET group_id=$2,slug='infra',ready=true WHERE id=$1")
        .bind(foreign_repo)
        .bind(foreign_group)
        .execute(&pool)
        .await
        .unwrap();
    let foreign_alias = format!("{foreign_slug}/infra");
    let foreign_path = bare.with_file_name(format!("{foreign_storage}.git"));
    git(
        checkout,
        None,
        &[
            "clone",
            "--bare",
            bare.to_str().unwrap(),
            foreign_path.to_str().unwrap(),
        ],
    )
    .await;
    let foreign_url = auxiliary_url.replace(&alias, &foreign_alias);
    let foreign = git_output(
        checkout,
        Some(workspace),
        &["ls-remote", &foreign_url, "HEAD"],
    )
    .await;
    assert!(
        !foreign.status.success(),
        "workspace credentials read a repository from another group"
    );
    checks::exercise(&app, &pool, workspace, &data, binding, &head, Some("unit")).await;
    let (status, metadata) = http(
        &app,
        "GET",
        &format!("/api/v1/catalog/repositories/{auxiliary}"),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{metadata}");
    assert_eq!(metadata["id"], auxiliary.to_string());
    let (status, environments) = http(
        &app,
        "GET",
        &format!("/api/v1/projects/{project}/environments"),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{environments}");
    assert!(
        environments["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["project_id"] == project.to_string())
    );
    assert_eq!(
        http(
            &app,
            "GET",
            &format!("/api/v1/projects/{}/environments", Uuid::new_v4()),
            Some(TOKEN),
            json!(null),
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http(
            &app,
            "GET",
            &format!("/api/v1/catalog/repositories/{foreign_repo}"),
            Some(TOKEN),
            json!(null),
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let auxiliary_checkout = checkout.with_file_name("second-repository");
    git(
        checkout,
        None,
        &[
            "clone",
            bare.to_str().unwrap(),
            auxiliary_checkout.to_str().unwrap(),
        ],
    )
    .await;
    std::fs::write(
        auxiliary_checkout.join("change.md"),
        "Second repository change\n",
    )
    .unwrap();
    git(&auxiliary_checkout, None, &["add", "change.md"]).await;
    git(
        &auxiliary_checkout,
        None,
        &[
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "user.name=Fixture",
            "commit",
            "-m",
            "Change the second repository",
        ],
    )
    .await;
    let push_args = ["push", auxiliary_url.as_str(), &format!("HEAD:{candidate}")];
    git(&auxiliary_checkout, Some(workspace), &push_args).await;
    client.post(&repository_control).json(&[id("repository_id")]).send().await.unwrap().error_for_status().unwrap();
    assert!(!git_output(&auxiliary_checkout,Some(workspace),&push_args).await.status.success(),
        "removed project repository remained writable");
    assert!(!git_output(checkout,Some(workspace),&["ls-remote",&auxiliary_url,"HEAD"]).await.status.success(),
        "removed project repository remained readable");
    assert_eq!(http(&app,"GET",&format!("/api/v1/catalog/repositories/{auxiliary}"),Some(TOKEN),json!(null)).await.0,StatusCode::FORBIDDEN);
    client.post(&repository_control).json(&[id("repository_id"),auxiliary]).send().await.unwrap().error_for_status().unwrap();
    let (status, second_pull) = http(
        &app,
        "POST",
        &format!("/api/v1/catalog/repositories/{auxiliary}/pulls"),
        Some(TOKEN),
        json!({"title":"Second repository","source_branch":candidate,"target_branch":"main",
        "primary_task":{"tracker_instance_id":id("tracker_instance_id"),"task_id":task}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second_pull}");
    let task_pulls = format!(
        "/api/v1/task-pulls?tracker_instance_id={}&task_id={task}",
        id("tracker_instance_id"),
    );
    let (status, task_catalog) = http(&app, "GET", &task_pulls, Some(TOKEN), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{task_catalog}");
    assert_eq!(task_catalog["total"], 2);
    let listed = task_catalog["items"].as_array().unwrap();
    assert!(listed.iter().any(|item| item["id"] == pull["id"]));
    assert!(listed.iter().any(|item| item["id"] == second_pull["id"]));
    assert_eq!(
        http(&app, "GET", &task_pulls, Some(REVIEWER_TOKEN), json!(null))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    checks::exercise_publication(&app, &pool, workspace, &data, catalog.path()).await;
    let version: i64 = sqlx::query_scalar("SELECT version FROM development_workspaces WHERE id=$1")
        .bind(workspace)
        .fetch_one(&pool)
        .await
        .unwrap();
    client
        .post(&control)
        .json("stale")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let denied = git_output(
        checkout,
        Some(workspace),
        &["ls-remote", "origin", &candidate],
    )
    .await;
    assert!(
        !denied.status.success(),
        "stale assignment kept native Git access"
    );
    // A stale assignment may release only its own original workspace session.
    // Native Git access above stays denied; a foreign session remains forbidden.
    let foreign_end = json!({
        "operation_id": Uuid::new_v4(),
        "expected_version": version,
        "command": {"action":"end_session", "session_id":Uuid::new_v4()}
    });
    assert_eq!(
        http(
            &app,
            "POST",
            &format!("{path}/operations"),
            Some(TOKEN),
            foreign_end
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert!(store::session(&pool, workspace).await.unwrap().is_some());
    let end = Uuid::new_v4();
    let end_request = json!({"operation_id":end,"expected_version":version,"command":{"action":"end_session","session_id":begin}});
    let (status, ended) = http(
        &app,
        "POST",
        &format!("{path}/operations"),
        Some(TOKEN),
        end_request.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ended}");
    assert_eq!(wait(end).await.state, "succeeded");
    // A lost response can read the original receipt even after its assignment ends.
    let (status, replay) = http(
        &app,
        "POST",
        &format!("{path}/operations"),
        Some(TOKEN),
        request.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["id"], begin.to_string());
    assert_eq!(replay["result"]["developerCheckPolicy"], check_policy);
    let mut conflict = request;
    conflict["command"]["task"] = json!(Uuid::new_v4());
    assert_eq!(
        http(
            &app,
            "POST",
            &format!("{path}/operations"),
            Some(TOKEN),
            conflict
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    worker.abort();
    let _ = worker.await;
    let worker = tokio::spawn(cicd::development_workspaces::worker::supervisor(
        pool.clone(),
        config,
    ));
    assert_eq!(
        http(
            &app,
            "GET",
            &format!("{path}/operations/{begin}"),
            Some(TOKEN),
            json!(null)
        )
        .await
        .1["state"],
        "succeeded"
    );
    let (status, result) = http(
        &app,
        "POST",
        &format!("{path}/operations"),
        Some(TOKEN),
        end_request,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(wait(end).await.state, "succeeded");
    assert!(store::session(&pool, workspace).await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM development_workspace_sessions WHERE workspace_id=$1"
        )
        .bind(workspace)
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
    // Release was verified while the original assignment was stale. Reset only
    // the fake Tracker before the next independent profile-adoption scenario.
    client
        .post(&control)
        .json("restore")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    checks::exercise_profile_adoption(
        &app,
        &pool,
        workspace,
        &data,
        catalog.path(),
        begin,
        binding,
    )
    .await;
    assert_eq!(
        store::workspace(&pool, neighbor)
            .await
            .unwrap()
            .recipes_hash
            .as_deref(),
        Some(neighbor_recipes.as_str())
    );
    checks::exercise_devops(
        &app,
        &pool,
        workspace,
        &data,
        catalog.path(),
        artifacts.path(),
        begin,
    )
    .await;
    exercise_automatic_memberships(&app, &pool, &data, &pull, catalog.path()).await;
    let (status, task_catalog) =
        http(&app, "GET", &task_pulls, Some(REVIEWER_TOKEN), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{task_catalog}");
    assert_eq!(task_catalog["total"], 2);

    let primary_storage: String =
        sqlx::query_scalar("SELECT storage_name FROM repository_catalog WHERE id=$1")
            .bind(id("repository_id"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let primary_bare = bare.with_file_name(format!("{primary_storage}.git"));
    let before = git(&primary_bare, None, &["rev-parse", "refs/heads/main"]).await;
    let tested_head = git(&primary_bare, None, &["rev-parse", &candidate]).await;
    let second_head = git(&bare, None, &["rev-parse", &candidate]).await;
    let accepted_pulls = json!([
        {"repository_id":pull["repository_id"],"pull_request_id":pull["id"],"head_sha":tested_head},
        {"repository_id":second_pull["repository_id"],"pull_request_id":second_pull["id"],"head_sha":second_head},
    ]);
    client
        .post(format!("{control}/tested-candidate"))
        .json(&accepted_pulls)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for mode in ["restore", "revoke_before_merge_publication"] {
        client
            .post(&control)
            .json(mode)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let action = format!("{pulls}/{}/action", pull["number"]);
    let pull_id: Uuid = pull["id"].as_str().unwrap().parse().unwrap();
    let attempts = || {
        sqlx::query_as::<_, (String, String)>(
            "SELECT state,merge_oid FROM pull_request_merge_attempts WHERE pull_request_id=$1 ORDER BY created_at",
        )
        .bind(pull_id)
    };
    let (status, denied) = http(
        &app,
        "POST",
        &action,
        Some(DEVOPS_TOKEN),
        json!({"action":"merge"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(
        git(&primary_bare, None, &["rev-parse", "refs/heads/main"]).await,
        before
    );
    let rejected = attempts().fetch_all(&pool).await.unwrap();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].0, "rejected");

    client
        .post(&control)
        .json("restore_merge_assignment")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let (status, merged) = http(
        &app,
        "POST",
        &action,
        Some(DEVOPS_TOKEN),
        json!({"action":"merge"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged["status"], "merged");
    assert_eq!(
        git(&primary_bare, None, &["rev-parse", "refs/heads/main"]).await,
        merged["merge_commit_sha"].as_str().unwrap()
    );
    let (status, replay) = http(
        &app,
        "POST",
        &action,
        Some(DEVOPS_TOKEN),
        json!({"action":"merge"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay, merged);
    let settled = attempts().fetch_all(&pool).await.unwrap();
    assert_eq!(settled.len(), 2);
    assert_eq!(settled[0], rejected[0]);
    assert_eq!(settled[1].0, "confirmed");
    assert_eq!(settled[1].1, merged["merge_commit_sha"].as_str().unwrap());

    let second_action = format!(
        "/api/v1/catalog/repositories/{auxiliary}/pulls/{}/action",
        second_pull["number"]
    );
    let second_before = git(&bare, None, &["rev-parse", "refs/heads/main"]).await;
    let mut wrong_pull = accepted_pulls.clone();
    wrong_pull[1]["pull_request_id"] = json!(Uuid::new_v4());
    client
        .post(format!("{control}/tested-candidate"))
        .json(&wrong_pull)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        http(
            &app,
            "POST",
            &second_action,
            Some(DEVOPS_TOKEN),
            json!({"action":"merge"})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        git(&bare, None, &["rev-parse", "refs/heads/main"]).await,
        second_before
    );
    client
        .post(format!("{control}/tested-candidate"))
        .json(&accepted_pulls)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let (status, second_merged) = http(
        &app,
        "POST",
        &second_action,
        Some(DEVOPS_TOKEN),
        json!({"action":"merge"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second_merged}");
    assert_eq!(second_merged["status"], "merged");
    assert_eq!(attempts().fetch_all(&pool).await.unwrap(), settled);

    assert_eq!(
        http(
            &app,
            "DELETE",
            &format!("{memberships}/{actor}"),
            Some(TOKEN),
            json!(null)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, removed) = http(
        &app,
        "DELETE",
        &format!("{memberships}/{actor}"),
        Some(PROJECT_OWNER),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(
        http(&app, "GET", &path, Some(TOKEN), json!(null)).await.0,
        StatusCode::FORBIDDEN
    );
    client
        .post(&control)
        .json("revoked")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        http(
            &app,
            "GET",
            "/api/v1/auth/principal",
            Some(TOKEN),
            json!(null),
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED,
        "explicit revocation rejects the same persistent root before handler dispatch",
    );
    assert!(
        http(&app, "GET", &path, Some(TOKEN), json!(null))
            .await
            .0
            .is_client_error()
    );
    worker.abort();
    let _ = worker.await;
    server.abort();
    let _ = server.await;
    pool.close().await;
}

async fn exercise_automatic_memberships(app: &Router, pool: &PgPool, data: &Value, pull: &Value, catalog: &std::path::Path) {
    let id = |key: &str| data[key].as_str().unwrap().parse::<Uuid>().unwrap();
    let project = id("project");
    let repository = id("repository_id");
    let mut actors = Vec::new();
    for (token, subject, role) in [
        (TOKEN, id("subject"), "developer"),
        (DEVOPS_TOKEN, id("devops_subject"), "devops"),
        (REVIEWER_TOKEN, id("reviewer_subject"), "reviewer"),
    ] {
        let (status, principal) = http(
            app,
            "GET",
            "/api/v1/auth/principal",
            Some(token),
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{principal}");
        assert_eq!(
            principal["service_account"]["name"],
            format!("central:{subject}")
        );
        actors.push((
            principal["sub"].as_str().unwrap().parse::<Uuid>().unwrap(),
            subject,
            role,
        ));
    }
    let projection: std::collections::BTreeMap<_, _> = actors
        .iter()
        .map(|(_, subject, role)| (subject.to_string(), *role))
        .collect();
    let raw = serde_json::to_string(&projection).unwrap();
    unsafe {
        std::env::set_var("CICD_DEFAULT_AGENT_SUBJECTS_JSON", &raw);
    }
    let connect = format!("/api/v1/catalog/repositories/{repository}/delivery-configs/{project}");
    let (status, reply) = http(app, "PUT", &connect, Some(PROJECT_OWNER), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({"repository_id": repository, "project_id": project})
    );
    let snapshot = || {
        sqlx::query_as::<_, (Uuid, String, time::OffsetDateTime, time::OffsetDateTime)>(
        "SELECT user_id,role,created_at,updated_at FROM project_memberships WHERE project_id=$1 ORDER BY user_id").bind(project)
    };
    let before = snapshot().fetch_all(pool).await.unwrap();
    for (actor, _, role) in &actors {
        let expected = if *role == "reviewer" {
            "viewer"
        } else {
            "developer"
        };
        assert!(
            before
                .iter()
                .any(|row| row.0 == *actor && row.1 == expected)
        );
    }
    let (status, replay) = http(app, "PUT", &connect, Some(PROJECT_OWNER), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay, reply);
    assert_eq!(
        snapshot().fetch_all(pool).await.unwrap(),
        before,
        "same binding must not rewrite memberships"
    );
    assert_eq!(
        http(app, "PUT", &connect, Some(OTHER_HUMAN), json!(null))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http(app, "PUT", &connect, Some(TOKEN), json!(null)).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE users SET enabled=false WHERE id=$1")
        .bind(actors[2].0)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        http(app, "PUT", &connect, Some(PROJECT_OWNER), json!(null))
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    sqlx::query("UPDATE users SET enabled=true WHERE id=$1")
        .bind(actors[2].0)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(snapshot().fetch_all(pool).await.unwrap(), before);

    // A projected subject must already exist through its own current Central PAT.
    let unknown = std::collections::BTreeMap::from([(Uuid::new_v4().to_string(), "reviewer")]);
    unsafe {
        std::env::set_var(
            "CICD_DEFAULT_AGENT_SUBJECTS_JSON",
            serde_json::to_string(&unknown).unwrap(),
        );
    }
    let operation = Uuid::new_v4();
    let create = format!("/api/v1/catalog/repositories/{repository}/delivery-configs");
    let input = json!({"operation_id":operation,"name":"Automatic current professions","default_branch":"main"});
    assert_eq!(
        http(app, "POST", &create, Some(PROJECT_OWNER), input.clone())
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM delivery_configuration_operations WHERE operation_id=$1"
        )
        .bind(operation)
        .fetch_one(pool)
        .await
        .unwrap(),
        0,
        "unconfirmed principal must roll back creation"
    );
    unsafe {
        std::env::set_var("CICD_DEFAULT_AGENT_SUBJECTS_JSON", &raw);
    }
    let (group, command): (Uuid, Value) = sqlx::query_as("SELECT c.group_id,c.command FROM forge_space_catalog c JOIN repository_catalog r ON r.group_id=c.group_id WHERE r.id=$1")
        .bind(repository).fetch_one(pool).await.unwrap();
    // Foreign custody must be internally consistent too; never corrupt the
    // original namespace projection to arrange an HTTP authorization negative.
    let foreign_group = Uuid::new_v4();
    let foreign_namespace = Uuid::new_v4();
    let foreign_repository = Uuid::new_v4();
    let foreign_space_operation = Uuid::new_v4();
    let mut foreign = command.clone();
    foreign["space"]["space_id"] = json!(foreign_namespace);
    foreign["operation_id"] = json!(foreign_space_operation);
    sqlx::query("INSERT INTO git_groups(id,slug,name) VALUES($1,$2,'Foreign enrollment fixture')")
        .bind(foreign_group)
        .bind(format!("foreign-{}", foreign_group.simple()))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO forge_space_catalog(registry_instance_id,space_id,group_id,revision,state,operation_id,command)
                 VALUES($1,$2,$3,$4,'active',$5,$6)")
        .bind(id("registry")).bind(foreign_namespace).bind(foreign_group)
        .bind(foreign["revision"].as_i64().unwrap()).bind(foreign_space_operation)
        .bind(&foreign).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO repositories(id,name,visibility) VALUES($1,$2,'private')")
        .bind(foreign_repository)
        .bind(format!("foreign-{}", foreign_repository.simple()))
        .execute(pool)
        .await
        .unwrap();
    // repositories already projects an unbound hosted catalog row.
    // Bind that exact new projection, as the normal catalog owner does.
    let bound = sqlx::query("UPDATE repository_catalog SET group_id=$2,slug='foreign',kind='external',storage_name=NULL,external_url='https://example.invalid/foreign.git',ready=true WHERE id=$1 AND group_id IS NULL AND kind='hosted' AND storage_name=(SELECT name FROM repositories WHERE id=$1)")
        .bind(foreign_repository).bind(foreign_group).execute(pool).await.unwrap();
    assert_eq!(
        bound.rows_affected(),
        1,
        "only the fresh unbound repository projection may be bound"
    );
    let foreign_operation = Uuid::new_v4();
    let mut foreign_input = input.clone();
    foreign_input["operation_id"] = json!(foreign_operation);
    let foreign_create =
        format!("/api/v1/catalog/repositories/{foreign_repository}/delivery-configs");
    // Ordinary users cannot create configurations in a neighboring space.
    assert_eq!(
        http(
            app,
            "POST",
            &foreign_create,
            Some(OTHER_HUMAN),
            foreign_input.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM delivery_configuration_operations WHERE operation_id=$1"
        )
        .bind(foreign_operation)
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects WHERE repository_id=$1")
            .bind(foreign_repository)
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    // Current administrators may configure any active space. A retired Tracker
    // project projection must not impose an additional enrollment restriction.
    let (status, created) = http(
        app,
        "POST",
        &foreign_create,
        Some(PROJECT_OWNER),
        foreign_input,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let neighboring_configuration: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    for (actor, _, profession) in &actors {
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT role FROM project_memberships WHERE project_id=$1 AND user_id=$2"
            )
            .bind(neighboring_configuration)
            .bind(actor)
            .fetch_one(pool)
            .await
            .unwrap(),
            if *profession == "reviewer" {
                "viewer"
            } else {
                "developer"
            }
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, Value>("SELECT command FROM forge_space_catalog WHERE group_id=$1")
            .bind(group)
            .fetch_one(pool)
            .await
            .unwrap(),
        command
    );
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT repository_id FROM projects WHERE id=$1")
            .bind(project)
            .fetch_one(pool)
            .await
            .unwrap(),
        repository
    );
    assert_eq!(snapshot().fetch_all(pool).await.unwrap(), before);
    assert_eq!(
        http(
            app,
            "PUT",
            &format!(
                "/api/v1/catalog/repositories/{repository}/delivery-configs/{}",
                Uuid::new_v4()
            ),
            Some(PROJECT_OWNER),
            json!(null)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    let pulls = format!("/api/v1/catalog/repositories/{repository}/pulls");
    let review = format!("{pulls}/{}/review-context", pull["number"]);
    let (status, context) = http(app, "GET", &review, Some(REVIEWER_TOKEN), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{context}");
    let comment = json!({"operation_id":Uuid::new_v4(),"base_sha":context["base_sha"],
        "head_sha":context["head_sha"],"body":"Current reviewer metadata","severity":"note","anchor":null});
    let comments = format!("{pulls}/{}/comments", pull["number"]);
    let (status, saved) = http(
        app,
        "POST",
        &comments,
        Some(REVIEWER_TOKEN),
        comment.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        http(app, "POST", &comments, Some(REVIEWER_TOKEN), comment)
            .await
            .1,
        saved
    );
    assert_eq!(
        http(app, "POST", &comments, Some(SOURCE_READER), json!({}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http(app, "POST", &pulls, Some(REVIEWER_TOKEN), json!({}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    // Existing stronger owner grants are preserved, never replaced by catalog minima.
    let reviewer = actors[2].0;
    let memberships = format!("/api/v1/projects/{project}/memberships");
    assert_eq!(
        http(
            app,
            "POST",
            &memberships,
            Some(PROJECT_OWNER),
            json!({"user_id":reviewer,"role":"maintainer"})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        http(app, "PUT", &connect, Some(PROJECT_OWNER), json!(null))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT role FROM project_memberships WHERE project_id=$1 AND user_id=$2"
        )
        .bind(project)
        .bind(reviewer)
        .fetch_one(pool)
        .await
        .unwrap(),
        "maintainer"
    );
    let (status, created) = http(app, "POST", &create, Some(PROJECT_OWNER), input.clone()).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(
        http(app, "POST", &create, Some(PROJECT_OWNER), input)
            .await
            .1,
        created
    );
    let configuration: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM project_memberships WHERE project_id=$1 AND user_id=ANY($2)"
        )
        .bind(configuration)
        .bind(actors.iter().map(|row| row.0).collect::<Vec<_>>())
        .fetch_one(pool)
        .await
        .unwrap(),
        3
    );
    exercise_planned_source(app, pool, data, catalog).await;
    unsafe {
        std::env::remove_var("CICD_DEFAULT_AGENT_SUBJECTS_JSON");
    }
    eprintln!("FORGE_DEFAULT_AGENT_ENROLLMENT=verified");
}

async fn git_output(
    directory: &std::path::Path,
    workspace: Option<Uuid>,
    args: &[&str],
) -> std::process::Output {
    let mut command = tokio::process::Command::new("git");
    command
        .arg("-C")
        .arg(directory)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("CICD_API_TOKEN", TOKEN)
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "credential.helper")
        .env(
            "GIT_CONFIG_VALUE_0",
            "!f() { test \"$1\" = get || exit 0; printf 'password=%s\\n' \"$CICD_API_TOKEN\"; }; f",
        )
        .env("GIT_CONFIG_KEY_1", "http.followRedirects")
        .env("GIT_CONFIG_VALUE_1", "false")
        .kill_on_drop(true);
    if let Some(workspace) = workspace {
        command
            .arg("-c")
            .arg(format!("credential.username=workspace-{workspace}"));
    }
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        command.args(args).output(),
    )
    .await
    .unwrap()
    .unwrap()
}
async fn git(directory: &std::path::Path, workspace: Option<Uuid>, args: &[&str]) -> String {
    let output = git_output(directory, workspace, args).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

async fn exercise_planned_source(app: &Router, pool: &PgPool, data: &Value, catalog: &std::path::Path) {
    let id = |key: &str| data[key].as_str().unwrap().parse::<Uuid>().unwrap();
    let repository = id("planned_repository");
    let project = id("project");
    let environments:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM environments WHERE project_id=$1 AND purpose='stand' AND kubernetes_target IS NOT NULL")
        .bind(project).fetch_all(pool).await.unwrap();
    assert!(!environments.is_empty());
    let capabilities = json!({"executorKinds":["shell","kubernetes"],"jobKinds":["helm-deploy-v1","image-publish-v1"],
        "imagePublishRegistryPrefix":"registry.example.test","helmTargets":environments,"pipelineVariables":true,
        "allowedImages":[format!("fixture/tools@sha256:{}","a".repeat(64))]});
    let (status,runner)=http(app,"POST","/api/v1/runner/register",None,json!({"protocolVersion":1,"registrationToken":"workspace-runner-fixture","name":"planned-source-runner","capabilities":capabilities})).await;
    assert_eq!(status, StatusCode::CREATED, "{runner}");
    let runner_id = runner["runnerId"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    crate::runner_dispatch_grant::grant(
        pool,
        runner_id,
        project,
        true,
        &["registry.example.test/team/application"],
        &environments,
    )
    .await;
    let (status, unrelated)=http(app,"POST","/api/v1/runner/register",None,json!({"protocolVersion":1,"registrationToken":"workspace-runner-fixture","name":"unrelated-publication-runner","capabilities":{"executorKinds":["shell"],"pipelineVariables":true}})).await;
    assert_eq!(status,StatusCode::CREATED);
    let unrelated_id=unrelated["runnerId"].as_str().unwrap().parse::<Uuid>().unwrap();
    crate::runner_dispatch_grant::grant(pool,unrelated_id,project,false,&["registry.example.test/other/application"],&[]).await;
    let query = json!({"project":{"tracker_instance_id":id("tracker_instance_id"),"project_id":id("tracker_project_id")},
        "space":{"registry_instance_id":id("registry"),"space_id":id("namespace")},"parent_task_id":id("task"),"forge_instance_id":id("forge_instance"),"repository_id":repository});
    let path = "/api/v2/project-repositories/planned-source";
    assert_eq!(
        http(app, "POST", path, Some(SOURCE_READER), query.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let mut foreign = query.clone();
    foreign["repository_id"] = json!(Uuid::new_v4());
    assert!(
        http(app, "POST", path, Some(PROVISIONER), foreign)
            .await
            .0
            .is_client_error()
    );
    let other=Uuid::new_v4();
    let group:Uuid=sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE id=$1").bind(id("repository_id")).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO repositories(id,name,visibility) VALUES($1,$2,'private')").bind(other).bind(other.to_string()).execute(pool).await.unwrap();
    sqlx::query("UPDATE repository_catalog SET group_id=$2,slug='occupied-component' WHERE id=$1").bind(other).bind(group).execute(pool).await.unwrap();
    let mut conflicting_query=query.clone();conflicting_query["repository_id"]=json!(id("collision_repository"));
    let (status, conflict)=http(app,"POST",path,Some(PROVISIONER),conflicting_query).await;
    assert_eq!(status,StatusCode::CONFLICT,"{conflict}");
    assert_eq!(conflict["error"]["message"],"repository_name_conflict");
    assert!(sqlx::query_scalar::<_,Uuid>("SELECT id FROM repository_catalog WHERE id=$1").bind(id("collision_repository")).fetch_optional(pool).await.unwrap().is_none());
    // Earlier fixture operations deliberately edited the published recipes. The
    // source operation retains the Git/config effect but must reject this anchor.
    let (status, incomplete)=http(app,"POST",path,Some(PROVISIONER),query.clone()).await;
    assert_eq!(status,StatusCode::CONFLICT,"{incomplete}");
    assert_eq!(incomplete["error"]["message"],"workspace_published_recipes_changed");
    let retained:Uuid=sqlx::query_scalar("SELECT configuration_id FROM delivery_configuration_operations WHERE operation_id=$1").bind(repository).fetch_one(pool).await.unwrap();
    checks::publish(pool,catalog,id("workspace"),true).await;
    let environments:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM environments WHERE project_id=$1 AND purpose='stand' AND kubernetes_target IS NOT NULL").bind(project).fetch_all(pool).await.unwrap();
    sqlx::query("UPDATE external_runner_dispatch_grants SET helm_environments=$3 WHERE runner_id=$1 AND project_id=$2").bind(runner_id).bind(project).bind(&environments).execute(pool).await.unwrap();
    let (status, reply) = http(app, "POST", path, Some(PROVISIONER), query.clone()).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["query"], query);
    assert_eq!(reply["repository"]["ready"], true);
    assert_eq!(reply["source"]["repository_id"], json!(repository));
    assert_eq!(
        reply["source"]["development_workspace_id"],
        json!(repository)
    );
    assert_eq!(reply["source"]["base_ref"], "refs/heads/main");
    let configuration = reply["configuration_id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    assert_eq!(configuration,retained);
    let row = store::workspace(pool, repository).await.unwrap();
    assert_eq!(row.repository_id, repository);
    assert_eq!(row.project_id, configuration);
    assert_eq!(row.profile["recipeSource"], "repository");
    assert_eq!(
        row.profile["imageRepository"],
        format!("registry.example.test/team/application/{repository}")
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM environments WHERE project_id=$1 AND purpose='stand_component'",
    )
    .bind(configuration)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    let components: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM environments WHERE project_id=$1 AND purpose='stand_component'",
    )
    .bind(configuration)
    .fetch_all(pool)
    .await
    .unwrap();
    let grant:(Vec<String>,Vec<Uuid>)=sqlx::query_as("SELECT publish_repositories,helm_environments FROM external_runner_dispatch_grants WHERE runner_id=$1 AND project_id=$2")
        .bind(runner_id).bind(configuration).fetch_one(pool).await.unwrap();
    assert_eq!(
        grant.0,
        vec![format!("registry.example.test/team/application/{repository}")]
    );
    assert_eq!(grant.1, components);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM external_runner_dispatch_grants WHERE runner_id=$1 AND project_id=$2").bind(unrelated_id).bind(configuration).fetch_one(pool).await.unwrap(),0);
    sqlx::query("DELETE FROM external_runner_dispatch_grants WHERE runner_id=$1 AND project_id=$2")
        .bind(runner_id)
        .bind(configuration)
        .execute(pool)
        .await
        .unwrap();
    let (status, replay) = http(app, "POST", path, Some(PROVISIONER), query).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["configuration_id"], reply["configuration_id"]);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM external_runner_dispatch_grants WHERE runner_id=$1 AND project_id=$2").bind(runner_id).bind(configuration).fetch_one(pool).await.unwrap(),0);
    eprintln!("FORGE_PLANNED_SOURCE_PROVISION=verified");
}
