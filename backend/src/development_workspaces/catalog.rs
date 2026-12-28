//! Published owner catalog. Public requests select UUIDs, never paths or commands.

use crate::api::{ApiError, AppState};
use cicd_domain::development_workspace::SelectedSource;
use cicd_domain::helm_deploy::HelmDeploySpec;
use pdlc_shared::space_access::SpaceRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgExecutor;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceRepository {
    pub key: String,
    pub repository_id: Uuid,
    pub clone_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DevelopmentWorkspaceTargetChoice)]
pub struct TargetChoice {
    pub id: Uuid,
    pub repository_id: Uuid,
    pub configuration_id: Option<Uuid>,
    pub profile_id: Uuid,
    pub environment_id: Uuid,
    pub environment_hash: String,
    pub name: String,
    pub kind: String,
    pub public_origin: Option<String>,
    pub profile_hash: String,
    pub profile: Value,
    pub repositories: Vec<SourceRepository>,
}

pub(crate) fn root(state: &AppState) -> Result<&Path, ApiError> {
    state
        .config
        .development_workspaces
        .catalog_root
        .as_deref()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| ApiError::service_unavailable("workspace_catalog_not_configured"))
}

pub(crate) fn read_json(root: &Path, path: &Path) -> Result<Value, ApiError> {
    let base = root
        .canonicalize()
        .map_err(|_| ApiError::service_unavailable("workspace_catalog_unavailable"))?;
    let canonical = path.canonicalize().map_err(|_| ApiError::not_found())?;
    let metadata = std::fs::symlink_metadata(path).map_err(|_| ApiError::not_found())?;
    if !canonical.starts_with(base)
        || metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > 256 * 1024
    {
        return Err(ApiError::service_unavailable(
            "workspace_catalog_identity_invalid",
        ));
    }
    let data = std::fs::read(path)
        .map_err(|_| ApiError::service_unavailable("workspace_catalog_unavailable"))?;
    serde_json::from_slice(&data)
        .map_err(|_| ApiError::service_unavailable("workspace_catalog_invalid"))
}

pub(crate) fn target_path(root: &Path, id: Uuid, file: &str) -> PathBuf {
    root.join("targets").join(id.to_string()).join(file)
}

fn read_recipes(root: &Path, id: Uuid, profile_hash: &str) -> Result<Value, ApiError> {
    let recipes = read_json(root, &target_path(root, id, "recipes.json"))?;
    if recipes["profileHash"] != profile_hash || !recipes["recipes"].is_object() {
        return Err(ApiError::conflict("workspace_recipe_profile_mismatch"));
    }
    Ok(recipes)
}

pub(super) fn accepted_recipes_hash(
    state: &AppState,
    choice: &TargetChoice,
) -> Result<String, ApiError> {
    let recipes = read_recipes(root(state)?, choice.id, &choice.profile_hash)?;
    if choice.profile.get("requiredDeveloperChecks").is_some() {
        validate_developer_checks(&choice.profile, &choice.profile_hash, &recipes)?;
    }
    cicd_infra::development_workspace::request_hash(&recipes).map_err(super::error)
}

fn require_accepted_recipes(recipes: &Value, expected: Option<&str>) -> Result<(), ApiError> {
    let expected =
        expected.ok_or_else(|| ApiError::conflict("workspace_recipes_adoption_required"))?;
    if cicd_infra::development_workspace::request_hash(recipes).map_err(super::error)? != expected {
        return Err(ApiError::conflict("workspace_published_recipes_changed"));
    }
    Ok(())
}

pub(crate) fn target(state: &AppState, id: Uuid) -> Result<TargetChoice, ApiError> {
    let root = root(state)?;
    let choice: TargetChoice =
        serde_json::from_value(read_json(root, &target_path(root, id, "public.json"))?)
            .map_err(|_| ApiError::service_unavailable("workspace_public_target_invalid"))?;
    let hash = cicd_infra::development_workspace::request_hash(&choice.profile)
        .map_err(|_| ApiError::service_unavailable("workspace_profile_invalid"))?;
    if choice.id != id
        || choice.repository_id.is_nil()
        || choice.profile_id.is_nil()
        || choice.environment_id.is_nil()
        || choice.profile["apiVersion"] != "pdlc.dev/workspace/v1"
        || choice.profile_hash != hash
        || !matches!(choice.kind.as_str(), "existing" | "template")
    {
        return Err(ApiError::service_unavailable(
            "workspace_profile_identity_mismatch",
        ));
    }
    let keys: std::collections::BTreeSet<_> = choice.profile["repositories"]
        .as_array()
        .ok_or_else(|| ApiError::conflict("workspace_profile_repositories_missing"))?
        .iter()
        .filter_map(|item| item["key"].as_str())
        .collect();
    let supplied: std::collections::BTreeSet<_> = choice
        .repositories
        .iter()
        .map(|item| item.key.as_str())
        .collect();
    if keys != supplied
        || supplied.len() != choice.repositories.len()
        || !choice
            .repositories
            .iter()
            .any(|repo| repo.repository_id == choice.repository_id)
    {
        return Err(ApiError::conflict(
            "workspace_profile_repository_bindings_invalid",
        ));
    }
    if let Some(origin) = &choice.public_origin {
        let url = reqwest::Url::parse(origin)
            .map_err(|_| ApiError::conflict("workspace_public_origin_invalid"))?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(ApiError::conflict("workspace_public_origin_invalid"));
        }
    }
    let public_git_origin = crate::repository_catalog::public_git_origin().ok();
    for repository in &choice.repositories {
        if repository.checkout_path.is_some() {
            return Err(ApiError::conflict(
                "workspace_catalog_checkout_path_reserved",
            ));
        }
        let url = reqwest::Url::parse(&repository.clone_url)
            .map_err(|_| ApiError::conflict("workspace_clone_url_invalid"))?;
        if repository.repository_id.is_nil() || !valid_clone_url(&url, public_git_origin.as_ref()) {
            return Err(ApiError::conflict("workspace_clone_url_invalid"));
        }
    }
    Ok(choice)
}

fn valid_clone_url(url: &reqwest::Url, public_git_origin: Option<&reqwest::Url>) -> bool {
    let allowed_transport = matches!(url.scheme(), "https" | "ssh")
        || url.scheme() == "http"
            && public_git_origin.is_some_and(|origin| origin.origin() == url.origin());
    allowed_transport
        && url.has_host()
        && url.password().is_none()
        && (url.username().is_empty() || url.scheme() == "ssh" && url.username() == "git")
        && url.query().is_none()
        && url.fragment().is_none()
}

pub(super) struct ProjectSourceGroup {
    pub(super) id: Uuid,
    pub(super) space: SpaceRef,
    slug: String,
}

pub(super) async fn project_source_group(
    db: impl PgExecutor<'_>,
    primary: Uuid,
) -> Result<ProjectSourceGroup, crate::space_admission::CatalogError> {
    use crate::space_admission::CatalogError;

    let (id, slug, registry_instance_id, space_id) = sqlx::query_as(
        "SELECT g.id,g.slug,c.registry_instance_id,c.space_id
         FROM repository_catalog r
         JOIN git_groups g ON g.id=r.group_id
         JOIN forge_space_catalog c ON c.group_id=r.group_id
         WHERE r.id=$1 AND r.kind='hosted' AND r.ready AND c.state='active'
         FOR SHARE OF c",
    )
    .bind(primary)
    .fetch_optional(db)
    .await?
    .ok_or(CatalogError::Forbidden)?;
    Ok(ProjectSourceGroup {
        id,
        space: SpaceRef {
            registry_instance_id,
            space_id,
        },
        slug,
    })
}

type AttachedSource = (Uuid, String, String, bool);

/// Tracker owns project membership; the group owns the repository's Space.
pub(super) async fn project_sources(
    db: impl PgExecutor<'_>,
    group: &ProjectSourceGroup,
    repository_ids: &BTreeSet<Uuid>,
    profile: &Value,
    configured: &[SourceRepository],
) -> Result<Vec<SourceRepository>, ApiError> {
    if repository_ids.len() > 16 {
        return Err(ApiError::conflict(
            "workspace_project_source_limit_exceeded",
        ));
    }
    let attached = sqlx::query_as::<_, AttachedSource>(
        "SELECT id,slug,kind,ready FROM repository_catalog WHERE group_id=$1 AND id=ANY($2)
         ORDER BY slug,id",
    )
    .bind(group.id)
    .bind(repository_ids.iter().copied().collect::<Vec<_>>())
    .fetch_all(db)
    .await
    .map_err(ApiError::internal)?;
    if attached.len() != repository_ids.len() {
        return Err(ApiError::conflict(
            "workspace_project_repository_bindings_invalid",
        ));
    }
    checkout_sources(&group.slug, profile, configured, attached, |group, slug| {
        crate::repository_catalog::public_git_url(group, slug).map_err(ApiError::from)
    })
}

fn checkout_sources(
    group: &str,
    profile: &Value,
    configured: &[SourceRepository],
    attached: Vec<AttachedSource>,
    clone_url: impl Fn(&str, &str) -> Result<String, ApiError>,
) -> Result<Vec<SourceRepository>, ApiError> {
    let invalid = || ApiError::conflict("workspace_project_repository_bindings_invalid");
    if attached.len() > 16 {
        return Err(ApiError::conflict(
            "workspace_project_source_limit_exceeded",
        ));
    }
    let paths = profile["repositories"].as_array().ok_or_else(invalid)?;
    let mut remaining = configured
        .iter()
        .map(|repo| repo.repository_id)
        .collect::<BTreeSet<_>>();
    if remaining.len() != configured.len() {
        return Err(invalid());
    }
    let mut keys = BTreeSet::new();
    let mut directories = BTreeSet::<String>::new();
    let mut sources = Vec::new();
    for (id, slug, kind, ready) in attached {
        if !ready || kind != "hosted" {
            return Err(ApiError::conflict(
                "workspace_project_repository_not_hosted_or_ready",
            ));
        }
        let (key, path) = match configured.iter().find(|repo| repo.repository_id == id) {
            Some(configured) => {
                remaining.remove(&id);
                let path = paths
                    .iter()
                    .find(|repo| repo["key"] == configured.key)
                    .and_then(|repo| repo["path"].as_str())
                    .ok_or_else(invalid)?;
                (configured.key.clone(), path.to_owned())
            }
            None => (
                format!("repo-{}", id.simple()),
                format!("repositories/{group}/{slug}"),
            ),
        };
        let directory = path.to_ascii_lowercase();
        if !keys.insert(key.clone())
            || directories.iter().any(|existing| {
                let existing = Path::new(existing);
                let next = Path::new(&directory);
                existing.starts_with(next) || next.starts_with(existing)
            })
        {
            return Err(invalid());
        }
        directories.insert(directory);
        sources.push(SourceRepository {
            key,
            repository_id: id,
            clone_url: clone_url(group, &slug)?,
            checkout_path: Some(path),
        });
    }
    if !remaining.is_empty() || sources.is_empty() {
        return Err(invalid());
    }
    Ok(sources)
}

pub(super) fn require_source_bindings(
    bindings: &[SourceRepository],
    sources: &[SelectedSource],
) -> Result<(), ApiError> {
    if bindings.len() != sources.len()
        || sources.iter().any(|source| {
            !bindings.iter().any(|binding| {
                binding.key == source.key && binding.repository_id == source.repository_id
            })
        })
    {
        return Err(ApiError::conflict("workspace_source_bindings_mismatch"));
    }
    Ok(())
}

pub(crate) fn choices(
    state: &AppState,
    repository: Uuid,
    configuration: Uuid,
) -> Result<Vec<TargetChoice>, ApiError> {
    let entries = std::fs::read_dir(root(state)?.join("targets"))
        .map_err(|_| ApiError::service_unavailable("workspace_catalog_unavailable"))?;
    let mut choices = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= 256 {
            return Err(ApiError::service_unavailable("workspace_catalog_limit"));
        }
        let entry =
            entry.map_err(|_| ApiError::service_unavailable("workspace_catalog_unavailable"))?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|value| Uuid::parse_str(value).ok())
        else {
            continue;
        };
        let choice = target(state, id)?;
        if choice.repository_id == repository
            && choice.configuration_id.is_none_or(|id| id == configuration)
        {
            accepted_recipes_hash(state, &choice)?;
            choices.push(choice);
        }
    }
    choices.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    Ok(choices)
}

/// Freeze the owner-published execution inputs before accepting a mutation.
/// Original-key readback happens before this function; catalog changes cannot
/// silently change an accepted command or prevent reading its stored result.
pub(crate) async fn operation_plan(
    state: &AppState,
    connection: &mut sqlx::PgConnection,
    workspace: &cicd_infra::development_workspace::Workspace,
    action: &cicd_domain::development_workspace::WorkspaceAction,
) -> Result<Value, ApiError> {
    use cicd_domain::development_workspace::WorkspaceAction;
    if matches!(
        action,
        WorkspaceAction::BeginSession { .. }
            | WorkspaceAction::EndSession { .. }
            | WorkspaceAction::RecoverSession { .. }
            | WorkspaceAction::Close {}
            | WorkspaceAction::ConvertToStand {}
    ) {
        return Ok(serde_json::json!({}));
    }
    if super::repository_workspace::repository_profile(&workspace.profile) {
        return super::repository_workspace::operation_plan(state, connection, workspace, action)
            .await;
    }
    if let WorkspaceAction::AdoptProfile { catalog_target_id } = action {
        let previous = target(state, workspace.catalog_target_id)?;
        let choice = target(state, *catalog_target_id)?;
        let root = root(state)?;
        let current_runtime = read_json(
            root,
            &runtime_path(root, workspace.target_id, workspace.catalog_target_id),
        )?;
        let selected_runtime =
            read_json(root, &runtime_path(root, workspace.target_id, choice.id))?;
        validate_adoption(
            workspace,
            &previous,
            &choice,
            &current_runtime,
            &selected_runtime,
        )?;
        let recipes_hash = accepted_recipes_hash(state, &choice)?;
        return Ok(
            serde_json::json!({"profileAdoption":{"previous":previous,"target":choice,
            "runtimeHash":cicd_infra::development_workspace::request_hash(&current_runtime).map_err(super::error)?},
            "catalogHash":cicd_infra::development_workspace::request_hash(&serde_json::to_value(&choice).map_err(|_|ApiError::conflict("workspace_profile_invalid"))?).map_err(super::error)?,
            "profileHash":choice.profile_hash,"recipesHash":recipes_hash}),
        );
    }
    let choice = target(state, workspace.catalog_target_id)?;
    let value = serde_json::to_value(&choice)
        .map_err(|_| ApiError::internal_with_message("workspace_catalog_encoding_failed"))?;
    let hash = cicd_infra::development_workspace::request_hash(&value).map_err(super::error)?;
    if hash != workspace.catalog_hash
        || choice.profile != workspace.profile
        || choice.environment_id != workspace.environment_id
    {
        return Err(ApiError::conflict("workspace_published_catalog_changed"));
    }
    let root = root(state)?;
    let mut plan = serde_json::json!({"catalogHash":hash,"profileHash":workspace.profile_hash,"repositories":choice.repositories});
    if matches!(action, WorkspaceAction::Create {}) {
        plan["creation"] = read_json(
            root,
            &target_path(root, workspace.catalog_target_id, "create.json"),
        )?;
        return Ok(plan);
    }
    if matches!(
        action,
        WorkspaceAction::Register {}
            | WorkspaceAction::Observe {}
            | WorkspaceAction::Start {}
            | WorkspaceAction::Stop {}
    ) {
        let path = runtime_path(root, workspace.target_id, workspace.catalog_target_id);
        let runtime = read_json(root, &path)?;
        if runtime["id"] != workspace.target_id.to_string() {
            return Err(ApiError::conflict("workspace_runtime_identity_changed"));
        }
        plan["runtimeHash"] = serde_json::json!(
            cicd_infra::development_workspace::request_hash(&runtime).map_err(super::error)?
        );
        return Ok(plan);
    }
    let recipes = read_recipes(root, workspace.catalog_target_id, &workspace.profile_hash)?;
    require_accepted_recipes(&recipes, workspace.recipes_hash.as_deref())?;
    let recipe = match action {
        WorkspaceAction::Prepare { .. } => "prepare",
        WorkspaceAction::Build { .. } => "build",
        WorkspaceAction::Check { recipe, .. } => recipe,
        _ => return Err(ApiError::bad_request("unsupported_workspace_action")),
    };
    let check = workspace.profile["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|item| item["key"] == recipe));
    if recipe != "prepare"
        && (check.is_none() || check.is_some_and(|item| item["executor"] == "interactive-browser"))
    {
        return Err(ApiError::conflict("workspace_recipe_not_executable"));
    }
    if check.is_some_and(|item| item["requiresRuntime"] == true)
        && (workspace.runtime != "running" || workspace.desired_runtime != "running")
    {
        return Err(ApiError::conflict("workspace_runtime_required"));
    }
    let pipeline = recipes["recipes"]
        .get(recipe)
        .ok_or_else(|| ApiError::conflict("workspace_recipe_not_published"))?;
    if pipeline.get("base_resource_rollout").is_some() {
        let target = super::base_delivery::recipe(
            check.ok_or_else(|| ApiError::conflict("workspace_recipe_not_executable"))?,
            pipeline,
        )?;
        plan["recipe"] = serde_json::json!(recipe);
        plan["recipeHash"] = serde_json::json!(
            cicd_infra::development_workspace::request_hash(pipeline).map_err(super::error)?
        );
        plan["baseResourceTarget"] = serde_json::to_value(target)
            .map_err(|_| ApiError::conflict("workspace_base_delivery_identity_invalid"))?;
        super::base_delivery::require_action(action, &plan, &workspace.profile)?;
        return Ok(plan);
    }
    validate_recipe(&workspace.profile, recipe, pipeline)?;
    if pipeline["version"] != 1
        || pipeline["jobs"]
            .as_object()
            .is_none_or(|jobs| jobs.is_empty())
    {
        return Err(ApiError::conflict("workspace_published_pipeline_invalid"));
    }
    let source_pipeline_id = match action {
        WorkspaceAction::Check {
            source_pipeline_id, ..
        } => *source_pipeline_id,
        _ => None,
    };
    let mut pipeline = pipeline.clone();
    let jobs = pipeline["jobs"]
        .as_object_mut()
        .ok_or_else(|| ApiError::conflict("workspace_published_pipeline_invalid"))?;
    let mut delivery_job = None;
    for (name, job) in jobs.iter() {
        if let Some(deployment) = job.get("helm_deploy") {
            if deployment.get("source_pipeline_id").is_some()
                || (delivery_job.is_some() && source_pipeline_id.is_some())
            {
                return Err(ApiError::conflict(
                    "workspace_recipe_invalid_source_pipeline_input",
                ));
            }
            delivery_job = Some(name.clone());
        }
    }
    if let Some(id) = source_pipeline_id {
        let name = delivery_job
            .filter(|_| check.is_some_and(|item| item["executor"] == "forge-delivery"))
            .ok_or_else(|| {
                ApiError::bad_request("workspace_recipe_does_not_accept_source_pipeline")
            })?;
        if jobs
            .iter()
            .any(|(key, job)| key != &name && job.get("image_publish").is_none())
        {
            return Err(ApiError::conflict(
                "workspace_recipe_requires_non_publication_jobs",
            ));
        }
        let mut delivery = jobs
            .remove(&name)
            .ok_or_else(|| ApiError::conflict("workspace_published_pipeline_invalid"))?;
        let job = delivery
            .as_object_mut()
            .ok_or_else(|| ApiError::conflict("workspace_published_pipeline_invalid"))?;
        job.remove("needs");
        let deployment = job
            .get_mut("helm_deploy")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| ApiError::conflict("workspace_published_pipeline_invalid"))?;
        deployment.insert("source_pipeline_id".into(), serde_json::json!(id));
        jobs.clear();
        jobs.insert(name, delivery);
    }
    plan["recipe"] = serde_json::json!(recipe);
    plan["recipeHash"] = serde_json::json!(
        cicd_infra::development_workspace::request_hash(&pipeline).map_err(super::error)?
    );
    plan["pipeline"] = pipeline;
    if delivery_environment(&plan)?.is_some_and(|id| id != workspace.environment_id)
        && !(matches!(action, WorkspaceAction::Check { .. })
            && check.is_some_and(|item| {
                item["executor"] == "forge-delivery" && item["requiresRuntime"] == false
            }))
    {
        return Err(ApiError::conflict("workspace_recipe_environment_mismatch"));
    }
    Ok(plan)
}

/// The published final pipeline owns delivery selection, independently of the
/// source workspace's immutable environment. Never select a current recipe here.
pub(crate) fn delivery_environment(plan: &Value) -> Result<Option<Uuid>, ApiError> {
    let Some(pipeline) = plan.get("pipeline") else {
        return Ok(None);
    };
    let invalid = || ApiError::conflict("workspace_published_pipeline_invalid");
    let jobs = pipeline["jobs"].as_object().ok_or_else(invalid)?;
    let mut selected = None;
    for job in jobs.values() {
        if let Some(value) = job.get("helm_deploy") {
            let spec: HelmDeploySpec =
                serde_json::from_value(value.clone()).map_err(|_| invalid())?;
            spec.validate().map_err(|_| invalid())?;
            if selected.replace(spec.environment_id).is_some() {
                return Err(invalid());
            }
        }
    }
    Ok(selected)
}

pub(super) fn runtime_path(root: &Path, target: Uuid, catalog: Uuid) -> PathBuf {
    if target == catalog {
        target_path(root, target, "runtime.json")
    } else {
        root.join("instances")
            .join(target.to_string())
            .join("runtime.json")
    }
}

fn validate_adoption(
    workspace: &cicd_infra::development_workspace::Workspace,
    previous: &TargetChoice,
    choice: &TargetChoice,
    current: &Value,
    selected: &Value,
) -> Result<(), ApiError> {
    let old = serde_json::to_value(previous)
        .map_err(|_| ApiError::conflict("workspace_profile_invalid"))?;
    if cicd_infra::development_workspace::request_hash(&old).map_err(super::error)?
        != workspace.catalog_hash
        || previous.profile != workspace.profile
        || previous.profile_hash != workspace.profile_hash
        || previous.id != workspace.catalog_target_id
        || choice.repository_id != workspace.repository_id
        || previous.repository_id != workspace.repository_id
        || choice
            .configuration_id
            .is_some_and(|id| id != workspace.project_id)
        || choice.environment_id != workspace.environment_id
        || previous.environment_id != workspace.environment_id
        || choice.environment_hash != workspace.environment_hash
        || previous.environment_hash != workspace.environment_hash
        || choice.kind != previous.kind
        || choice.public_origin != previous.public_origin
        || serde_json::to_value(&choice.repositories)
            .map_err(|_| ApiError::conflict("workspace_profile_invalid"))?
            != serde_json::to_value(&previous.repositories)
                .map_err(|_| ApiError::conflict("workspace_profile_invalid"))?
        || ["repositories", "services", "storage", "secrets"]
            .iter()
            .any(|key| choice.profile[*key] != previous.profile[*key])
        || current != selected
        || current["id"] != workspace.target_id.to_string()
        || !matches!(current["adapter"].as_str(), Some("kubernetes" | "compose"))
    {
        return Err(ApiError::conflict(
            "workspace_profile_adoption_identity_mismatch",
        ));
    }
    Ok(())
}

fn validate_developer_checks(
    profile: &Value,
    profile_hash: &str,
    published: &Value,
) -> Result<(), ApiError> {
    let invalid = || ApiError::conflict("workspace_required_developer_checks_invalid");
    let required = profile["requiredDeveloperChecks"]
        .as_array()
        .filter(|keys| !keys.is_empty())
        .ok_or_else(invalid)?;
    let checks = profile["checks"].as_array().ok_or_else(invalid)?;
    if published["profileHash"] != profile_hash {
        return Err(invalid());
    }
    let mut seen = std::collections::BTreeSet::new();
    for key in required {
        let key = key
            .as_str()
            .filter(|key| !key.is_empty() && *key != "prepare")
            .filter(|key| seen.insert(*key))
            .ok_or_else(invalid)?;
        let mut definitions = checks.iter().filter(|check| check["key"] == key);
        let check = definitions.next().ok_or_else(invalid)?;
        if definitions.next().is_some()
            || !matches!(check["executor"].as_str(), Some("forge" | "forge-build"))
            || check["requiresRuntime"] != false
            || (check["executor"] == "forge"
                && check["commands"].as_array().is_none_or(Vec::is_empty))
        {
            return Err(invalid());
        }
        let pipeline = &published["recipes"][key];
        if pipeline["version"] != 1 {
            return Err(invalid());
        }
        validate_recipe(profile, key, pipeline)?;
    }
    Ok(())
}

/// The existing forge-build profile executor grants one publication, never shell or deployment.
pub(super) fn validate_publication_recipe(check: &Value, pipeline: &Value) -> Result<(), ApiError> {
    let invalid = || ApiError::conflict("workspace_publication_recipe_invalid");
    if check["executor"] != "forge-build"
        || check["kind"] != "build"
        || check["requiresRuntime"] != false
        || check.get("commands").is_some()
        || pipeline["version"] != 1
        || pipeline.as_object().is_none_or(|value| value.len() != 2)
    {
        return Err(invalid());
    }
    let jobs = pipeline["jobs"]
        .as_object()
        .filter(|jobs| !jobs.is_empty())
        .ok_or_else(invalid)?;
    for job in jobs.values() {
        let job = job
            .as_object()
            .filter(|job| {
                job.keys()
                    .all(|field| matches!(field.as_str(), "image_publish" | "needs" | "timeout"))
            })
            .ok_or_else(invalid)?;
        let spec: cicd_domain::image_publish::ImagePublishSpec =
            serde_json::from_value(job.get("image_publish").cloned().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
        spec.validate().map_err(|_| invalid())?;
    }
    Ok(())
}

/// A published test must execute the commands declared by the versioned
/// profile. Preparation executes every declared readiness check exactly once.
fn validate_recipe(profile: &Value, recipe: &str, pipeline: &Value) -> Result<(), ApiError> {
    let invalid = || ApiError::conflict("workspace_recipe_profile_commands_mismatch");
    let checks = profile["checks"].as_array().ok_or_else(invalid)?;
    let selected = if recipe == "prepare" {
        let keys = profile["preparationChecks"]
            .as_array()
            .ok_or_else(invalid)?;
        if keys.is_empty() {
            return Err(invalid());
        }
        keys.iter()
            .map(|key| {
                checks
                    .iter()
                    .find(|check| check["key"] == *key)
                    .ok_or_else(invalid)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let check = checks
            .iter()
            .find(|check| check["key"] == recipe)
            .ok_or_else(invalid)?;
        if check["executor"] == "forge-build" {
            return validate_publication_recipe(check, pipeline);
        }
        if check["executor"] != "forge" {
            return Ok(());
        }
        vec![check]
    };
    let jobs = pipeline["jobs"].as_object().ok_or_else(invalid)?;
    if selected.len() != jobs.len() {
        return Err(invalid());
    }
    let mut remaining = selected;
    for job in jobs.values() {
        let image = job["image"].as_str().ok_or_else(invalid)?;
        let Some((name, digest)) = image.split_once("@sha256:") else {
            return Err(invalid());
        };
        if name.is_empty()
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || job.get("image_publish").is_some()
            || job.get("helm_deploy").is_some()
        {
            return Err(invalid());
        }
        let Some(index) = remaining.iter().position(|check| {
            check["executor"] == "forge"
                && check["commands"].is_array()
                && check["commands"] == job["commands"]
        }) else {
            return Err(invalid());
        };
        remaining.remove(index);
    }
    Ok(())
}

pub(crate) async fn execution_target<'e, E>(
    executor: E,
    id: Uuid,
    project: Uuid,
) -> Result<Value, ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query_scalar("SELECT COALESCE(kubernetes_target,jsonb_build_object('adapter','compose','environmentId',id,'projectId',project_id,'url',url)) FROM environments WHERE id=$1 AND project_id=$2")
        .bind(id).bind(project).fetch_optional(executor).await.map_err(ApiError::internal)?.ok_or_else(ApiError::not_found)
}

/// Bind the accepted source and selected execution target for a new plan or
/// for comparison with the frozen plan of an existing operation.
pub(super) async fn bind_execution_environment(
    connection: &mut sqlx::PgConnection,
    workspace: &cicd_infra::development_workspace::Workspace,
    plan: &mut Value,
) -> Result<(), ApiError> {
    use cicd_infra::development_workspace::request_hash;
    if plan.as_object().is_some_and(|value| value.is_empty()) {
        return Ok(());
    }
    let source_environment = execution_target(
        &mut *connection,
        workspace.environment_id,
        workspace.project_id,
    )
    .await?;
    if request_hash(&source_environment).map_err(super::error)? != workspace.environment_hash {
        return Err(ApiError::conflict("workspace_environment_target_drift"));
    }
    let selected = delivery_environment(plan)?.unwrap_or(workspace.environment_id);
    let environment = if selected == workspace.environment_id {
        source_environment
    } else {
        execution_target(connection, selected, workspace.project_id).await?
    };
    plan["environmentHash"] = serde_json::json!(request_hash(&environment).map_err(super::error)?);
    plan["environment"] = environment;
    Ok(())
}

/// A new repository uses the accepted project source's publication namespace
/// and physical stands. Workspace runtime targets are excluded.
pub(super) async fn published_source_targets(
    state: &AppState,
    connection: &mut sqlx::PgConnection,
    workspace: &cicd_infra::development_workspace::Workspace,
) -> Result<(String, Vec<Uuid>), ApiError> {
    if super::repository_workspace::repository_profile(&workspace.profile) {
        let image = workspace.profile["imageRepository"]
            .as_str()
            .ok_or_else(|| ApiError::conflict("workspace_publication_recipe_invalid"))?
            .to_owned();
        let stands=sqlx::query_scalar("SELECT stand_environment_id FROM environments WHERE project_id=$1 AND purpose='stand_component' ORDER BY stand_environment_id")
            .bind(workspace.project_id).fetch_all(connection).await.map_err(ApiError::internal)?;
        return Ok((image, stands));
    }
    let choice = target(state, workspace.catalog_target_id)?;
    if cicd_infra::development_workspace::request_hash(
        &serde_json::to_value(&choice)
            .map_err(|_| ApiError::conflict("Invalid stored configuration"))?,
    )
    .map_err(super::error)?
        != workspace.catalog_hash
        || choice.profile != workspace.profile
    {
        return Err(ApiError::conflict("workspace_published_catalog_changed"));
    }
    let recipes = read_recipes(
        root(state)?,
        workspace.catalog_target_id,
        &workspace.profile_hash,
    )?;
    require_accepted_recipes(&recipes, workspace.recipes_hash.as_deref())?;
    let mut ids = BTreeSet::new();
    let mut image_repositories = BTreeSet::new();
    for check in workspace.profile["checks"]
        .as_array()
        .ok_or_else(|| ApiError::conflict("workspace_profile_invalid"))?
    {
        let key = check["key"]
            .as_str()
            .ok_or_else(|| ApiError::conflict("workspace_profile_invalid"))?;
        let pipeline = &recipes["recipes"][key];
        if check["executor"] == "forge-build" {
            validate_publication_recipe(check, pipeline)?;
            for job in pipeline["jobs"]
                .as_object()
                .ok_or_else(|| ApiError::conflict("workspace_publication_recipe_invalid"))?
                .values()
            {
                image_repositories.insert(
                    job["image_publish"]["repository"]
                        .as_str()
                        .ok_or_else(|| ApiError::conflict("workspace_publication_recipe_invalid"))?
                        .to_owned(),
                );
            }
        }
        if check["executor"] != "forge-delivery" {
            continue;
        }
        if pipeline.get("base_resource_rollout").is_some() {
            continue;
        }
        if let Some(id) =
            delivery_environment(&serde_json::json!({"pipeline":recipes["recipes"][key]}))?
        {
            let stand:Option<Uuid>=sqlx::query_scalar("SELECT id FROM environments WHERE id=$1 AND project_id=$2 AND purpose='stand' AND kubernetes_target IS NOT NULL FOR SHARE")
                .bind(id).bind(workspace.project_id).fetch_optional(&mut *connection).await.map_err(ApiError::internal)?;
            if let Some(stand) = stand {
                ids.insert(stand);
            }
        }
    }
    if image_repositories.len() != 1 {
        return Err(ApiError::conflict(
            "project_publication_namespace_ambiguous",
        ));
    }
    Ok((
        image_repositories.into_iter().next().unwrap(),
        ids.into_iter().collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        SourceRepository, TargetChoice, checkout_sources, delivery_environment,
        require_accepted_recipes, runtime_path, valid_clone_url, validate_adoption,
        validate_developer_checks, validate_recipe,
    };
    use serde_json::{Value, json};
    use std::path::Path;
    use uuid::Uuid;

    #[test]
    fn delivery_target_is_one_valid_published_environment_independent_of_source() {
        let source = Uuid::new_v4();
        let selected = Uuid::new_v4();
        let spec = json!({"environment_id":selected,"images":{"image":{"job":"publish","artifact":"out/image.json"}},"receipt_artifact":"out/release.json"});
        let plan = json!({"pipeline":{"version":1,"jobs":{"deploy":{"helm_deploy":spec}}}});
        assert_ne!(selected, source);
        assert_eq!(delivery_environment(&plan).unwrap(), Some(selected));
        let mut same = plan.clone();
        same["pipeline"]["jobs"]["deploy"]["helm_deploy"]["environment_id"] = json!(source);
        assert_eq!(delivery_environment(&same).unwrap(), Some(source));
        for invalid in [json!(Uuid::nil()), json!("foreign"), Value::Null] {
            let mut changed = plan.clone();
            changed["pipeline"]["jobs"]["deploy"]["helm_deploy"]["environment_id"] = invalid;
            assert!(delivery_environment(&changed).is_err());
        }
        let mut multiple = plan.clone();
        multiple["pipeline"]["jobs"]["other"] = json!({"helm_deploy":spec});
        assert!(delivery_environment(&multiple).is_err());
        multiple["pipeline"]["jobs"]["other"]["helm_deploy"]["environment_id"] = json!(source);
        assert!(delivery_environment(&multiple).is_err());
        assert_eq!(
            delivery_environment(&json!({"pipeline":{"jobs":{"prepare":{"commands":["check"]}}}}))
                .unwrap(),
            None
        );
        assert_eq!(
            delivery_environment(&json!({"baseResourceTarget":{}})).unwrap(),
            None
        );
    }

    #[test]
    fn catalog_http_sources_use_only_the_installed_git_origin() {
        let parse = |raw| reqwest::Url::parse(raw).unwrap();
        let installed = parse("http://localhost:7711");
        let local = parse("http://localhost:7711/git/shop/admin.git");
        assert!(valid_clone_url(&local, Some(&installed)));
        assert!(!valid_clone_url(&local, None));
        for raw in [
            "http://localhost:7712/git/shop/admin.git",
            "http://foreign.example/git/shop/admin.git",
            "http://git@localhost:7711/git/shop/admin.git",
            "http://localhost:7711/git/shop/admin.git?token=example",
            "http://localhost:7711/git/shop/admin.git#main",
        ] {
            assert!(!valid_clone_url(&parse(raw), Some(&installed)), "{raw}");
        }
        for raw in [
            "https://forge.example/git/shop/admin.git",
            "ssh://git@forge.example/shop/admin.git",
        ] {
            assert!(valid_clone_url(&parse(raw), None), "{raw}");
        }
    }

    #[test]
    fn attached_sources_keep_profile_paths_and_include_new_repositories() {
        let (_, mut profile, _, _) = adoption_fixture();
        let primary = profile.repository_id;
        profile.profile["repositories"][0]["path"] = serde_json::json!("sources/app");
        let infra = Uuid::new_v4();
        let row = |id, slug: &str| (id, slug.into(), "hosted".into(), true);
        let url =
            |group: &str, slug: &str| Ok(format!("https://fixture.invalid/git/{group}/{slug}.git"));
        let sources = checkout_sources(
            "project",
            &profile.profile,
            &profile.repositories,
            vec![row(infra, "infra"), row(primary, "app")],
            url,
        )
        .unwrap();
        assert_eq!(sources[0].repository_id, infra);
        assert_eq!(
            sources[0].checkout_path.as_deref(),
            Some("repositories/project/infra")
        );
        assert_eq!(sources[1].repository_id, primary);
        assert_eq!(sources[1].checkout_path.as_deref(), Some("sources/app"));
        assert!(
            checkout_sources(
                "project",
                &profile.profile,
                &profile.repositories,
                vec![row(infra, "infra")],
                url
            )
            .is_err()
        );
        profile.profile["repositories"][0]["path"] =
            serde_json::json!("repositories/project/infra/nested");
        assert!(
            checkout_sources(
                "project",
                &profile.profile,
                &profile.repositories,
                vec![row(infra, "infra"), row(primary, "app")],
                url,
            )
            .is_err()
        );
    }

    fn adoption_fixture() -> (
        cicd_infra::development_workspace::Workspace,
        TargetChoice,
        TargetChoice,
        Value,
    ) {
        let (project, repository, environment, target) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let profile = serde_json::json!({"apiVersion":"pdlc.dev/workspace/v1","repositories":[{"key":"source"}],"services":[],"storage":[],"secrets":[],"checks":[]});
        let previous = TargetChoice {
            id: target,
            repository_id: repository,
            configuration_id: Some(project),
            profile_id: Uuid::new_v4(),
            environment_id: environment,
            environment_hash: "a".repeat(64),
            name: "Current".into(),
            kind: "existing".into(),
            public_origin: None,
            profile_hash: cicd_infra::development_workspace::request_hash(&profile).unwrap(),
            profile,
            repositories: vec![SourceRepository {
                key: "source".into(),
                repository_id: repository,
                clone_url: "https://fixture.invalid/repo.git".into(),
                checkout_path: None,
            }],
        };
        let workspace=serde_json::from_value(serde_json::json!({"id":Uuid::new_v4(),"project_id":project,"repository_id":repository,
            "tracker_instance_id":Uuid::new_v4(),"tracker_project_id":Uuid::new_v4(),"environment_id":environment,"environment_hash":previous.environment_hash,
            "name":"Current","profile_id":previous.profile_id,"target_id":target,"catalog_target_id":target,
            "profile_hash":previous.profile_hash,"catalog_hash":cicd_infra::development_workspace::request_hash(&serde_json::to_value(&previous).unwrap()).unwrap(),
            "public_origin":null,"profile":previous.profile,"sources":[],"local_preparation":{},"preparation":"unprepared",
            "runtime":"stopped","desired_runtime":"stopped","observation":{},"observed_at":null,"version":1,
            "created_by":Uuid::new_v4(),"owner_name":null,"created_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"retired_at":null})).unwrap();
        let mut next = previous.clone();
        next.id = Uuid::new_v4();
        next.profile_id = Uuid::new_v4();
        next.profile["checks"] = serde_json::json!([{"key":"new","executor":"forge","requiresRuntime":false,"commands":["test -f README.md"]}]);
        next.profile_hash = cicd_infra::development_workspace::request_hash(&next.profile).unwrap();
        let runtime = serde_json::json!({"id":target,"adapter":"kubernetes","namespace":"fixture","namespaceUid":Uuid::new_v4(),"services":[],"storage":[],"secrets":[]});
        (workspace, previous, next, runtime)
    }

    #[test]
    fn profile_adoption_preserves_the_same_physical_target() {
        let (workspace, previous, next, runtime) = adoption_fixture();
        validate_adoption(&workspace, &previous, &next, &runtime, &runtime).unwrap();
        let root = Path::new("/catalog");
        assert_eq!(
            runtime_path(root, workspace.target_id, next.id),
            root.join("instances")
                .join(workspace.target_id.to_string())
                .join("runtime.json")
        );
    }
    #[test]
    fn profile_adoption_rejects_foreign_repository_environment_and_owner_projection() {
        let (workspace, previous, next, runtime) = adoption_fixture();
        for field in [
            "project",
            "repository",
            "environment",
            "environment_hash",
            "public_origin",
            "kind",
        ] {
            let mut changed = next.clone();
            match field {
                "project" => changed.configuration_id = Some(Uuid::new_v4()),
                "repository" => changed.repository_id = Uuid::new_v4(),
                "environment" => changed.environment_id = Uuid::new_v4(),
                "environment_hash" => changed.environment_hash = "b".repeat(64),
                "public_origin" => changed.public_origin = Some("https://foreign.invalid".into()),
                _ => changed.kind = "template".into(),
            }
            assert!(
                validate_adoption(&workspace, &previous, &changed, &runtime, &runtime).is_err(),
                "{field}"
            );
        }
    }
    #[test]
    fn profile_adoption_cannot_change_runtime_or_physical_profile_sections() {
        let (workspace, previous, next, runtime) = adoption_fixture();
        for field in ["namespaceUid", "id", "services"] {
            let mut changed = runtime.clone();
            changed[field] = serde_json::json!("foreign");
            assert!(
                validate_adoption(&workspace, &previous, &next, &runtime, &changed).is_err(),
                "{field}"
            );
        }
        for field in ["repositories", "services", "storage", "secrets"] {
            let mut changed = next.clone();
            changed.profile[field] = serde_json::json!([{"key":"foreign"}]);
            assert!(
                validate_adoption(&workspace, &previous, &changed, &runtime, &runtime).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn all_published_checks_can_be_required() {
        let mut checks = Vec::new();
        let mut recipes = serde_json::Map::new();
        for index in 0..64 {
            let key = format!("check-{index}");
            let commands = json!([format!("check {index}")]);
            checks.push(
                json!({"key":key,"executor":"forge","requiresRuntime":false,"commands":commands}),
            );
            recipes.insert(
                key,
                json!({"version":1,"jobs":{"test":{
                    "image":format!("tools@sha256:{}", "a".repeat(64)),"commands":commands
                }}}),
            );
        }
        let profile =
            json!({"requiredDeveloperChecks":recipes.keys().collect::<Vec<_>>(),"checks":checks});
        let published = json!({"profileHash":"profile","recipes":recipes});
        assert!(validate_developer_checks(&profile, "profile", &published).is_ok());
    }

    #[test]
    fn developer_policy_requires_distinct_published_executable_checks() {
        let mut profile = json!({"requiredDeveloperChecks":["unit"],"checks":[
            {"key":"unit","executor":"forge","requiresRuntime":false,"commands":["check unit"]},
            {"key":"build","executor":"forge-build"}
        ]});
        let job =
            json!({"image":format!("tools@sha256:{}", "a".repeat(64)),"commands":["check unit"]});
        let mut published = json!({"profileHash":"profile","recipes":{
            "unit":{"version":1,"jobs":{"unit":job}}
        }});
        assert!(validate_developer_checks(&profile, "profile", &published).is_ok());
        for keys in [
            json!([]),
            json!(["unit", "unit"]),
            json!(["build"]),
            json!(["missing"]),
        ] {
            profile["requiredDeveloperChecks"] = keys;
            assert!(validate_developer_checks(&profile, "profile", &published).is_err());
        }
        profile["requiredDeveloperChecks"] = json!(["unit"]);
        assert!(validate_developer_checks(&profile, "other", &published).is_err());
        let duplicate = profile["checks"][0].clone();
        profile["checks"].as_array_mut().unwrap().push(duplicate);
        assert!(validate_developer_checks(&profile, "profile", &published).is_err());
        profile["checks"].as_array_mut().unwrap().pop();
        profile["checks"][1] =
            json!({"key":"build","kind":"build","executor":"forge-build","requiresRuntime":false});
        profile["requiredDeveloperChecks"] = json!(["unit", "build"]);
        published["recipes"]["build"] = json!({"version":1,"jobs":{"publish":{"image_publish":{
            "context":".","dockerfile":"Dockerfile","repository":"registry.test/owned",
            "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"
        }}}});
        assert!(validate_developer_checks(&profile, "profile", &published).is_ok());
        profile["checks"][1]["commands"] = json!(["unapproved shell"]);
        assert!(validate_developer_checks(&profile, "profile", &published).is_err());
        profile["checks"][1]
            .as_object_mut()
            .unwrap()
            .remove("commands");
        published["recipes"]["unit"] = serde_json::Value::Null;
        assert!(validate_developer_checks(&profile, "profile", &published).is_err());
    }

    #[test]
    fn published_checks_bind_profile_commands_and_immutable_tools() {
        let profile = json!({"checks":[{"key":"unit","executor":"forge","commands":["python check.py unit"]}]});
        let mut pipeline = json!({"version":1,"jobs":{"unit":{"image":format!("tools@sha256:{}", "a".repeat(64)),"commands":["python check.py unit"]}}});
        assert!(validate_recipe(&profile, "unit", &pipeline).is_ok());
        pipeline["jobs"]["unit"]["commands"] = json!(["python check.py other"]);
        assert!(validate_recipe(&profile, "unit", &pipeline).is_err());
        pipeline["jobs"]["unit"]["commands"] = json!(["python check.py unit"]);
        pipeline["jobs"]["unit"]["image"] = json!("tools:latest");
        assert!(validate_recipe(&profile, "unit", &pipeline).is_err());
    }

    #[test]
    fn only_the_accepted_workspace_recipe_manifest_can_dispatch() {
        let first = json!({"profileHash":"profile","recipes":{"unit":{"version":1,"jobs":{"unit":{
            "image":format!("fixture/tools@sha256:{}", "a".repeat(64)),
            "commands":["git diff --check"]
        }}}}});
        let mut second = first.clone();
        second["recipes"]["unit"]["jobs"]["unit"]["image"] =
            json!(format!("fixture/tools@sha256:{}", "b".repeat(64)));
        let hash = cicd_infra::development_workspace::request_hash;
        let first_hash = hash(&first).unwrap();
        let second_hash = hash(&second).unwrap();
        assert!(require_accepted_recipes(&first, Some(&first_hash)).is_ok());
        assert!(require_accepted_recipes(&second, Some(&second_hash)).is_ok());
        assert!(require_accepted_recipes(&second, Some(&first_hash)).is_err());
        assert!(require_accepted_recipes(&first, Some(&second_hash)).is_err());
        assert!(require_accepted_recipes(&first, None).is_err());
    }

    #[test]
    fn publication_check_allows_only_typed_builds_without_commands_or_deployment() {
        let check = json!({"key":"publish","kind":"build","executor":"forge-build","requiresRuntime":false});
        let profile = json!({"checks":[check]});
        let spec = json!({"context":"backend","dockerfile":"Dockerfile","repository":"registry.example.test/team/application",
            "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"});
        let pipeline = json!({"version":1,"jobs":{"publish":{"image_publish":spec}}});
        assert!(validate_recipe(&profile, "publish", &pipeline).is_ok());
        let mut multiple = pipeline.clone();
        multiple["jobs"]["publish-metrics"] = json!({"needs":["publish"],"timeout":"30m","image_publish":{
            "context":"metrics","dockerfile":"Dockerfile","repository":"registry.example.test/team/metrics",
            "descriptor_artifact":"out/metrics-build.json","published_artifact":"out/metrics-image.json"
        }});
        assert!(validate_recipe(&profile, "publish", &multiple).is_ok());
        multiple["jobs"]["publish-metrics"]["commands"] = json!(["false"]);
        assert!(validate_recipe(&profile, "publish", &multiple).is_err());
        assert!(validate_recipe(&profile, "publish", &json!({"version":1,"jobs":{}})).is_err());
        for job in [
            json!({"image_publish":spec,"commands":["false"]}),
            json!({"helm_deploy":{}}),
            json!({"image_publish":spec,"image":"registry.example.test/shell"}),
            json!({"image_publish":{}}),
        ] {
            assert!(
                validate_recipe(
                    &profile,
                    "publish",
                    &json!({"version":1,"jobs":{"publish":job}})
                )
                .is_err()
            );
        }
        for (path, value) in [
            ("/jobs/publish/image_publish/context", json!("../foreign")),
            (
                "/jobs/publish/image_publish/repository",
                json!("registry.example.test/team/application:latest"),
            ),
            (
                "/jobs/publish/image_publish/published_artifact",
                json!("out/build.json"),
            ),
        ] {
            let mut changed = pipeline.clone();
            *changed.pointer_mut(path).unwrap() = value;
            assert!(validate_recipe(&profile, "publish", &changed).is_err());
        }
        let mut mixed = pipeline.clone();
        mixed["jobs"]["shell"] = json!({"commands":["false"]});
        assert!(validate_recipe(&profile, "publish", &mixed).is_err());
        for (field, value) in [
            ("kind", json!("delivery")),
            ("requiresRuntime", json!(true)),
            ("commands", json!(["false"])),
        ] {
            let mut changed = profile.clone();
            changed["checks"][0][field] = value;
            assert!(validate_recipe(&changed, "publish", &pipeline).is_err());
        }
        assert!(validate_recipe(&profile, "foreign", &pipeline).is_err());
    }

    #[test]
    fn preparation_requires_each_published_readiness_check_once() {
        let profile = json!({"preparationChecks":["backend","frontend"],"checks":[
            {"key":"backend","executor":"forge","commands":["check backend"]},
            {"key":"frontend","executor":"forge","commands":["check frontend"]}]});
        let job = json!({"image":format!("tools@sha256:{}", "b".repeat(64)),"commands":["check backend"]});
        let mut pipeline = json!({"jobs":{"backend":job,"frontend":job}});
        assert!(validate_recipe(&profile, "prepare", &pipeline).is_err());
        pipeline["jobs"]["frontend"]["commands"] = json!(["check frontend"]);
        assert!(validate_recipe(&profile, "prepare", &pipeline).is_ok());
        pipeline["jobs"].as_object_mut().unwrap().remove("frontend");
        assert!(validate_recipe(&profile, "prepare", &pipeline).is_err());
    }
}
