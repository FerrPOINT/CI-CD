//! Create or replay a pipeline in the same transaction as its plan and queue.

use crate::api::{ApiError, sdlc_workspace::task_pipeline};
use cicd_infra::pipelines::{self, Pipeline, trigger as store};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::path::Path as FsPath;
use uuid::Uuid;

mod recipe;
use recipe::{build_pipeline_plan_snapshot, parse_pipeline_config};

pub(crate) const PIPELINE_TRIGGER_SOURCE_API: &str = "api";
pub(crate) const PIPELINE_TRIGGER_SOURCE_GIT_PUSH: &str = "git-push";
pub(crate) const PIPELINE_TRIGGER_SOURCE_SCHEDULE: &str = "schedule";

#[derive(Debug)]
pub(crate) struct PipelineTriggerOutcome {
    pub(crate) pipeline: Pipeline,
    pub(crate) replayed: bool,
}

pub(crate) async fn create_pipeline_with_vars_idempotent(
    pool: &PgPool,
    project_id: Uuid,
    git_ref: String,
    variables: serde_json::Value,
    source: &str,
    idempotency_key: Option<&str>,
    git_root: &FsPath,
) -> Result<PipelineTriggerOutcome, ApiError> {
    create_pipeline_bound(
        pool,
        project_id,
        git_ref,
        variables,
        source,
        idempotency_key,
        git_root,
        None,
        None,
        None,
    )
    .await
}

pub(crate) async fn create_pipeline_at_commit(
    pool: &PgPool,
    project_id: Uuid,
    git_ref: String,
    source: &str,
    key: &str,
    git_root: &FsPath,
    sha: &str,
) -> Result<PipelineTriggerOutcome, ApiError> {
    create_pipeline_bound(
        pool,
        project_id,
        git_ref,
        serde_json::json!({}),
        source,
        Some(key),
        git_root,
        None,
        Some(sha),
        None,
    )
    .await
}

/// Private published-recipe adapter. Existing parsing, owner confirmation,
/// immutable plan, admission, queue and original-key receipts remain canonical.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_development_pipeline(
    pool: &PgPool,
    configuration: Uuid,
    commit: &str,
    recipe: &str,
    mut variables: serde_json::Value,
    key: &str,
    git_root: &FsPath,
) -> Result<PipelineTriggerOutcome, ApiError> {
    variables["workspace_recipe_hash"] = serde_json::json!(sha256_hex(recipe.as_bytes()));
    create_pipeline_bound(
        pool,
        configuration,
        commit.to_owned(),
        variables,
        "development-workspace",
        Some(key),
        git_root,
        None,
        Some(commit),
        Some(recipe),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_pipeline_bound(
    pool: &PgPool,
    project_id: Uuid,
    git_ref: String,
    variables: serde_json::Value,
    source: &str,
    idempotency_key: Option<&str>,
    git_root: &FsPath,
    task: Option<&task_pipeline::Submission>,
    expected_commit: Option<&str>,
    workspace_recipe: Option<&str>,
) -> Result<PipelineTriggerOutcome, ApiError> {
    let developer_origin = workspace_recipe.is_some()
        && source == "development-workspace"
        && crate::development_workspaces::machine::creation_allowed(&variables);
    let human_origin =
        crate::pipeline_authority::require_creation(task.is_some() || developer_origin)?;
    crate::repository_catalog::require_project_writable(pool, project_id).await?;
    let storage_name =
        crate::repository_catalog::local_storage_for_project(pool, project_id).await?;
    // Never clone here: this path is called by post-receive and must return
    // before git-receive-pack finishes. Local config is read from the bare repo.
    let commit_sha = if let Some(sha) = expected_commit {
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiError::bad_request("invalid_push_commit"));
        }
        Some(
            resolve_commit_sha(storage_name.as_deref(), sha, git_root)
                .await
                .ok_or_else(|| ApiError::conflict("push_commit_unavailable"))?,
        )
    } else {
        resolve_commit_sha(storage_name.as_deref(), &git_ref, git_root).await
    };
    let fingerprint = crate::delegated_credentials::trigger_fingerprint(
        task_trigger_fingerprint(&git_ref, &variables, task.map(|s| (s.subject, &s.intent))),
        task.and_then(|s| s.delegated.as_ref()),
    )?;
    // Git push keys already include the exact event SHA. Preserve the historical
    // fingerprint so recovery also replays receipts created before this release.
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let deployment = if matches!(source, "deployment-approval" | "deployment-rollback") {
        let id = variables
            .get("deployment_id")
            .and_then(|v| v.as_str())
            .and_then(|v| Uuid::parse_str(v).ok())
            .ok_or_else(|| ApiError::conflict("deployment operation identity missing"))?;
        let canceled = store::lock_deployment_cancellation(&mut tx, id, project_id)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if canceled {
            return Err(ApiError::conflict(
                "deployment cancellation already accepted",
            ));
        }
        Some(id)
    } else {
        None
    };

    if let Some(idempotency_key) = idempotency_key {
        store::lock_trigger(&mut tx, project_id, source, idempotency_key)
            .await
            .map_err(ApiError::internal)?;
        if let Some((pipeline_id, existing_fingerprint)) =
            store::find_trigger(&mut tx, project_id, source, idempotency_key)
                .await
                .map_err(ApiError::internal)?
        {
            if existing_fingerprint != fingerprint {
                return Err(ApiError::conflict(
                    "idempotency key was already used for a different pipeline trigger",
                ));
            }
            if let Some(task) = task.filter(|task| task.delegated.is_some()) {
                let until = task_pipeline::verify_submission(&mut tx, project_id, task).await?;
                if until.is_some_and(|until| std::time::Instant::now() >= until) {
                    return Err(ApiError::conflict(
                        "Current admission expired during replay",
                    ));
                }
            }
            crate::pipeline_authority::replay(&mut tx, pipeline_id, human_origin).await?;
            let pipeline = pipelines::fetch_pipeline_on(&mut tx, pipeline_id)
                .await
                .map_err(ApiError::internal)?;
            if let Some(deployment) = deployment {
                if !store::link_deployment(&mut tx, deployment, pipeline.id)
                    .await
                    .map_err(ApiError::internal)?
                {
                    return Err(ApiError::conflict(
                        "deployment pipeline publication conflict",
                    ));
                }
            }
            tx.commit().await.map_err(ApiError::internal)?;
            return Ok(PipelineTriggerOutcome {
                pipeline,
                replayed: true,
            });
        }
    }

    let publication = if source == "deployment-approval" {
        let operation = variables
            .get("deployment_id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok());
        store::stand_publication(&mut tx, operation, project_id)
            .await
            .map_err(ApiError::internal)?
    } else {
        None
    };
    let rollback_config = if matches!(source, "deployment-rollback" | "deployment-approval")
        && variables
            .get("rollback_of_deployment_id")
            .is_some_and(|value| !value.is_null())
    {
        let operation = variables
            .get("deployment_id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok());
        store::rollback_recipe(&mut tx, operation, project_id)
            .await
            .map_err(ApiError::internal)?
    } else {
        None
    };
    let (config_source, raw_config) = if let Some((environment, publication_id, sha, target)) =
        publication
    {
        if commit_sha.as_deref() != Some(sha.as_str()) {
            return Err(ApiError::conflict(
                "Stand release commit differs from its approved input",
            ));
        }
        let target: cicd_domain::helm_deploy::KubernetesTarget = serde_json::from_value(target)
            .map_err(|_| ApiError::conflict("Invalid stand target"))?;
        target.validate().map_err(ApiError::conflict)?;
        let recipe = json!({"version":1,"jobs":{"deploy":{"helm_deploy":{
            "environment_id":environment,"source_pipeline_id":publication_id,
            "images":target.publication_images,"receipt_artifact":".forge-output/release-receipt.json"
        }}}});
        ("repository", recipe.to_string())
    } else if let Some(recipe) = rollback_config {
        ("repository", recipe)
    } else if let Some(recipe) = workspace_recipe {
        ("development_workspace", recipe.to_owned())
    } else {
        let sha = commit_sha.as_deref().ok_or_else(|| {
            ApiError::conflict("Pipeline recipe requires a resolved local commit")
        })?;
        let recipe = read_local_forge_ci_config(storage_name.as_deref(), sha, git_root).await?;
        ("repository", recipe)
    };
    let mut parsed_config =
        parse_pipeline_config(Some(&raw_config)).map_err(ApiError::bad_request)?;
    if matches!(source, "deployment-rollback" | "deployment-approval")
        && variables
            .get("rollback_of_deployment_id")
            .is_some_and(|v| !v.is_null())
    {
        let operation = variables
            .get("deployment_id")
            .and_then(|v| v.as_str())
            .and_then(|v| Uuid::parse_str(v).ok())
            .ok_or_else(|| ApiError::conflict("Rollback operation identity missing"))?;
        let target = store::rollback_environment(&mut tx, operation, project_id)
            .await
            .map_err(ApiError::internal)?;
        if let Some(environment) = target {
            parsed_config
                .helm_rollback_only(environment)
                .map_err(ApiError::conflict)?;
        }
    }
    if (parsed_config.has_image_build() || parsed_config.has_workspace_deploy()) && task.is_none() {
        return Err(ApiError::bad_request(
            "image_build/workspace_deploy доступны только для авторизованного task pipeline",
        ));
    }
    if parsed_config.has_workspace_deploy()
        && task.is_some_and(|submission| {
            submission.intent.role != cicd_domain::sdlc_workspace::WorkspaceRole::Devops
        })
    {
        return Err(ApiError::bad_request(
            "workspace_deploy требует текущий DevOps task intent",
        ));
    }
    let plan_snapshot = build_pipeline_plan_snapshot(
        &git_ref,
        commit_sha.as_deref(),
        config_source,
        raw_config,
        &parsed_config,
    );
    let task_until = if let Some(task) = task {
        store::lock_task_operation(&mut tx, project_id, &task.intent.operation_key)
            .await
            .map_err(ApiError::internal)?;
        if commit_sha.as_deref() != Some(task.intent.source_commit.as_str())
            || git_ref != task.intent.source_commit
            || config_source != "repository"
            || parsed_config
                .stages
                .iter()
                .flat_map(|s| &s.jobs)
                .any(|j| j.manual || !j.required_tags.is_empty())
        {
            return Err(ApiError::conflict(
                "Task pipeline требует exact repository SHA и embedded jobs",
            ));
        }
        let conflict =
            store::task_operation_exists(&mut tx, project_id, &task.intent.operation_key)
                .await
                .map_err(ApiError::internal)?;
        if conflict {
            return Err(ApiError::conflict("Task operation key уже занят"));
        }
        task_pipeline::verify_submission(&mut tx, project_id, task).await?
    } else {
        None
    };

    let pipeline = store::insert_pipeline(
        &mut tx,
        project_id,
        &git_ref,
        commit_sha.as_deref(),
        &variables,
    )
    .await
    .map_err(ApiError::internal)?;
    crate::pipeline_authority::record(
        &mut tx,
        pipeline.id,
        human_origin,
        source.starts_with("deployment-") || source == PIPELINE_TRIGGER_SOURCE_SCHEDULE,
    )
    .await?;
    if developer_origin {
        crate::development_workspaces::machine::bind_pipeline(&mut tx, &variables, pipeline.id)
            .await?;
    }
    store::insert_plan(&mut tx, pipeline.id, &plan_snapshot)
        .await
        .map_err(ApiError::internal)?;
    let preparation_job = store::insert_initial_jobs(&mut tx, pipeline.id, &parsed_config.stages)
        .await
        .map_err(ApiError::internal)?;
    if let Some(task) = task {
        let job =
            preparation_job.ok_or_else(|| ApiError::conflict("Task pipeline не содержит jobs"))?;
        if let Some(stored) = &task.delegated {
            crate::store::sdlc_workspace::append_delegated_task_pipeline(
                &mut tx,
                pipeline.id,
                project_id,
                &stored.value()?,
                job,
                &task.intent,
            )
            .await
            .map_err(ApiError::internal)?;
        } else {
            crate::store::sdlc_workspace::append_task_pipeline(
                &mut tx,
                pipeline.id,
                project_id,
                task.subject,
                task.token.ok_or_else(ApiError::forbidden)?,
                job,
                &task.intent,
            )
            .await
            .map_err(ApiError::internal)?;
        }
    }
    if let Some(idempotency_key) = idempotency_key {
        store::insert_trigger(
            &mut tx,
            project_id,
            source,
            idempotency_key,
            &fingerprint,
            pipeline.id,
        )
        .await
        .map_err(ApiError::internal)?;
    }
    if let Some(deployment) = deployment {
        if !store::link_deployment(&mut tx, deployment, pipeline.id)
            .await
            .map_err(ApiError::internal)?
        {
            return Err(ApiError::conflict(
                "deployment pipeline publication conflict",
            ));
        }
    }
    if task_until.is_some_and(|until| std::time::Instant::now() >= until) {
        return Err(ApiError::conflict("Допуск истёк до enqueue commit"));
    }
    tx.commit().await.map_err(ApiError::internal)?;
    crate::dispatch_signal::notify_runner_work_available();
    Ok(PipelineTriggerOutcome {
        pipeline,
        replayed: false,
    })
}

pub(crate) fn pipeline_trigger_fingerprint(git_ref: &str, variables: &serde_json::Value) -> String {
    let payload = serde_json::json!({
        "git_ref": git_ref,
        "variables": variables,
    });
    sha256_hex(&serde_json::to_vec(&payload).unwrap_or_default())
}

pub(crate) fn task_trigger_fingerprint(
    git_ref: &str,
    variables: &serde_json::Value,
    task: Option<(Uuid, &cicd_domain::sdlc_workspace::TaskWorkspaceIntent)>,
) -> String {
    let legacy = pipeline_trigger_fingerprint(git_ref, variables);
    match task {
        None => legacy,
        Some((subject, intent)) => sha256_hex(
            &serde_json::to_vec(&serde_json::json!({
                "legacy_fingerprint": legacy, "subject":subject, "task_intent":intent
            }))
            .expect("typed task intent serialization"),
        ),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Reads the required recipe from the resolved commit in a local bare repository.
async fn read_local_forge_ci_config(
    storage_name: Option<&str>,
    commit: &str,
    git_root: &FsPath,
) -> Result<String, ApiError> {
    let name = storage_name
        .and_then(|name| crate::git_host::validate_repo_name(name).ok())
        .ok_or_else(|| ApiError::conflict("Pipeline recipe requires a local repository"))?;
    let bare_path = git_root.join(format!("{name}.git"));
    let output = tokio::process::Command::new("git")
        .arg(format!("--git-dir={}", bare_path.display()))
        .args(["show", &format!("{commit}:.forge-ci.yml")])
        .output()
        .await
        .map_err(|_| ApiError::service_unavailable("Git recipe read unavailable"))?;
    if !output.status.success() {
        return Err(ApiError::conflict(
            "Required .forge-ci.yml is unavailable at the selected commit",
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|_| ApiError::bad_request(".forge-ci.yml must be UTF-8"))
}

/// Resolves a ref to a commit sha in the local bare repo (best-effort).
async fn resolve_commit_sha(
    storage_name: Option<&str>,
    git_ref: &str,
    git_root: &FsPath,
) -> Option<String> {
    let name = crate::git_host::validate_repo_name(storage_name?).ok()?;
    let bare_path = git_root.join(format!("{name}.git"));
    if !bare_path.is_dir() {
        return None;
    }
    let output = tokio::process::Command::new("git")
        .arg(format!("--git-dir={}", bare_path.display()))
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{git_ref}^{{commit}}"),
        ])
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = std::str::from_utf8(&output.stdout).ok()?.trim();
    (matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| sha.to_owned())
}
