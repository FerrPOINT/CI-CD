//! Published-recipe and runner protocol qualification, not an image execution gate.
use super::*;
use serde_json::Value;

pub(super) async fn publish(pool: &PgPool, root: &std::path::Path, id: Uuid, required: bool) {
    let workspace = store::workspace(pool, id).await.unwrap();
    let mut profile = json!({"apiVersion":"pdlc.dev/workspace/v1",
        "repositories":[{"key":"source","path":"source","sourceSelection":"explicit-commit"}],
        "tools":[], "services":[], "storage":[], "secrets":[], "preparationChecks":["unit"],
        "checks":[{"key":"unit","executor":"forge","requiresRuntime":false,"commands":["test -f README.md"]},
            {"key":"release","executor":"forge-delivery","requiresRuntime":false},
            {"key":"base-release","kind":"delivery","executor":"forge-delivery","requiresRuntime":false},
            {"key":"publish","kind":"build","executor":"forge-build","requiresRuntime":false}]});
    if required {
        profile["requiredDeveloperChecks"] = json!(["unit"]);
    }
    let profile_hash = store::request_hash(&profile).unwrap();
    let environment: Value = sqlx::query_scalar("SELECT jsonb_build_object('adapter','compose','environmentId',id,'projectId',project_id,'url',url) FROM environments WHERE id=$1")
        .bind(workspace.environment_id).fetch_one(pool).await.unwrap();
    let environment_hash = store::request_hash(&environment).unwrap();
    let public = json!({"id":workspace.catalog_target_id,"repository_id":workspace.repository_id,
        "configuration_id":workspace.project_id,"profile_id":workspace.profile_id,
        "environment_id":workspace.environment_id,"environment_hash":environment_hash,
        "name":"Developer fixture","kind":"existing","public_origin":null,
        "profile_hash":profile_hash,"profile":profile,
        "repositories":[{"key":"source","repository_id":workspace.repository_id,"clone_url":"https://fixture.invalid/source.git"}]});
    let directory = root
        .join("targets")
        .join(workspace.catalog_target_id.to_string());
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("public.json"),
        serde_json::to_vec(&public).unwrap(),
    )
    .unwrap();
    let pipeline = json!({"version":1,"jobs":{"unit":{"image":format!("fixture/tools@sha256:{}","a".repeat(64)),"commands":["test -f README.md"]}}});
    let delivery_environment = Uuid::new_v4();
    let target = json!({"schema":"forge/kubernetes-environment/v1","cluster":"fixture","namespace":"product","release":"product","chart":"chart","health_url":"https://product.example.test/health"});
    sqlx::query(
        "INSERT INTO environments(id,project_id,name,kubernetes_target) VALUES($1,$2,$3,$4)",
    )
    .bind(delivery_environment)
    .bind(workspace.project_id)
    .bind(delivery_environment.to_string())
    .bind(&target)
    .execute(pool)
    .await
    .unwrap();
    let delivery = json!({"version":1,"jobs":{"deploy":{"helm_deploy":{"environment_id":delivery_environment,
        "images":{"image":{"job":"publish","artifact":"out/image.json"}},"receipt_artifact":"out/release.json"}}}});
    let publication = json!({"version":1,"jobs":{"publish":{"image_publish":{
        "context":".","dockerfile":"Dockerfile","repository":"registry.example.test/team/application",
        "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"}}}});
    let recipes = json!({"profileHash":profile_hash,"recipes":{"prepare":pipeline,"unit":pipeline,"release":delivery,"publish":publication,"base-release":{"version":1,"base_resource_rollout":base_target()}}});
    std::fs::write(
        directory.join("recipes.json"),
        serde_json::to_vec(&recipes).unwrap(),
    )
    .unwrap();
    sqlx::query("UPDATE development_workspaces SET profile=$2,profile_hash=$3,catalog_hash=$4,environment_hash=$5,recipes_hash=$6 WHERE id=$1")
        .bind(id).bind(profile).bind(profile_hash).bind(store::request_hash(&public).unwrap()).bind(environment_hash)
        .bind(store::request_hash(&recipes).unwrap()).execute(pool).await.unwrap();
    // Previously registered physical ownership is fixture input; adoption itself
    // exercises real public HTTP/SQL and performs no Kubernetes effect.
    let runtime = json!({"id":workspace.target_id,"adapter":"kubernetes","namespace":"fixture",
        "namespaceUid":Uuid::new_v4(),"kubectl":["kubectl"],"services":[],"storage":[],"secrets":[],"inventory":{"images":[]}});
    let instance = root.join("instances").join(workspace.target_id.to_string());
    std::fs::create_dir_all(&instance).unwrap();
    std::fs::write(
        instance.join("runtime.json"),
        serde_json::to_vec(&runtime).unwrap(),
    )
    .unwrap();
    let registered = Uuid::new_v4();
    let request = json!({"action":"register"});
    let observation = json!({"state":"succeeded","operationId":registered,"result":{"observation":{"runtime":"stopped"}}});
    sqlx::query("INSERT INTO development_workspace_operations(id,workspace_id,actor_id,owner_subject,request_hash,request,expected_version,execution_plan,state,result,finished_at) VALUES($1,$2,$3,$3,$4,$5,1,$6,'succeeded',$7,clock_timestamp())")
        .bind(registered).bind(id).bind(workspace.created_by).bind(store::request_hash(&json!({"action":request,"expected_version":1})).unwrap())
        .bind(&request).bind(json!({"runtimeHash":store::request_hash(&runtime).unwrap()})).bind(&observation).execute(pool).await.unwrap();
    sqlx::query("UPDATE development_workspaces SET runtime='stopped',observed_at=clock_timestamp(),observation=$2 WHERE id=$1")
        .bind(id).bind(observation).execute(pool).await.unwrap();
}

pub(super) async fn exercise(
    app: &Router,
    pool: &PgPool,
    workspace: Uuid,
    data: &Value,
    auxiliary: &Value,
    commit: &str,
    recipe: Option<&str>,
) {
    let (status, registered) = http(app,"POST","/api/v1/runner/register",None,
        json!({"protocolVersion":1,"registrationToken":"workspace-runner-fixture","name":format!("workspace-checks-{}",Uuid::new_v4()),"capabilities":{"executorKinds":["shell"],"pipelineVariables":true}})).await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let runner = registered["credential"].as_str().unwrap();
    let project = store::workspace(pool, workspace).await.unwrap().project_id;
    crate::runner_dispatch_grant::grant(
        pool,
        registered["runnerId"].as_str().unwrap().parse().unwrap(),
        project,
        true,
        &[],
        &[],
    )
    .await;
    let (status, response) = http(app,"POST","/api/v1/runner/heartbeat",Some(runner),
        json!({"protocolVersion":1,"status":"online","capacity":{"totalSlots":1,"busySlots":0},"capabilities":{"executorKinds":["shell"],"pipelineVariables":true}})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{response}");
    let current = store::workspace(pool, workspace).await.unwrap();
    let auxiliary_commit = data["base_commit"].as_str().unwrap();
    let incomplete = json!({"action":"prepare","sources":[{"key":"source","repository_id":current.repository_id,"commit":commit}],
        "local":{"machine_id":Uuid::new_v4(),"profile_hash":current.profile_hash,
        "repositories":[{"key":"source","commit":commit,"dirty":false}],"tools":[]}});
    let path = format!("/api/v1/development-workspaces/{workspace}/operations");
    let (status, body) = http(app, "POST", &path, Some(TOKEN),
        json!({"operation_id":Uuid::new_v4(),"expected_version":current.version,"command":incomplete})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        "workspace_source_bindings_mismatch"
    );
    let mut prepare = incomplete;
    prepare["sources"].as_array_mut().unwrap().insert(
        0,
        json!({"key":auxiliary["key"],
        "repository_id":auxiliary["repository_id"],"commit":auxiliary_commit}),
    );
    prepare["local"]["repositories"]
        .as_array_mut()
        .unwrap()
        .insert(
            0,
            json!({"key":auxiliary["key"],
        "commit":auxiliary_commit,"dirty":false}),
        );
    let mut commands = vec![prepare];
    if let Some(recipe) = recipe {
        commands.push(json!({"action":"check","recipe":recipe,"source_commit":commit}));
    }
    for command in commands {
        let operation = Uuid::new_v4();
        let version: i64 =
            sqlx::query_scalar("SELECT version FROM development_workspaces WHERE id=$1")
                .bind(workspace)
                .fetch_one(pool)
                .await
                .unwrap();
        let request =
            json!({"operation_id":operation,"expected_version":version,"command":command});
        let (status, result) = http(app, "POST", &path, Some(TOKEN), request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        let pipeline = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let row = store::operation(pool, workspace, operation).await.unwrap();
                assert!(
                    !matches!(row.state.as_str(), "failed" | "unknown"),
                    "{:?}",
                    row.result
                );
                if let Some(pipeline) = row.pipeline_id {
                    break pipeline;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let (status, result) = http(
            app,
            "GET",
            &format!("/api/v1/pipelines/{pipeline}"),
            Some(TOKEN),
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        let image: String = sqlx::query_scalar(
            "SELECT j.image FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1",
        )
        .bind(pipeline)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(image, format!("fixture/tools@sha256:{}", "a".repeat(64)));
        let (status, offer) = http(
            app,
            "POST",
            "/api/v1/runner/work:poll",
            Some(runner),
            json!({"protocolVersion":1,"capacity":{"freeSlots":1},"waitSeconds":0}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{offer}");
        assert_eq!(offer["attempt"]["pipelineId"], pipeline.to_string());
        assert_eq!(offer["attempt"]["commitSha"], commit);
        assert_eq!(
            offer["attempt"]["environment"]["CICD_VAR_DEVELOPMENT_WORKSPACE_ID"],
            workspace.to_string()
        );
        assert!(!offer.to_string().contains(TOKEN));
        let control = json!({"protocolVersion":1,"leaseToken":offer["leaseToken"],"fencingToken":offer["fencingToken"]});
        let lease = offer["leaseId"].as_str().unwrap();
        let (status, result) = http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{lease}/ack"),
            Some(runner),
            control.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        if command["action"] == "check" {
            let client = reqwest::Client::new();
            let endpoint = format!("{}/fixture", data["origin"].as_str().unwrap());
            client
                .post(&endpoint)
                .json("stale")
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            assert_eq!(
                http(
                    app,
                    "POST",
                    &format!("/api/v1/runner/leases/{lease}/renew"),
                    Some(runner),
                    control.clone()
                )
                .await
                .0,
                StatusCode::FORBIDDEN
            );
            client
                .post(&endpoint)
                .json("restore")
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        }
        let (status, result) = http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{lease}/renew"),
            Some(runner),
            control,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        let (status, result) = http(app,"POST",&format!("/api/v1/runner/leases/{lease}/complete"),Some(runner),
            json!({"protocolVersion":1,"leaseToken":offer["leaseToken"],"fencingToken":offer["fencingToken"],"attemptId":offer["attempt"]["id"],"outcome":"success","exitCode":0,"finishedAt":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")})).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let row = store::operation(pool, workspace, operation).await.unwrap();
                assert!(
                    !matches!(row.state.as_str(), "failed" | "unknown"),
                    "{:?}",
                    row.result
                );
                if row.state == "succeeded" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        if command["action"] == "prepare" {
            let plan: Value = sqlx::query_scalar(
                "SELECT execution_plan FROM development_workspace_operations WHERE id=$1",
            )
            .bind(operation)
            .fetch_one(pool)
            .await
            .unwrap();
            assert!(plan["repositories"].as_array().unwrap().contains(auxiliary));
            assert_eq!(
                store::workspace(pool, workspace).await.unwrap().sources,
                command["sources"]
            );
            assert_eq!(
                store::session(pool, workspace)
                    .await
                    .unwrap()
                    .unwrap()
                    .sources,
                command["sources"]
            );
            let (status, replay) = http(app, "POST", &path, Some(TOKEN), request).await;
            assert_eq!(status, StatusCode::OK, "{replay}");
            assert_eq!(replay["id"], operation.to_string());
            assert_eq!(replay["pipeline_id"], pipeline.to_string());
        } else {
            let session_id = store::session(pool, workspace).await.unwrap().unwrap().id;
            let detail_path = format!("/api/v1/development-workspaces/{workspace}");
            let count_before: i64 =
                sqlx::query_scalar("SELECT count(*) FROM pipelines WHERE project_id=$1")
                    .bind(project)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            for _ in 0..2 {
                let (status, card) = http(app, "GET", &detail_path, Some(TOKEN), Value::Null).await;
                assert_eq!(status, StatusCode::OK, "{card}");
                let checks = &card["current_session_checks"];
                assert_eq!(checks["session_id"], session_id.to_string());
                assert!(checks["configuration_error"].is_null(), "{checks}");
                let found = checks["operations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|receipt| {
                        receipt["request"]["recipe"] == command["recipe"]
                            && receipt["request"]["source_commit"] == commit
                    })
                    .unwrap();
                assert_eq!(found["id"], operation.to_string());
                assert_eq!(found["pipeline_id"], pipeline.to_string());
                assert_eq!(found["state"], "succeeded");
                assert!(!checks.to_string().contains("developerAuthority"));
                let (status, original) = http(
                    app,
                    "GET",
                    &format!("{path}/{operation}"),
                    Some(TOKEN),
                    Value::Null,
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{original}");
                assert_eq!(original, *found);
            }
            let (status, foreign_card) =
                http(app, "GET", &detail_path, Some(PROJECT_OWNER), Value::Null).await;
            assert_eq!(status, StatusCode::OK, "{foreign_card}");
            assert!(foreign_card["current_session_checks"].is_null());
            let (status, replay) = http(app, "POST", &path, Some(TOKEN), request).await;
            assert_eq!(status, StatusCode::OK, "{replay}");
            assert_eq!(replay["id"], operation.to_string());
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pipelines WHERE project_id=$1")
                    .bind(project)
                    .fetch_one(pool)
                    .await
                    .unwrap(),
                count_before
            );
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM job_leases l JOIN execution_attempts a ON a.id=l.attempt_id JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1")
                .bind(pipeline).fetch_one(pool).await.unwrap(),1);
        }
    }
    assert_eq!(
        store::workspace(pool, workspace).await.unwrap().preparation,
        "prepared"
    );
}

pub(super) async fn register_and_adopt_neighbor_recipe(
    app: &Router,
    pool: &PgPool,
    catalog: &std::path::Path,
    workspace: Uuid,
) -> (Uuid, String) {
    let original = store::workspace(pool, workspace).await.unwrap();
    let source = catalog
        .join("targets")
        .join(original.catalog_target_id.to_string());
    let neighbor = Uuid::new_v4();
    let target = Uuid::new_v4();
    let project = Uuid::new_v4();
    let environment = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,name,repository_url,repository_id) VALUES($1,$2,'https://fixture.invalid/source.git',$3)")
        .bind(project).bind(project.to_string()).bind(original.repository_id).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO environments(id,project_id,name,purpose) VALUES($1,$2,$3,'workspace_target')",
    )
    .bind(environment)
    .bind(project)
    .bind(environment.to_string())
    .execute(pool)
    .await
    .unwrap();
    let environment_record =
        json!({"adapter":"compose","environmentId":environment,"projectId":project,"url":null});

    let mut public: Value =
        serde_json::from_slice(&std::fs::read(source.join("public.json")).unwrap()).unwrap();
    public["configuration_id"] = json!(project);
    public["environment_id"] = json!(environment);
    public["environment_hash"] = json!(store::request_hash(&environment_record).unwrap());
    public["id"] = json!(target);
    public["profile_id"] = json!(Uuid::new_v4());
    let runtime = json!({"id":target,"adapter":"kubernetes","namespace":"neighbor-fixture",
        "namespaceUid":Uuid::new_v4(),"kubectl":["kubectl"],"services":[],"storage":[],"secrets":[],"inventory":{"images":[]}});
    let directory = catalog.join("targets").join(target.to_string());
    std::fs::create_dir(&directory).unwrap();
    for (name, value) in [("public.json", &public), ("runtime.json", &runtime)] {
        std::fs::write(directory.join(name), serde_json::to_vec(value).unwrap()).unwrap();
    }
    let recipe_path = directory.join("recipes.json");
    let mut recipes: Value =
        serde_json::from_slice(&std::fs::read(source.join("recipes.json")).unwrap()).unwrap();
    recipes["recipes"]["unit"]["jobs"]["unit"]["image"] =
        json!(format!("fixture/tools@sha256:{}", "b".repeat(64)));
    std::fs::write(&recipe_path, serde_json::to_vec(&recipes).unwrap()).unwrap();
    let initial_hash = store::request_hash(&recipes).unwrap();
    assert_ne!(
        original.recipes_hash.as_deref(),
        Some(initial_hash.as_str())
    );

    let operation = Uuid::new_v4();
    let request = json!({"id":neighbor,"operation_id":operation,"catalog_target_id":target,"name":"Neighbor fixture","create":false,
        "tracker_project":{"tracker_instance_id":original.tracker_instance_id,"project_id":original.tracker_project_id}});
    let path = format!("/api/v1/projects/{project}/development-workspaces");
    let response = http(app, "POST", &path, Some(PROJECT_OWNER), request.clone()).await;
    assert_eq!(response.0, StatusCode::OK, "{response:?}");
    assert_eq!(response.1["id"], operation.to_string());
    assert_eq!(
        store::workspace(pool, neighbor)
            .await
            .unwrap()
            .recipes_hash
            .as_deref(),
        Some(initial_hash.as_str())
    );

    recipes["recipes"]["unit"]["jobs"]["unit"]["image"] =
        json!(format!("fixture/tools@sha256:{}", "c".repeat(64)));
    std::fs::write(&recipe_path, serde_json::to_vec(&recipes).unwrap()).unwrap();
    assert_eq!(
        http(app, "POST", &path, Some(PROJECT_OWNER), request).await,
        response
    );
    assert_eq!(
        store::workspace(pool, neighbor)
            .await
            .unwrap()
            .recipes_hash
            .as_deref(),
        Some(initial_hash.as_str())
    );

    // The test supplies the native observation before starting the workspace worker.
    let observation = json!({"state":"succeeded","operationId":operation,"result":{"observation":{"runtime":"stopped"}}});
    sqlx::query("UPDATE development_workspace_operations SET state='succeeded', result=$2, finished_at=clock_timestamp() WHERE id=$1")
        .bind(operation).bind(&observation).execute(pool).await.unwrap();
    sqlx::query("UPDATE development_workspaces SET runtime='stopped', observed_at=clock_timestamp(), observation=$2 WHERE id=$1")
        .bind(neighbor).bind(&observation).execute(pool).await.unwrap();
    let version = store::workspace(pool, neighbor).await.unwrap().version;
    let (status, accepted) = http(app, "POST", &format!("/api/v1/development-workspaces/{neighbor}/operations"), Some(PROJECT_OWNER),
        json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":{"action":"adopt_profile","catalog_target_id":target}})).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    let current_hash = store::request_hash(&recipes).unwrap();
    assert_eq!(accepted["result"]["recipesHash"], current_hash);
    let current = store::workspace(pool, workspace).await.unwrap();
    assert_eq!(current.recipes_hash, original.recipes_hash);
    assert_eq!(current.catalog_target_id, original.catalog_target_id);
    assert_eq!(current.version, original.version);
    (neighbor, current_hash)
}

// This protocol fixture creates/claims a real typed publication pipeline, then
// reports a deliberate failed runner outcome. It never invents a built image.
pub(super) async fn exercise_publication(
    app: &Router,
    pool: &PgPool,
    workspace: Uuid,
    data: &Value,
    catalog: &std::path::Path,
) {
    let current = store::workspace(pool, workspace).await.unwrap();
    let commit = git(
        std::path::Path::new(data["checkout"].as_str().unwrap()),
        None,
        &["rev-parse", "HEAD"],
    )
    .await;
    let path = format!("/api/v1/development-workspaces/{workspace}/operations");
    let command = json!({"action":"check","recipe":"publish","source_commit":commit});
    let version = store::workspace(pool, workspace).await.unwrap().version;
    let request = |command: Value| json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":command});
    let control_url = format!("{}/fixture", data["origin"].as_str().unwrap());
    let client = reqwest::Client::new();
    for mode in ["stale", "foreign_repository"] {
        client
            .post(&control_url)
            .json(mode)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(
            http(app, "POST", &path, Some(TOKEN), request(command.clone()))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        client
            .post(&control_url)
            .json(if mode == "stale" {
                "restore"
            } else {
                "restore_repository"
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let (status, account) = http(
        app,
        "POST",
        "/api/v1/admin/service-accounts",
        Some(PROJECT_OWNER),
        json!({"name":format!("publication-neighbor-{}",Uuid::new_v4().simple())}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{account}");
    let (status,native)=http(app,"POST",&format!("/api/v1/admin/service-accounts/{}/tokens",account["id"].as_str().unwrap()),Some(PROJECT_OWNER),
        json!({"name":"native-neighbor","project_id":current.project_id,"scopes":["api:read","api:write"]})).await;
    assert_eq!(status, StatusCode::CREATED);
    let native_token = native["token"].as_str().unwrap();
    let session = store::session(pool, workspace).await.unwrap().unwrap();
    let pipelines =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pipelines WHERE project_id=$1")
            .bind(current.project_id)
            .fetch_one(pool)
            .await
            .unwrap();
    for (name, token, expected) in [
        ("anonymous", None, StatusCode::UNAUTHORIZED),
        (
            "readonly machine",
            Some(SOURCE_READER),
            StatusCode::FORBIDDEN,
        ),
        (
            "neighbor human writer",
            Some(OTHER_HUMAN),
            StatusCode::CONFLICT,
        ),
        (
            "neighbor admin writer",
            Some(PROJECT_OWNER),
            StatusCode::CONFLICT,
        ),
        ("native SAT", Some(native_token), StatusCode::FORBIDDEN),
    ] {
        let attempted = request(command.clone());
        let attempted_id = attempted["operation_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap();
        let (status, body) = http(app, "POST", &path, token, attempted).await;
        assert_eq!(status, expected, "{name}: {body}");
        if matches!(name, "neighbor human writer" | "neighbor admin writer") {
            // A legitimate human writer retains its normal route, but cannot
            // borrow the current machine's session or create its publication.
            assert_eq!(
                body["error"]["message"],
                "workspace_session_owned_by_another_actor"
            );
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM development_workspace_operations WHERE id=$1"
            )
            .bind(attempted_id)
            .fetch_one(pool)
            .await
            .unwrap(),
            0,
            "{name} created an operation"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pipelines WHERE project_id=$1")
                .bind(current.project_id)
                .fetch_one(pool)
                .await
                .unwrap(),
            pipelines,
            "{name} created a pipeline"
        );
        let held = store::session(pool, workspace).await.unwrap().unwrap();
        assert_eq!(
            (held.id, held.actor_id, held.owner_subject),
            (session.id, session.actor_id, session.owner_subject)
        );
        assert_eq!(held.machine_assignment, session.machine_assignment);
    }
    let mut foreign = command.clone();
    foreign["recipe"] = json!("foreign-publish");
    assert_eq!(
        http(app, "POST", &path, Some(TOKEN), request(foreign))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let recipes_path = catalog
        .join("targets")
        .join(current.catalog_target_id.to_string())
        .join("recipes.json");
    let original = std::fs::read(&recipes_path).unwrap();
    let recipes: Value = serde_json::from_slice(&original).unwrap();
    let mut replaced_image = recipes.clone();
    replaced_image["recipes"]["unit"]["jobs"]["unit"]["image"] =
        json!(format!("fixture/tools@sha256:{}", "b".repeat(64)));
    std::fs::write(&recipes_path, serde_json::to_vec(&replaced_image).unwrap()).unwrap();
    let (status, card) = http(
        app,
        "GET",
        &format!("/api/v1/development-workspaces/{workspace}"),
        Some(TOKEN),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(
        card["current_session_checks"]["configuration_error"],
        "workspace_published_recipes_changed"
    );
    assert_eq!(card["current_session_checks"]["operations"], json!([]));
    let replaced = request(command.clone());
    let replaced_id = replaced["operation_id"].as_str().unwrap().parse().unwrap();
    let (status, body) = http(app, "POST", &path, Some(TOKEN), replaced).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        "workspace_published_recipes_changed"
    );
    assert!(matches!(
        store::operation(pool, workspace, replaced_id).await,
        Err(store::Error::NotFound)
    ));
    let publication = recipes["recipes"]["publish"].clone();
    for jobs in [
        json!({"publish":publication["jobs"]["publish"],"shell":{"commands":["false"]}}),
        json!({"deploy":{"helm_deploy":{"environment_id":current.environment_id}}}),
        json!({"publish":{"image_publish":publication["jobs"]["publish"]["image_publish"],"commands":["false"]}}),
    ] {
        let mut changed = recipes.clone();
        changed["recipes"]["publish"]["jobs"] = jobs;
        std::fs::write(&recipes_path, serde_json::to_vec(&changed).unwrap()).unwrap();
        let (status, body) = http(app, "POST", &path, Some(TOKEN), request(command.clone())).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    std::fs::write(&recipes_path, original).unwrap();
    // An old prepared commit is not the current candidate publication source.
    let base = data["base_commit"].as_str().unwrap();
    assert_ne!(base, commit);
    let mut stale_sources = current.sources.clone();
    let primary = stale_sources
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|source| source["repository_id"] == current.repository_id.to_string())
        .unwrap();
    primary["commit"] = json!(base);
    sqlx::query("UPDATE development_workspaces SET sources=$2 WHERE id=$1")
        .bind(workspace)
        .bind(&stale_sources)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE development_workspace_sessions SET sources=$2 WHERE id=$1")
        .bind(session.id)
        .bind(&stale_sources)
        .execute(pool)
        .await
        .unwrap();
    let stale = Uuid::new_v4();
    let mut stale_command = command.clone();
    stale_command["source_commit"] = json!(base);
    assert_eq!(
        http(
            app,
            "POST",
            &path,
            Some(TOKEN),
            json!({"operation_id":stale,"expected_version":version,"command":stale_command})
        )
        .await
        .0,
        StatusCode::OK
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, stale).await.unwrap();
            if row.state == "failed" {
                assert!(row.pipeline_id.is_none());
                assert_eq!(
                    row.result.unwrap()["reason"],
                    "workspace_candidate_commit_changed"
                );
                break;
            }
            assert_ne!(row.state, "unknown", "{:?}", row.result);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let version = store::workspace(pool, workspace).await.unwrap().version;
    let operation = Uuid::new_v4();
    let body = json!({"operation_id":operation,"expected_version":version,"command":command});
    let (status, accepted) = http(app, "POST", &path, Some(TOKEN), body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert!(!accepted.to_string().contains("sealed"));
    let pipeline = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, operation).await.unwrap();
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            if let Some(pipeline) = row.pipeline_id {
                break pipeline;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let (status, detail) = http(
        app,
        "GET",
        &format!("/api/v1/pipelines/{pipeline}"),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["pipeline"]["project_id"],
        current.project_id.to_string()
    );
    assert_eq!(detail["plan"]["resolved_commit_sha"], commit);
    assert_eq!(
        store::workspace(pool, workspace).await.unwrap().sources,
        stale_sources
    );
    assert_eq!(
        store::session(pool, workspace)
            .await
            .unwrap()
            .unwrap()
            .sources,
        stale_sources
    );
    assert_eq!(detail["plan"]["config_source"], "development_workspace");
    assert_eq!(
        detail["plan"]["plan"]["jobs"][0]["image_publish"],
        publication["jobs"]["publish"]["image_publish"]
    );
    assert_eq!(detail["plan"]["plan"]["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pipeline_human_owners WHERE pipeline_id=$1"
        )
        .bind(pipeline)
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    let publication_repository = publication["jobs"]["publish"]["image_publish"]["repository"]
        .as_str()
        .unwrap();
    let (publish_registry_prefix, _) = publication_repository.rsplit_once('/').unwrap();
    let capabilities = json!({"executorKinds":["kubernetes"],"jobKinds":["image-publish-v1"],
        "imagePublishRegistryPrefix":publish_registry_prefix,"pipelineVariables":true});
    let (status,registered)=http(app,"POST","/api/v1/runner/register",None,json!({"protocolVersion":1,"registrationToken":"workspace-runner-fixture","name":"publication-check","capabilities":capabilities})).await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let runner = registered["credential"].as_str().unwrap();
    crate::runner_dispatch_grant::grant(
        pool,
        registered["runnerId"].as_str().unwrap().parse().unwrap(),
        current.project_id,
        false,
        &[publication_repository],
        &[],
    )
    .await;
    assert_eq!(http(app,"POST","/api/v1/runner/heartbeat",Some(runner),json!({"protocolVersion":1,"status":"online","capacity":{"totalSlots":1,"busySlots":0},"capabilities":capabilities,"activeLeaseIds":[]})).await.0,StatusCode::NO_CONTENT);
    let poll = json!({"protocolVersion":1,"capacity":{"freeSlots":1},"waitSeconds":0});
    client
        .post(&control_url)
        .json("stale")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        http(
            app,
            "POST",
            "/api/v1/runner/work:poll",
            Some(runner),
            poll.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM job_leases l JOIN execution_attempts a ON a.id=l.attempt_id JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1").bind(pipeline).fetch_one(pool).await.unwrap(),0);

    // A denied owner cannot block a different project served by the same runner.
    let (neighbor_project, neighbor_pipeline, neighbor_stage, neighbor_job, neighbor_attempt) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (status, human) = http(
        app,
        "GET",
        "/api/v1/auth/principal",
        Some(PROJECT_OWNER),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{human}");
    let owner_subject: String = sqlx::query_scalar("SELECT central_sub FROM users WHERE id=$1")
        .bind(human["sub"].as_str().unwrap().parse::<Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO projects(id,name,repository_url,repository_id) SELECT $1,$2,repository_url,repository_id FROM projects WHERE id=$3")
        .bind(neighbor_project).bind(neighbor_project.to_string()).bind(current.project_id).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO pipelines(id,project_id,git_ref,commit_sha,status) SELECT $1,$2,git_ref,commit_sha,'queued' FROM pipelines WHERE id=$3")
        .bind(neighbor_pipeline).bind(neighbor_project).bind(pipeline).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline_plans(pipeline_id,config_source,parser_version,git_ref,resolved_commit_sha,config_sha256,plan_sha256,raw_config,plan) SELECT $1,config_source,parser_version,git_ref,resolved_commit_sha,config_sha256,plan_sha256,raw_config,plan FROM pipeline_plans WHERE pipeline_id=$2")
        .bind(neighbor_pipeline).bind(pipeline).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO stages(id,pipeline_id,name,position,status) SELECT $1,$2,name,position,'queued' FROM stages WHERE pipeline_id=$3")
        .bind(neighbor_stage).bind(neighbor_pipeline).bind(pipeline).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO jobs(id,stage_id,name,image,command,required_tags,required_secrets,artifact_paths,position,status,timeout_seconds,allow_failure,manual) SELECT $1,$2,j.name,j.image,j.command,j.required_tags,j.required_secrets,j.artifact_paths,j.position,'queued',j.timeout_seconds,j.allow_failure,j.manual FROM jobs j JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$3")
        .bind(neighbor_job).bind(neighbor_stage).bind(pipeline).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger) VALUES($1,$2,1,'queued','initial')")
        .bind(neighbor_attempt).bind(neighbor_job).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline_human_owners(pipeline_id,owner_subject) VALUES($1,$2)")
        .bind(neighbor_pipeline)
        .bind(owner_subject.parse::<Uuid>().unwrap())
        .execute(pool)
        .await
        .unwrap();
    crate::runner_dispatch_grant::grant(
        pool,
        registered["runnerId"].as_str().unwrap().parse().unwrap(),
        neighbor_project,
        false,
        &[publication_repository],
        &[],
    )
    .await;
    let (status, neighbor_offer) = http(
        app,
        "POST",
        "/api/v1/runner/work:poll",
        Some(runner),
        poll.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{neighbor_offer}");
    assert_eq!(
        neighbor_offer["attempt"]["pipelineId"],
        neighbor_pipeline.to_string()
    );
    assert_eq!(
        neighbor_offer["attempt"]["id"],
        neighbor_attempt.to_string()
    );
    let neighbor_lease = neighbor_offer["leaseId"].as_str().unwrap();
    let neighbor_control = json!({"protocolVersion":1,"leaseToken":neighbor_offer["leaseToken"],"fencingToken":neighbor_offer["fencingToken"]});
    assert_eq!(
        http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{neighbor_lease}/ack"),
            Some(runner),
            neighbor_control
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status, result) = http(app,"POST",&format!("/api/v1/runner/leases/{neighbor_lease}/complete"),Some(runner),json!({"protocolVersion":1,"leaseToken":neighbor_offer["leaseToken"],"fencingToken":neighbor_offer["fencingToken"],"attemptId":neighbor_attempt,"outcome":"failed","exitCode":1,"finishedAt":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        http(
            app,
            "POST",
            "/api/v1/runner/work:poll",
            Some(runner),
            poll.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM job_leases l JOIN jobs j ON j.id=l.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1").bind(pipeline).fetch_one(pool).await.unwrap(),0);

    client
        .post(&control_url)
        .json("restore")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let (status, offer) = http(app, "POST", "/api/v1/runner/work:poll", Some(runner), poll).await;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(offer["attempt"]["pipelineId"], pipeline.to_string());
    assert_eq!(offer["attempt"]["commitSha"], commit);
    assert_eq!(
        offer["attempt"]["imagePublish"],
        publication["jobs"]["publish"]["image_publish"]
    );
    assert!(!offer.to_string().contains(TOKEN));
    let lease = offer["leaseId"].as_str().unwrap();
    let control = json!({"protocolVersion":1,"leaseToken":offer["leaseToken"],"fencingToken":offer["fencingToken"]});
    assert_eq!(
        http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{lease}/ack"),
            Some(runner),
            control.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    client
        .post(&control_url)
        .json("stale")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{lease}/renew"),
            Some(runner),
            control.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    client
        .post(&control_url)
        .json("restore")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{lease}/renew"),
            Some(runner),
            control.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status,result)=http(app,"POST",&format!("/api/v1/runner/leases/{lease}/complete"),Some(runner),json!({"protocolVersion":1,"leaseToken":offer["leaseToken"],"fencingToken":offer["fencingToken"],"attemptId":offer["attempt"]["id"],"outcome":"failed","exitCode":1,"finishedAt":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, operation).await.unwrap();
            if row.state == "failed" {
                assert_eq!(row.result.unwrap()["pipelineStatus"], "failed");
                break;
            }
            assert_ne!(row.state, "unknown", "{:?}", row.result);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        http(app, "POST", &path, Some(TOKEN), body).await.1["id"],
        operation.to_string()
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pipelines WHERE variables->>'development_workspace_operation_id'=$1").bind(operation.to_string()).fetch_one(pool).await.unwrap(),1);
    // Explicit recovery after the confirmed failure creates one new publication.
    // The following two consumers read its original receipts and uploaded bytes.
    let retry = Uuid::new_v4();
    let version = store::workspace(pool, workspace).await.unwrap().version;
    let (status, result) = http(
        app,
        "POST",
        &path,
        Some(TOKEN),
        json!({"operation_id":retry,"expected_version":version,
        "command":{"action":"check","recipe":"publish","source_commit":commit}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let retry_pipeline = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, retry).await.unwrap();
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            if let Some(pipeline) = row.pipeline_id {
                break pipeline;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let (status, offer) = http(
        app,
        "POST",
        "/api/v1/runner/work:poll",
        Some(runner),
        json!({"protocolVersion":1,"capacity":{"freeSlots":1},"waitSeconds":0}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(offer["attempt"]["pipelineId"], retry_pipeline.to_string());
    let lease = offer["leaseId"].as_str().unwrap();
    let control = json!({"protocolVersion":1,"leaseToken":offer["leaseToken"],"fencingToken":offer["fencingToken"]});
    assert_eq!(
        http(
            app,
            "POST",
            &format!("/api/v1/runner/leases/{lease}/ack"),
            Some(runner),
            control
        )
        .await
        .0,
        StatusCode::OK
    );
    use sha2::{Digest, Sha256};
    let descriptor =
        serde_json::to_vec(&json!({"fixture": "publication", "source_commit": commit})).unwrap();
    let image = cicd_domain::published_image::PublishedImage::new(
        commit.clone(),
        format!(
            "registry.example.test/team/application@sha256:{}",
            "b".repeat(64)
        ),
        format!("{:x}", Sha256::digest(&descriptor)),
    )
    .unwrap();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        ("out/build.json", descriptor),
        ("out/image.json", serde_json::to_vec(&image).unwrap()),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/api/v1/runner/leases/{lease}/artifacts"))
                    .header("authorization", format!("Bearer {runner}"))
                    .header("x-runner-protocol-version", "1")
                    .header("x-lease-token", offer["leaseToken"].as_str().unwrap())
                    .header("x-fencing-token", offer["fencingToken"].to_string())
                    .header("x-attempt-id", offer["attempt"]["id"].as_str().unwrap())
                    .header("x-artifact-path", name)
                    .header(
                        "x-artifact-name",
                        cicd_domain::artifact_names::artifact_name_from_declared_path(name),
                    )
                    .header("content-type", "application/json")
                    .body(Body::from(bytes.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let saved: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 256 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(saved["sha256"], format!("{:x}", Sha256::digest(&bytes)));
        artifacts.push((saved["id"].as_str().unwrap().to_owned(), bytes));
    }
    let (status,result)=http(app,"POST",&format!("/api/v1/runner/leases/{lease}/complete"),Some(runner),
        json!({"protocolVersion":1,"leaseToken":offer["leaseToken"],"fencingToken":offer["fencingToken"],
            "attemptId":offer["attempt"]["id"],"outcome":"success","exitCode":0,"finishedAt":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, retry).await.unwrap();
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            if row.state == "succeeded" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let before = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pipelines WHERE project_id=$1")
        .bind(current.project_id)
        .fetch_one(pool)
        .await
        .unwrap();
    for _ in 0..2 {
        let (status, card) = http(
            app,
            "GET",
            &format!("/api/v1/development-workspaces/{workspace}"),
            Some(TOKEN),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{card}");
        let checks = &card["current_session_checks"];
        assert!(checks["configuration_error"].is_null(), "{checks}");
        let original = checks["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["request"]["recipe"] == "publish" && row["request"]["source_commit"] == commit
            })
            .unwrap();
        assert_eq!(original["id"], retry.to_string());
        assert_eq!(original["pipeline_id"], retry_pipeline.to_string());
        assert_eq!(original["state"], "succeeded");
        for (id, original_bytes) in &artifacts {
            let response = app
                .clone()
                .oneshot(
                    Request::get(format!("/api/v1/artifacts/{id}/download"))
                        .header("authorization", format!("Bearer {TOKEN}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                &to_bytes(response.into_body(), 256 * 1024).await.unwrap()[..],
                original_bytes.as_slice()
            );
        }
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pipelines WHERE project_id=$1")
            .bind(current.project_id)
            .fetch_one(pool)
            .await
            .unwrap(),
        before
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM artifacts a JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1")
        .bind(retry_pipeline).fetch_one(pool).await.unwrap(),2);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM job_leases l JOIN execution_attempts a ON a.id=l.attempt_id JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1")
        .bind(retry_pipeline).fetch_one(pool).await.unwrap(),1);
    let active_seconds: f64 = sqlx::query_scalar("SELECT extract(epoch FROM a.finished_at-a.started_at)::float8 FROM execution_attempts a JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1")
        .bind(retry_pipeline).fetch_one(pool).await.unwrap();
    eprintln!(
        "FORGE_PUBLICATION_REUSE_METRICS publication_pipeline={retry_pipeline} readbacks=2 successful_attempts=1 artifacts=2 active_seconds={active_seconds:.3}"
    );

    sqlx::query("UPDATE development_workspaces SET sources=$2 WHERE id=$1")
        .bind(workspace)
        .bind(&current.sources)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE development_workspace_sessions SET sources=$2 WHERE id=$1")
        .bind(session.id)
        .bind(&current.sources)
        .execute(pool)
        .await
        .unwrap();
    eprintln!("FORGE_DEVELOPER_PUBLICATION_CHECK=verified");
}

// Current Central PAT and public HTTP coverage. This proves admission, original
// read access and assignment revocation before a runner effect, not Helm execution.
pub(super) async fn exercise_devops(
    app: &Router,
    pool: &PgPool,
    workspace: Uuid,
    data: &Value,
    catalog: &std::path::Path,
    artifacts: &std::path::Path,
    developer_operation: Uuid,
) {
    let endpoint = format!("{}/fixture", data["origin"].as_str().unwrap());
    let client = reqwest::Client::new();
    let current = store::workspace(pool, workspace).await.unwrap();
    assert_eq!(current.profile["services"], json!([]));
    assert_eq!(current.runtime, "stopped");
    let recipes_path = catalog
        .join("targets")
        .join(current.catalog_target_id.to_string())
        .join("recipes.json");
    let mut recipes: Value =
        serde_json::from_slice(&std::fs::read(&recipes_path).unwrap()).unwrap();
    let environment =
        recipes["recipes"]["release"]["jobs"]["deploy"]["helm_deploy"]["environment_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap();
    let target: Value =
        sqlx::query_scalar("SELECT kubernetes_target FROM environments WHERE id=$1")
            .bind(environment)
            .fetch_one(pool)
            .await
            .unwrap();
    let (status, principal) = http(
        app,
        "GET",
        "/api/v1/auth/principal",
        Some(DEVOPS_TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{principal}");
    let developer_actor: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE central_sub=$1")
        .bind(data["subject"].as_str().unwrap())
        .fetch_one(pool)
        .await
        .unwrap();
    assert_ne!(principal["sub"], developer_actor.to_string());
    assert_eq!(
        http(
            app,
            "POST",
            &format!("/api/v1/projects/{}/memberships", current.project_id),
            Some(PROJECT_OWNER),
            json!({"user_id":principal["sub"],"role":"developer"})
        )
        .await
        .0,
        StatusCode::OK
    );
    let path = format!("/api/v1/development-workspaces/{workspace}/operations");
    // A different machine reads original Developer history using its own PAT.
    assert_eq!(
        http(
            app,
            "GET",
            &format!("{path}/{developer_operation}"),
            Some(DEVOPS_TOKEN),
            json!(null)
        )
        .await
        .0,
        StatusCode::OK
    );
    client
        .post(&endpoint)
        .json("deployment_ready")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let begin = Uuid::new_v4();
    let version = store::workspace(pool, workspace).await.unwrap().version;
    let request = json!({"operation_id":begin,"expected_version":version,"command":{"action":"begin_session","task":data["task"]}});
    assert_eq!(
        http(app, "POST", &path, Some(TOKEN), request.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, response) = http(app, "POST", &path, Some(DEVOPS_TOKEN), request).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, begin).await.unwrap();
            if row.state == "succeeded" {
                assert!(row.result.unwrap()["developerCheckPolicy"].is_null());
                break;
            }
            assert_ne!(row.state, "failed", "{:?}", row.result);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let session = store::session(pool, workspace).await.unwrap().unwrap();
    assert_eq!(session.machine_assignment.unwrap()["stage"], "Deployment");
    let version = store::workspace(pool, workspace).await.unwrap().version;
    let primary_repository = current.repository_id.to_string();
    let primary_index = current
        .sources
        .as_array()
        .unwrap()
        .iter()
        .position(|source| source["repository_id"].as_str() == Some(primary_repository.as_str()))
        .expect("prepared sources include the workspace repository");
    let commit = current.sources[primary_index]["commit"].as_str().unwrap();
    let publication = Uuid::new_v4();
    let release = json!({"action":"check","recipe":"release","source_commit":commit,"source_pipeline_id":publication});
    assert_eq!(
        http(
            app,
            "POST",
            &path,
            Some(DEVOPS_TOKEN),
            json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":release})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    client
        .post(&endpoint)
        .json("deployment_running")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    // The source binding stays immutable even when delivery uses another target.
    sqlx::query("UPDATE environments SET url='https://changed.example.invalid' WHERE id=$1")
        .bind(current.environment_id)
        .execute(pool)
        .await
        .unwrap();
    let (status, blocked) = http(
        app,
        "POST",
        &path,
        Some(DEVOPS_TOKEN),
        json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":release}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{blocked}");
    assert_eq!(
        blocked["error"]["message"],
        "workspace_environment_target_drift"
    );
    sqlx::query("UPDATE environments SET url=NULL WHERE id=$1")
        .bind(current.environment_id)
        .execute(pool)
        .await
        .unwrap();
    let foreign_project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,name,repository_url) VALUES($1,'Foreign target','https://fixture.invalid/foreign.git')")
        .bind(foreign_project).execute(pool).await.unwrap();
    // An accepted recipe cannot deploy into a target whose owner changes.
    sqlx::query("UPDATE environments SET project_id=$2 WHERE id=$1")
        .bind(environment)
        .bind(foreign_project)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        http(
            app,
            "POST",
            &path,
            Some(DEVOPS_TOKEN),
            json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":release})
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE environments SET project_id=$2 WHERE id=$1")
        .bind(environment)
        .bind(current.project_id)
        .execute(pool)
        .await
        .unwrap();
    for command in [
        json!({"action":"check","recipe":"unit","source_commit":commit}),
        json!({"action":"check","recipe":"release","source_commit":commit}),
        json!({"action":"prepare","sources":[],"local":{"machine_id":Uuid::new_v4(),"profile_hash":current.profile_hash,"repositories":[],"tools":[]}}),
    ] {
        assert_eq!(
            http(
                app,
                "POST",
                &path,
                Some(DEVOPS_TOKEN),
                json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":command})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    // A prepared historical source is insufficient once the candidate moved.
    let base = data["base_commit"].as_str().unwrap();
    assert_ne!(base, commit);
    let mut stale_sources = current.sources.clone();
    stale_sources[primary_index]["commit"] = json!(base);
    sqlx::query("UPDATE development_workspaces SET sources=$2 WHERE id=$1")
        .bind(workspace)
        .bind(stale_sources)
        .execute(pool)
        .await
        .unwrap();
    let stale = Uuid::new_v4();
    let mut stale_check = release.clone();
    stale_check["source_commit"] = json!(base);
    assert_eq!(
        http(
            app,
            "POST",
            &path,
            Some(DEVOPS_TOKEN),
            json!({"operation_id":stale,"expected_version":version,"command":stale_check})
        )
        .await
        .0,
        StatusCode::OK
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, stale).await.unwrap();
            if row.state == "failed" {
                assert!(row.pipeline_id.is_none());
                assert_eq!(
                    row.result.unwrap()["reason"],
                    "workspace_candidate_commit_changed"
                );
                break;
            }
            assert_ne!(row.state, "unknown", "{:?}", row.result);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    sqlx::query("UPDATE development_workspaces SET sources=$2 WHERE id=$1")
        .bind(workspace)
        .bind(&current.sources)
        .execute(pool)
        .await
        .unwrap();
    exercise_base_delivery(app, pool, workspace, catalog, artifacts, commit).await;
    let version = store::workspace(pool, workspace).await.unwrap().version;
    let operation = Uuid::new_v4();
    let (status, response) = http(
        app,
        "POST",
        &path,
        Some(DEVOPS_TOKEN),
        json!({"operation_id":operation,"expected_version":version,"command":release}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let pipeline = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, operation).await.unwrap();
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            if let Some(pipeline) = row.pipeline_id {
                break pipeline;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let (status, proof) = http(
        app,
        "GET",
        &format!("/api/v1/pipelines/{pipeline}"),
        Some(DEVOPS_TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{proof}");
    assert_eq!(
        proof["plan"]["plan"]["jobs"][0]["helm_deploy"]["source_pipeline_id"],
        publication.to_string()
    );
    assert_eq!(
        proof["plan"]["plan"]["jobs"][0]["helm_deploy"]["environment_id"],
        environment.to_string()
    );
    let saved: Value = sqlx::query_scalar(
        "SELECT execution_plan FROM development_workspace_operations WHERE id=$1",
    )
    .bind(operation)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(saved["environment"], target);
    assert_eq!(
        saved["environmentHash"],
        store::request_hash(&target).unwrap()
    );
    let unchanged = store::workspace(pool, workspace).await.unwrap();
    assert_eq!(unchanged.environment_id, current.environment_id);
    assert_eq!(unchanged.environment_hash, current.environment_hash);
    assert_eq!(unchanged.runtime, "stopped");
    // Original-key replay retains the accepted selection after recipe changes.
    recipes["recipes"]["release"]["jobs"]["deploy"]["helm_deploy"]["environment_id"] =
        json!(Uuid::new_v4());
    std::fs::write(&recipes_path, serde_json::to_vec(&recipes).unwrap()).unwrap();
    let (status, replayed) = http(
        app,
        "POST",
        &path,
        Some(DEVOPS_TOKEN),
        json!({"operation_id":operation,"expected_version":version,"command":release}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    let retained: Value = sqlx::query_scalar(
        "SELECT execution_plan FROM development_workspace_operations WHERE id=$1",
    )
    .bind(operation)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(retained, saved);
    client
        .post(&endpoint)
        .json("stale")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let capabilities = json!({"executorKinds":["kubernetes"],"jobKinds":["helm-deploy-v1"],"helmTargets":[environment],"pipelineVariables":true});
    let (status,registered)=http(app,"POST","/api/v1/runner/register",None,json!({"protocolVersion":1,"registrationToken":"workspace-runner-fixture","name":"devops-fence","capabilities":capabilities})).await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let token = registered["credential"].as_str().unwrap();
    crate::runner_dispatch_grant::grant(
        pool,
        registered["runnerId"].as_str().unwrap().parse().unwrap(),
        current.project_id,
        false,
        &[],
        &[environment],
    )
    .await;
    assert_eq!(http(app,"POST","/api/v1/runner/heartbeat",Some(token),json!({"protocolVersion":1,"status":"online","capacity":{"totalSlots":1,"busySlots":0},"capabilities":capabilities,"activeLeaseIds":[]})).await.0,StatusCode::NO_CONTENT);
    let (status, blocked) = http(
        app,
        "POST",
        "/api/v1/runner/work:poll",
        Some(token),
        json!({"protocolVersion":1,"capacity":{"freeSlots":1},"waitSeconds":0}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{blocked}");
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM job_leases l JOIN execution_attempts a ON a.id=l.attempt_id JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id WHERE s.pipeline_id=$1").bind(pipeline).fetch_one(pool).await.unwrap(),0);
    assert_eq!(
        http(
            app,
            "GET",
            &format!("{path}/{operation}"),
            Some(DEVOPS_TOKEN),
            json!(null)
        )
        .await
        .0,
        StatusCode::OK
    );
}

fn base_target() -> Value {
    json!({"schema":"pdlc/base-resource-target/v1","installationId":"fixture-installation",
        "slot":"pdlc","component":"task-backend","namespace":"pdlc",
        "namespaceUid":"11111111-1111-4111-8111-111111111111","deployment":"task-backend",
        "deploymentUid":"22222222-2222-4222-8222-222222222222","container":"backend",
        "publicationJob":"publish","publicationArtifact":"out/image.json"})
}

async fn exercise_base_delivery(
    app: &Router,
    pool: &PgPool,
    workspace: Uuid,
    catalog: &std::path::Path,
    artifacts: &std::path::Path,
    commit: &str,
) {
    use sha2::{Digest, Sha256};
    let current = store::workspace(pool, workspace).await.unwrap();
    let (source, stage, job, attempt) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let spec = json!({"context":".","dockerfile":"Dockerfile","repository":"registry.example.test/team/application",
        "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"});
    let raw =
        serde_json::to_string(&json!({"version":1,"jobs":{"publish":{"image_publish":spec}}}))
            .unwrap();
    let plan = json!({"format":"v1-dag","version":1,"config_source":"development_workspace","resolved_commit_sha":commit,
        "jobs":[{"key":"publish","image_publish":spec}]});
    let hash = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    sqlx::query("INSERT INTO pipelines(id,project_id,git_ref,commit_sha,status) VALUES($1,$2,$3,$3,'success')")
        .bind(source).bind(current.project_id).bind(commit).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline_plans(pipeline_id,config_source,parser_version,git_ref,resolved_commit_sha,config_sha256,plan_sha256,raw_config,plan) VALUES($1,'development_workspace','forge-dsl/1.0.0',$2,$2,$3,$4,$5,$6)")
        .bind(source).bind(commit).bind(hash(raw.as_bytes())).bind(hash(&serde_json::to_vec(&plan).unwrap())).bind(&raw).bind(&plan).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO stages(id,pipeline_id,name,position,status) VALUES($1,$2,'publish',0,'success')")
        .bind(stage).bind(source).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO jobs(id,stage_id,name,image,command,position,status) VALUES($1,$2,'publish','forge:runner-image-publish','forge:image-publish',0,'success')")
        .bind(job).bind(stage).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO execution_attempts(id,job_id,attempt_no,status,trigger) VALUES($1,$2,1,'success','initial')")
        .bind(attempt).bind(job).execute(pool).await.unwrap();
    let descriptor = b"original-publication-descriptor".to_vec();
    let published = cicd_domain::published_image::PublishedImage::new(
        commit.into(),
        format!(
            "registry.example.test/team/application@sha256:{}",
            "b".repeat(64)
        ),
        hash(&descriptor),
    )
    .unwrap();
    for (name, bytes) in [
        ("out/build.json", descriptor),
        ("out/image.json", serde_json::to_vec(&published).unwrap()),
    ] {
        let path = artifacts.join(Uuid::new_v4().to_string());
        std::fs::write(&path, &bytes).unwrap();
        sqlx::query("INSERT INTO artifacts(id,job_id,attempt_id,name,storage_path,size_bytes,sha256,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,now()+interval '1 hour')")
            .bind(Uuid::new_v4()).bind(job).bind(attempt).bind(cicd_domain::artifact_names::artifact_name_from_declared_path(name))
            .bind(path.to_str().unwrap()).bind(bytes.len() as i64).bind(hash(&bytes)).execute(pool).await.unwrap();
    }
    let path = format!("/api/v1/development-workspaces/{workspace}/operations");
    let operation = Uuid::new_v4();
    let body = json!({"operation_id":operation,"expected_version":current.version,
        "command":{"action":"check","recipe":"base-release","source_commit":commit,"source_pipeline_id":source}});
    assert_eq!(
        http(app, "POST", &path, Some(TOKEN), body.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, queued) = http(app, "POST", &path, Some(DEVOPS_TOKEN), body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, operation).await.unwrap();
            if row.state == "unknown" {
                assert!(row.pipeline_id.is_none());
                assert_eq!(
                    row.result.as_ref().unwrap()["reason"],
                    "workspace_base_delivery_receipt_missing"
                );
                break;
            }
            assert_ne!(row.state, "failed", "{:?}", row.result);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let target = base_target();
    let receipt = json!({"schema":"pdlc/resource-rollout-delivery/v1","phase":"complete","operationId":Uuid::new_v4(),
        "installationId":target["installationId"],"slot":target["slot"],
        "planSha256":"a".repeat(64),"sourceConfigurationSha256":"b".repeat(64),"configurationSha256":"c".repeat(64),
        "sourceCatalogSha256":"d".repeat(64),"normalReceiptSha256":"e".repeat(64),
        "component":{"key":target["component"],"namespace":target["namespace"],"namespaceUid":target["namespaceUid"],
            "deployment":target["deployment"],"deploymentUid":target["deploymentUid"],"container":target["container"]},
        "images":{"backend":published.image_ref},"generation":3,"observedGeneration":3,
        "replicas":1,"readyReplicas":1,"ready":true,"guard":"READY"});
    let envelope = json!({"sha256":store::request_hash(&receipt).unwrap(),"receipt":receipt});
    let directory = catalog
        .join("targets")
        .join(current.catalog_target_id.to_string())
        .join("deliveries");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(
        directory.join(format!("{source}.json")),
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let original_actor = store::operation(pool, workspace, operation)
        .await
        .unwrap()
        .actor_id;
    let (status, response) = http(
        app,
        "POST",
        &format!("{path}/{operation}/reconcile"),
        Some(PROJECT_OWNER),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, operation).await.unwrap();
            if row.state == "succeeded" {
                assert!(row.pipeline_id.is_none());
                assert_eq!(
                    row.actor_id, original_actor,
                    "recovery must retain original DevOps custody"
                );
                assert_ne!(
                    row.recovery_actor_id,
                    Some(original_actor),
                    "human recovery must not adopt the machine session"
                );
                assert!(row.recovery_actor_id.is_some());
                let result = row.result.unwrap();
                assert_eq!(result["baseOperationObservation"]["target"], target);
                assert_eq!(
                    result["baseOperationObservation"]["deliveryReceipt"],
                    envelope
                );
                assert_eq!(
                    result["baseOperationObservation"]["sourcePipelineId"],
                    source.to_string()
                );
                break;
            }
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let (status, original) = http(
        app,
        "GET",
        &format!("{path}/{operation}"),
        Some(DEVOPS_TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{original}");
    assert_eq!(
        http(app, "POST", &path, Some(DEVOPS_TOKEN), body).await.1,
        original
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pipelines WHERE variables->>'development_workspace_operation_id'=$1")
        .bind(operation.to_string()).fetch_one(pool).await.unwrap(),0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM deployments WHERE pipeline_id=$1")
            .bind(source)
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    eprintln!("FORGE_BASE_NATIVE_DELIVERY=verified");
}

pub(super) async fn exercise_profile_adoption(
    app: &Router,
    pool: &PgPool,
    workspace: Uuid,
    data: &Value,
    catalog: &std::path::Path,
    old_operation: Uuid,
    auxiliary: &Value,
) {
    let before = store::workspace(pool, workspace).await.unwrap();
    let old_folder = catalog
        .join("targets")
        .join(before.catalog_target_id.to_string());
    let mut public: Value =
        serde_json::from_slice(&std::fs::read(old_folder.join("public.json")).unwrap()).unwrap();
    let next = Uuid::new_v4();
    public["id"] = json!(next);
    public["profile_id"] = json!(Uuid::new_v4());
    public["profile"]["checks"].as_array_mut().unwrap().push(json!({"key":"adopted-unit","executor":"forge","requiresRuntime":false,"commands":["test -f README.md"]}));
    public["profile_hash"] = json!(store::request_hash(&public["profile"]).unwrap());
    let next_folder = catalog.join("targets").join(next.to_string());
    std::fs::create_dir(&next_folder).unwrap();
    std::fs::write(
        next_folder.join("public.json"),
        serde_json::to_vec(&public).unwrap(),
    )
    .unwrap();
    std::fs::write(
        next_folder.join("profile.json"),
        serde_json::to_vec(&public["profile"]).unwrap(),
    )
    .unwrap();
    let mut recipes: Value =
        serde_json::from_slice(&std::fs::read(old_folder.join("recipes.json")).unwrap()).unwrap();
    recipes["profileHash"] = public["profile_hash"].clone();
    recipes["recipes"]["adopted-unit"] = recipes["recipes"]["unit"].clone();
    std::fs::write(
        next_folder.join("recipes.json"),
        serde_json::to_vec(&recipes).unwrap(),
    )
    .unwrap();
    let path = format!("/api/v1/development-workspaces/{workspace}/operations");
    let old_http = http(
        app,
        "GET",
        &format!("{path}/{old_operation}"),
        Some(TOKEN),
        json!(null),
    )
    .await;
    assert_eq!(old_http.0, StatusCode::OK);
    let adopt = json!({"action":"adopt_profile","catalog_target_id":next});
    let request = |version: i64| json!({"operation_id":Uuid::new_v4(),"expected_version":version,"command":adopt});
    for token in [TOKEN, OTHER_HUMAN] {
        assert_eq!(
            http(app, "POST", &path, Some(token), request(before.version))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let stale = http(
        app,
        "POST",
        &path,
        Some(PROJECT_OWNER),
        request(before.version - 1),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.1["error"]["message"], "workspace_version_conflict");
    // Catalog ownership is checked before a current selection can change.
    let mut foreign = public.clone();
    foreign["repository_id"] = json!(Uuid::new_v4());
    foreign["repositories"][0]["repository_id"] = foreign["repository_id"].clone();
    std::fs::write(
        next_folder.join("public.json"),
        serde_json::to_vec(&foreign).unwrap(),
    )
    .unwrap();
    let denied = http(
        app,
        "POST",
        &path,
        Some(PROJECT_OWNER),
        request(before.version),
    )
    .await;
    assert_eq!(denied.0, StatusCode::CONFLICT, "{denied:?}");
    assert_eq!(
        denied.1["error"]["message"],
        "workspace_profile_adoption_identity_mismatch"
    );
    std::fs::write(
        next_folder.join("public.json"),
        serde_json::to_vec(&public).unwrap(),
    )
    .unwrap();
    let instance = catalog
        .join("instances")
        .join(before.target_id.to_string())
        .join("runtime.json");
    let original_runtime = std::fs::read(&instance).unwrap();
    let mut foreign_runtime: Value = serde_json::from_slice(&original_runtime).unwrap();
    foreign_runtime["namespaceUid"] = json!(Uuid::new_v4());
    std::fs::write(&instance, serde_json::to_vec(&foreign_runtime).unwrap()).unwrap();
    let denied = http(
        app,
        "POST",
        &path,
        Some(PROJECT_OWNER),
        request(before.version),
    )
    .await;
    assert_eq!(denied.0, StatusCode::CONFLICT, "{denied:?}");
    assert_eq!(
        denied.1["error"]["message"],
        "workspace_original_runtime_identity_unconfirmed"
    );
    std::fs::write(&instance, &original_runtime).unwrap();
    // Existing environment ownership is a conflict, never a second row or a 500.
    let registration = json!({"id":Uuid::new_v4(),"operation_id":Uuid::new_v4(),"catalog_target_id":next,
        "tracker_project":{"tracker_instance_id":before.tracker_instance_id,"project_id":before.tracker_project_id},
        "name":"Duplicate environment","create":false});
    let duplicate = http(
        app,
        "POST",
        &format!(
            "/api/v1/projects/{}/development-workspaces",
            before.project_id
        ),
        Some(PROJECT_OWNER),
        registration,
    )
    .await;
    assert_eq!(duplicate.0, StatusCode::CONFLICT, "{duplicate:?}");
    assert_eq!(
        duplicate.1["error"]["message"],
        "workspace_environment_already_owned"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM development_workspaces WHERE environment_id=$1"
        )
        .bind(before.environment_id)
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    let begin = Uuid::new_v4();
    let (status,reply)=http(app,"POST",&path,Some(PROJECT_OWNER),json!({"operation_id":begin,"expected_version":before.version,"command":{"action":"begin_session","task":data["task"]}})).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, begin).await.unwrap();
            if row.state == "succeeded" {
                break;
            }
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let held = store::workspace(pool, workspace).await.unwrap();
    let denied = http(
        app,
        "POST",
        &path,
        Some(PROJECT_OWNER),
        request(held.version),
    )
    .await;
    assert_eq!(denied.0, StatusCode::CONFLICT, "{denied:?}");
    assert_eq!(denied.1["error"]["message"], "workspace_has_active_session");
    let end = Uuid::new_v4();
    assert_eq!(http(app,"POST",&path,Some(PROJECT_OWNER),json!({"operation_id":end,"expected_version":held.version,"command":{"action":"end_session","session_id":begin}})).await.0,StatusCode::OK);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, end).await.unwrap();
            if row.state == "succeeded" {
                break;
            }
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let body = request(store::workspace(pool, workspace).await.unwrap().version);
    let (status, accepted) = http(app, "POST", &path, Some(PROJECT_OWNER), body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["state"], "succeeded");
    assert_eq!(
        http(app, "POST", &path, Some(PROJECT_OWNER), body).await.1,
        accepted
    );
    let after = store::workspace(pool, workspace).await.unwrap();
    let recipes_hash = store::request_hash(&recipes).unwrap();
    assert_eq!(after.recipes_hash.as_deref(), Some(recipes_hash.as_str()));
    assert_eq!(accepted["result"]["recipesHash"], recipes_hash);
    assert_eq!(
        (
            after.id,
            after.environment_id,
            after.repository_id,
            after.target_id,
            after.tracker_instance_id,
            after.tracker_project_id
        ),
        (
            before.id,
            before.environment_id,
            before.repository_id,
            before.target_id,
            before.tracker_instance_id,
            before.tracker_project_id
        )
    );
    assert_eq!(after.catalog_target_id, next);
    assert_eq!(after.preparation, "unprepared");
    assert_eq!(after.local_preparation, json!({}));
    assert_eq!(after.observation, before.observation);
    assert_eq!(after.desired_runtime, before.desired_runtime);
    assert_eq!(
        http(
            app,
            "GET",
            &format!("{path}/{old_operation}"),
            Some(TOKEN),
            json!(null)
        )
        .await
        .1,
        old_http.1
    );
    let old = store::operation(pool, workspace, old_operation)
        .await
        .unwrap();
    assert_eq!(http(app,"POST",&path,Some(TOKEN),json!({"operation_id":old.id,"expected_version":old.expected_version,"command":old.request})).await.1,old_http.1);
    let begin = Uuid::new_v4();
    assert_eq!(http(app,"POST",&path,Some(TOKEN),json!({"operation_id":begin,"expected_version":after.version,"command":{"action":"begin_session","task":data["task"]}})).await.0,StatusCode::OK);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, begin).await.unwrap();
            if row.state == "succeeded" {
                break;
            }
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let checkout = std::path::Path::new(data["checkout"].as_str().unwrap());
    let head = git(checkout, None, &["rev-parse", "HEAD"]).await;
    exercise(
        app,
        pool,
        workspace,
        data,
        auxiliary,
        &head,
        Some("adopted-unit"),
    )
    .await;
    let end = Uuid::new_v4();
    let version = store::workspace(pool, workspace).await.unwrap().version;
    assert_eq!(http(app,"POST",&path,Some(TOKEN),json!({"operation_id":end,"expected_version":version,"command":{"action":"end_session","session_id":begin}})).await.0,StatusCode::OK);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let row = store::operation(pool, workspace, end).await.unwrap();
            if row.state == "succeeded" {
                break;
            }
            assert!(
                !matches!(row.state.as_str(), "failed" | "unknown"),
                "{:?}",
                row.result
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    eprintln!("FORGE_PROFILE_ADOPTION=verified");
}
