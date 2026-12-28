//! Persistent repository-owned source workspace. Application deployment is a
//! separate stand operation; registering a source allocates metadata only.
use super::{SourceRepository, TargetChoice, Workspace, catalog, error, pool};
use crate::{
    api::{ApiError, AppState},
    git_host::GitDeadline,
};
use cicd_domain::development_workspace::WorkspaceAction;
use cicd_infra::development_workspace::request_hash;
use pdlc_shared::{space_access::ProjectRef, space_lifecycle::SpaceOwnerAuthority};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) fn repository_profile(profile: &Value) -> bool {
    profile["recipeSource"] == "repository"
}

fn new_image_repository(
    anchor: &str,
    source_repository: Option<Uuid>,
    repository: Uuid,
) -> Result<String, ApiError> {
    let prefix = if let Some(source) = source_repository {
        anchor
            .strip_suffix(&format!("/{source}"))
            .ok_or_else(|| ApiError::conflict("repository_image_namespace_identity_differs"))?
    } else {
        anchor
    };
    let image = format!("{prefix}/{repository}");
    if !cicd_domain::published_image::valid_registry_prefix(&image) {
        return Err(ApiError::conflict("repository_image_namespace_invalid"));
    }
    Ok(image)
}

fn profile(image_repository: &str) -> Value {
    json!({
        "apiVersion":"pdlc.dev/workspace/v1", "name":"repository-source", "recipeSource":"repository", "imageRepository":image_repository,
        "repositories":[{"key":"source","path":"sources/source","sourceSelection":"explicit-commit"}],
        "tools":[{"name":"git","version":"2","lockfiles":[]}],"services":[],"storage":[],
        "preparationChecks":[],"requiredDeveloperChecks":["quality","publish"],
        "checks":[
            {"key":"quality","kind":"quality","executor":"forge","requiresRuntime":false},
            {"key":"publish","kind":"build","executor":"forge-build","requiresRuntime":false},
            {"key":"deploy","kind":"delivery","executor":"forge-delivery","requiresRuntime":false}
        ]
    })
}

fn choice(workspace: &Workspace, clone_url: String) -> TargetChoice {
    TargetChoice {
        id: workspace.catalog_target_id,
        repository_id: workspace.repository_id,
        configuration_id: Some(workspace.project_id),
        profile_id: workspace.profile_id,
        environment_id: workspace.environment_id,
        environment_hash: workspace.environment_hash.clone(),
        name: workspace.name.clone(),
        kind: "existing".into(),
        public_origin: workspace.public_origin.clone(),
        profile_hash: workspace.profile_hash.clone(),
        profile: workspace.profile.clone(),
        repositories: vec![SourceRepository {
            key: "source".into(),
            repository_id: workspace.repository_id,
            clone_url,
            checkout_path: None,
        }],
    }
}

async fn clone_url(
    connection: &mut sqlx::PgConnection,
    repository: Uuid,
) -> Result<String, ApiError> {
    let (group, slug): (String,String) = sqlx::query_as("SELECT g.slug,r.slug FROM repository_catalog r JOIN git_groups g ON g.id=r.group_id WHERE r.id=$1 AND r.kind='hosted' AND r.ready")
        .bind(repository).fetch_one(connection).await.map_err(ApiError::internal)?;
    crate::repository_catalog::public_git_url(&group, &slug).map_err(ApiError::from)
}

/// A new source workspace is bound to the exact repository and delivery
/// configuration from the owner-approved operation. Replays check the saved
/// identity instead of creating another logical workspace or physical runtime.
pub(crate) async fn register(
    state: &AppState,
    id: Uuid,
    configuration: Uuid,
    project: &ProjectRef,
    anchor_workspace: Uuid,
    maintainer: Uuid,
    name: &str,
    authority: &SpaceOwnerAuthority,
) -> Result<(), ApiError> {
    let mut tx = crate::repository_catalog::catalog_write_lease(state, id).await?;
    GitDeadline::native(authority.monotonic_deadline())?
        .bind_commit_clock(&mut tx)
        .await?;
    let selected: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM projects WHERE id=$1 AND repository_id=$2 FOR SHARE")
            .bind(configuration)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
    if selected != Some(configuration) {
        return Err(ApiError::forbidden());
    }
    if let Some(existing) =
        sqlx::query_as::<_, Workspace>("SELECT * FROM development_workspaces WHERE id=$1 FOR SHARE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?
    {
        if existing.repository_id != id
            || existing.project_id != configuration
            || existing.tracker_instance_id != project.tracker_instance_id
            || existing.tracker_project_id != project.project_id
            || existing.retired_at.is_some()
            || !repository_profile(&existing.profile)
        {
            return Err(ApiError::conflict(
                "planned_source_workspace_identity_differs",
            ));
        }
        current_target(&mut tx, &existing).await?;
        tx.commit().await.map_err(ApiError::internal)?;
        return Ok(());
    }
    let anchor=sqlx::query_as::<_,Workspace>("SELECT * FROM development_workspaces WHERE id=$1 AND tracker_instance_id=$2 AND tracker_project_id=$3 AND retired_at IS NULL FOR SHARE")
        .bind(anchor_workspace).bind(project.tracker_instance_id).bind(project.project_id).fetch_optional(&mut *tx).await.map_err(ApiError::internal)?.ok_or_else(ApiError::forbidden)?;
    let (anchor_image, stands) = catalog::published_source_targets(state, &mut tx, &anchor).await?;
    let image_repository = new_image_repository(
        &anchor_image,
        repository_profile(&anchor.profile).then_some(anchor.repository_id),
        id,
    )?;
    let profile = profile(&image_repository);
    let profile_hash = request_hash(&profile).map_err(error)?;
    let url = clone_url(&mut tx, id).await?;
    sqlx::query("INSERT INTO environments(id,project_id,name,status,purpose) VALUES($1,$2,'Рабочая копия','stopped','workspace_target')")
        .bind(id).bind(configuration).execute(&mut *tx).await.map_err(ApiError::internal)?;
    for stand in stands {
        sqlx::query("INSERT INTO environments(id,project_id,name,status,purpose,stand_environment_id,protected,required_approvals)
            SELECT $1,$2,name,'stopped','stand_component',id,protected,required_approvals FROM environments WHERE id=$3 AND purpose='stand'")
            .bind(Uuid::new_v4()).bind(configuration).bind(stand).execute(&mut *tx).await.map_err(ApiError::internal)?;
    }
    let grants: Vec<(Uuid, bool, Vec<String>, Vec<Uuid>)> = sqlx::query_as(
        "SELECT runner_id,allow_commands,publish_repositories,helm_environments
        FROM external_runner_dispatch_grants WHERE project_id=$1 FOR SHARE",
    )
    .bind(anchor.project_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    for (runner, commands, publications, deployments) in grants {
        let publications = if publications.contains(&anchor_image) {
            vec![image_repository.clone()]
        } else {
            Vec::new()
        };
        let components:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM environments WHERE project_id=$1 AND stand_environment_id IN
            (SELECT COALESCE(stand_environment_id,id) FROM environments WHERE project_id=$2 AND id=ANY($3)) ORDER BY id")
            .bind(configuration).bind(anchor.project_id).bind(&deployments).fetch_all(&mut *tx).await.map_err(ApiError::internal)?;
        if commands || !publications.is_empty() || !components.is_empty() {
            sqlx::query("INSERT INTO external_runner_dispatch_grants(runner_id,project_id,allow_commands,publish_repositories,helm_environments)
                VALUES($1,$2,$3,$4,$5) ON CONFLICT(runner_id,project_id) DO NOTHING")
                .bind(runner).bind(configuration).bind(commands).bind(publications).bind(components).execute(&mut *tx).await.map_err(ApiError::internal)?;
        }
    }
    let admitted:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM external_runner_dispatch_grants g WHERE g.project_id=$1 AND g.allow_commands)
        AND EXISTS(SELECT 1 FROM external_runner_dispatch_grants g WHERE g.project_id=$1 AND $2=ANY(g.publish_repositories))
        AND NOT EXISTS(SELECT 1 FROM environments e WHERE e.project_id=$1 AND e.purpose='stand_component'
            AND NOT EXISTS(SELECT 1 FROM external_runner_dispatch_grants g WHERE g.project_id=$1 AND e.id=ANY(g.helm_environments)))")
        .bind(configuration).bind(&image_repository).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    if !admitted {
        return Err(ApiError::conflict(
            "project_runner_dispatch_capabilities_incomplete",
        ));
    }
    let environment = catalog::execution_target(&mut *tx, id, configuration).await?;
    let environment_hash = request_hash(&environment).map_err(error)?;
    let target = TargetChoice {
        id,
        repository_id: id,
        configuration_id: Some(configuration),
        profile_id: id,
        environment_id: id,
        environment_hash: environment_hash.clone(),
        name: name.to_owned(),
        kind: "existing".into(),
        public_origin: None,
        profile_hash: profile_hash.clone(),
        profile: profile.clone(),
        repositories: vec![SourceRepository {
            key: "source".into(),
            repository_id: id,
            clone_url: url,
            checkout_path: None,
        }],
    };
    let catalog_hash = request_hash(
        &serde_json::to_value(&target)
            .map_err(|_| ApiError::conflict("Invalid stored configuration"))?,
    )
    .map_err(error)?;
    sqlx::query("INSERT INTO development_workspaces(id,project_id,repository_id,environment_id,environment_hash,tracker_instance_id,tracker_project_id,name,
        profile_id,target_id,catalog_target_id,profile_hash,catalog_hash,profile,created_by,recipes_hash,runtime,desired_runtime,observation,observed_at)
        VALUES($1,$2,$1,$1,$3,$4,$5,$6,$1,$1,$1,$7,$8,$9,$10,$7,'stopped','stopped',$11,clock_timestamp())")
        .bind(id).bind(configuration).bind(environment_hash).bind(project.tracker_instance_id).bind(project.project_id).bind(name)
        .bind(profile_hash).bind(catalog_hash).bind(profile).bind(maintainer).bind(json!({"runtime":"stopped","sourceOnly":true}))
        .execute(&mut *tx).await.map_err(ApiError::internal)?;
    if !authority.is_current() {
        return Err(ApiError::unauthorized());
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(())
}

pub(super) async fn current_target(
    connection: &mut sqlx::PgConnection,
    workspace: &Workspace,
) -> Result<TargetChoice, ApiError> {
    let target = choice(
        workspace,
        clone_url(connection, workspace.repository_id).await?,
    );
    if !repository_profile(&target.profile)
        || request_hash(&target.profile).map_err(error)? != workspace.profile_hash
        || request_hash(
            &serde_json::to_value(&target)
                .map_err(|_| ApiError::conflict("Invalid stored configuration"))?,
        )
        .map_err(error)?
            != workspace.catalog_hash
    {
        return Err(ApiError::conflict("workspace_published_catalog_changed"));
    }
    Ok(target)
}

pub(super) async fn choices(
    state: &AppState,
    project: Uuid,
) -> Result<Vec<TargetChoice>, ApiError> {
    let mut connection = pool(state)?.acquire().await.map_err(ApiError::internal)?;
    let workspaces=sqlx::query_as::<_,Workspace>("SELECT * FROM development_workspaces WHERE project_id=$1 AND retired_at IS NULL AND profile->>'recipeSource'='repository'")
        .bind(project).fetch_all(&mut *connection).await.map_err(ApiError::internal)?;
    let mut targets = Vec::with_capacity(workspaces.len());
    for workspace in workspaces {
        targets.push(current_target(&mut connection, &workspace).await?);
    }
    Ok(targets)
}

pub(super) async fn ci_images(
    db: impl sqlx::PgExecutor<'_>,
    project: Uuid,
) -> Result<Vec<String>, ApiError> {
    sqlx::query_scalar("SELECT DISTINCT image FROM external_runner_dispatch_grants g JOIN runners r ON r.id=g.runner_id AND r.disabled_at IS NULL
        CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(r.capabilities->'allowedImages')='array'
             THEN r.capabilities->'allowedImages' ELSE '[]'::jsonb END) image
        WHERE g.project_id=$1 AND g.allow_commands ORDER BY image")
        .bind(project).fetch_all(db).await.map_err(ApiError::internal)
}

pub(super) async fn operation_plan(
    state: &AppState,
    connection: &mut sqlx::PgConnection,
    workspace: &Workspace,
    action: &WorkspaceAction,
) -> Result<Value, ApiError> {
    let target = current_target(connection, workspace).await?;
    let mut plan = json!({"catalogHash":workspace.catalog_hash,"profileHash":workspace.profile_hash,"repositories":target.repositories});
    if matches!(action, WorkspaceAction::Prepare { .. }) {
        // The worker verifies every selected Git object and the exact local tool
        // report. Repository CI does not exist until the Developer writes it.
        return Ok(plan);
    }
    let WorkspaceAction::Check {
        recipe,
        source_commit,
        source_pipeline_id,
    } = action
    else {
        return Err(ApiError::conflict("source_workspace_has_no_runtime_action"));
    };
    let storage: String = sqlx::query_scalar(
        "SELECT storage_name FROM repository_catalog WHERE id=$1 AND ready AND kind='hosted'",
    )
    .bind(workspace.repository_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(ApiError::internal)?;
    let raw = crate::execution::pipeline_trigger::read_local_forge_ci_config(
        Some(&storage),
        source_commit,
        &state.git.root,
    )
    .await?;
    let pipeline = select_recipe(&raw, recipe, *source_pipeline_id, &workspace.profile)?;
    if recipe == "quality" {
        let allowed = ci_images(&mut *connection, workspace.project_id).await?;
        for job in pipeline["jobs"]
            .as_object()
            .ok_or_else(|| ApiError::conflict("repository_ci_recipe_invalid"))?
            .values()
        {
            let image = job["image"]
                .as_str()
                .or_else(|| pipeline["defaults"]["image"].as_str());
            if image.is_none_or(|image| !allowed.iter().any(|allowed| allowed == image)) {
                return Err(ApiError::conflict(
                    "repository_ci_image_not_available_in_project_runner",
                ));
            }
        }
    }
    plan["recipe"] = json!(recipe);
    plan["recipeHash"] = json!(request_hash(&pipeline).map_err(error)?);
    plan["pipeline"] = pipeline;
    Ok(plan)
}

fn select_recipe(
    raw: &str,
    recipe: &str,
    publication: Option<Uuid>,
    profile: &Value,
) -> Result<Value, ApiError> {
    use std::collections::{BTreeMap, BTreeSet};
    crate::execution::pipeline_trigger::validate_repository_recipe(raw)?;
    let mut config: Value = serde_yaml::from_str(raw)
        .map_err(|_| ApiError::conflict("Invalid stored configuration"))?;
    let invalid = || ApiError::conflict("repository_ci_recipe_invalid");
    let jobs = config["jobs"].as_object().ok_or_else(invalid)?;
    let mut phases = BTreeMap::new();
    for (name, job) in jobs {
        let phase = if job.get("workspace_deploy").is_some() || job.get("image_build").is_some() {
            return Err(invalid());
        } else if job.get("helm_deploy").is_some() {
            "deploy"
        } else if job.get("image_publish").is_some() {
            "publish"
        } else {
            "quality"
        };
        phases.insert(name.clone(), phase);
        if job["manual"] == true
            || job["allow_failure"] == true
            || job["secrets"]
                .as_array()
                .is_some_and(|values| !values.is_empty())
            || job["tags"]
                .as_array()
                .is_some_and(|values| !values.is_empty())
        {
            return Err(invalid());
        }
        if phase == "publish" && job["image_publish"]["repository"] != profile["imageRepository"] {
            return Err(ApiError::forbidden());
        }
        if phase == "deploy" && job["helm_deploy"].get("source_pipeline_id").is_some() {
            return Err(invalid());
        }
    }
    if config["defaults"]["tags"]
        .as_array()
        .is_some_and(|values| !values.is_empty())
    {
        return Err(invalid());
    }
    let selected: BTreeSet<_> = phases
        .iter()
        .filter_map(|(name, phase)| (*phase == recipe).then(|| name.clone()))
        .collect();
    if selected.is_empty()
        || (recipe == "deploy" && selected.len() != 1)
        || (recipe == "deploy") != publication.is_some()
    {
        return Err(invalid());
    }
    let jobs = config["jobs"].as_object_mut().ok_or_else(invalid)?;
    jobs.retain(|name, _| selected.contains(name));
    for job in jobs.values_mut() {
        if let Some(needs) = job.get_mut("needs").and_then(Value::as_array_mut) {
            for name in needs.iter() {
                let phase = phases
                    .get(name.as_str().ok_or_else(invalid)?)
                    .ok_or_else(invalid)?;
                if (*phase == "deploy" && recipe != "deploy")
                    || (*phase == "publish" && recipe == "quality")
                {
                    return Err(invalid());
                }
            }
            needs.retain(|name| name.as_str().is_some_and(|name| selected.contains(name)));
        }
        if let Some(publication) = publication {
            job["helm_deploy"]["source_pipeline_id"] = json!(publication);
            job.as_object_mut().ok_or_else(invalid)?.remove("needs");
        }
    }
    if recipe != "quality" {
        config
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("defaults");
    }
    let normalized = serde_json::to_string(&config)
        .map_err(|_| ApiError::conflict("Invalid stored configuration"))?;
    crate::execution::pipeline_trigger::validate_repository_recipe(&normalized)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_images_stay_in_the_registered_project_namespace() {
        let root = "registry.example.test/team/product";
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let first_image = new_image_repository(root, None, first).unwrap();
        assert_eq!(first_image, format!("{root}/{first}"));
        assert_eq!(
            new_image_repository(&first_image, Some(first), second).unwrap(),
            format!("{root}/{second}")
        );
        assert!(new_image_repository(root, Some(first), second).is_err());
    }

    #[test]
    fn repository_ci_separates_required_checks_from_exact_publication_and_delivery() {
        let target = Uuid::new_v4();
        let publication = Uuid::new_v4();
        let profile = profile("registry.example.test/forge/source");
        let config = json!({"version":1,"jobs":{
            "test":{"image":"alpine:3.21","commands":["test -f README.md"]},
            "publish":{"needs":["test"],"image_publish":{
                "context":".","dockerfile":"Dockerfile","repository":profile["imageRepository"],
                "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"}},
            "deploy":{"needs":["publish"],"helm_deploy":{"environment_id":target,"images":{"image":{"job":"publish","artifact":"out/image.json"}},"receipt_artifact":"out/deploy.json"}}
        }});
        let raw = config.to_string();
        let quality = select_recipe(&raw, "quality", None, &profile).unwrap();
        assert_eq!(quality["jobs"].as_object().unwrap().len(), 1);
        assert_eq!(quality["jobs"]["test"], config["jobs"]["test"]);
        let publish = select_recipe(&raw, "publish", None, &profile).unwrap();
        assert_eq!(publish["jobs"].as_object().unwrap().len(), 1);
        assert_eq!(publish["jobs"]["publish"]["needs"], json!([]));
        let deploy = select_recipe(&raw, "deploy", Some(publication), &profile).unwrap();
        assert_eq!(
            deploy["jobs"]["deploy"]["helm_deploy"]["source_pipeline_id"],
            json!(publication)
        );
        assert!(select_recipe(&raw, "deploy", None, &profile).is_err());
        let mut foreign = config.clone();
        foreign["jobs"]["publish"]["image_publish"]["repository"] =
            json!("registry.example.test/forge/foreign");
        assert!(select_recipe(&foreign.to_string(), "publish", None, &profile).is_err());
        for field in ["manual", "allow_failure"] {
            let mut optional = config.clone();
            optional["jobs"]["test"][field] = json!(true);
            assert!(select_recipe(&optional.to_string(), "quality", None, &profile).is_err());
        }
        let mut secret = config.clone();
        secret["jobs"]["test"]["secrets"] = json!(["TOKEN"]);
        assert!(select_recipe(&secret.to_string(), "quality", None, &profile).is_err());
    }
}
