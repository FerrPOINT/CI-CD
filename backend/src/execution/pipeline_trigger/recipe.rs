//! Parse and freeze the current Forge DSL execution plan.

use cicd_app::pipeline_plan::{CiJob, CiStage, PipelinePlanSnapshot};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::sha256_hex;

const V1_PIPELINE_PLAN_PARSER_VERSION: &str = "forge-dsl/1.0.0";

#[derive(Debug)]
pub(super) struct ParsedPipelineConfig {
    pub(super) stages: Vec<CiStage>,
    plan: V1PlanData,
}

impl ParsedPipelineConfig {
    pub(super) fn has_workspace_deploy(&self) -> bool {
        self.plan
            .jobs
            .iter()
            .any(|job| job.workspace_deploy.is_some())
    }
    pub(super) fn has_image_build(&self) -> bool {
        self.plan.jobs.iter().any(|job| job.image_build.is_some())
    }

    pub(super) fn helm_rollback_only(&mut self, environment: Uuid) -> Result<(), String> {
        let plan = &mut self.plan;
        let selected: Vec<_> = plan
            .jobs
            .iter()
            .filter(|job| {
                job.helm_deploy
                    .as_ref()
                    .is_some_and(|spec| spec.environment_id == environment)
            })
            .cloned()
            .collect();
        if selected.len() != 1 {
            return Err("Rollback must select exactly one environment job".into());
        }
        let mut job = selected.into_iter().next().unwrap();
        job.needs.clear();
        job.stage_position = 0;
        job.position = 0;
        self.stages = vec![CiStage {
            name: job.stage.clone(),
            jobs: vec![CiJob {
                name: job.key.clone(),
                image: job.image.clone(),
                command: job.command.clone(),
                required_tags: job.required_tags.clone(),
                required_secrets: job.required_secrets.clone(),
                artifact_paths: job.artifact_paths.clone(),
                timeout_seconds: job.timeout_seconds,
                allow_failure: false,
                manual: false,
            }],
        }];
        plan.jobs = vec![job];
        plan.dependencies.clear();
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
struct PlanDependency {
    from: String,
    to: String,
}

#[derive(Debug)]
struct V1PlanData {
    jobs: Vec<V1PlanJob>,
    dependencies: Vec<PlanDependency>,
}

#[derive(Debug, Serialize)]
struct V1ExecutionPlan {
    format: &'static str,
    version: u8,
    parser_version: &'static str,
    config_source: &'static str,
    git_ref: String,
    resolved_commit_sha: Option<String>,
    jobs: Vec<V1PlanJob>,
    dependencies: Vec<PlanDependency>,
}

#[derive(Clone, Debug, Serialize)]
struct V1PlanJob {
    key: String,
    stage: String,
    stage_position: i32,
    position: i32,
    image: String,
    commands: Vec<String>,
    command: String,
    required_tags: Vec<String>,
    required_secrets: Vec<String>,
    artifact_paths: Vec<String>,
    timeout_seconds: Option<i32>,
    allow_failure: bool,
    manual: bool,
    needs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_build: Option<cicd_domain::image_build::ImageBuildSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_publish: Option<cicd_domain::image_publish::ImagePublishSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    helm_deploy: Option<cicd_domain::helm_deploy::HelmDeploySpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_deploy: Option<WorkspaceDeploySpec>,
}

pub(super) fn build_pipeline_plan_snapshot(
    git_ref: &str,
    resolved_commit_sha: Option<&str>,
    config_source: &'static str,
    raw_config: String,
    parsed_config: &ParsedPipelineConfig,
) -> PipelinePlanSnapshot {
    let parser_version = V1_PIPELINE_PLAN_PARSER_VERSION;
    let plan = serde_json::to_value(build_v1_execution_plan(
        git_ref,
        resolved_commit_sha,
        config_source,
        &parsed_config.plan,
    ))
    .expect("serialize execution plan");
    let plan_bytes = serde_json::to_vec(&plan).expect("serialize execution plan value");
    PipelinePlanSnapshot {
        config_source,
        parser_version,
        git_ref: git_ref.to_string(),
        resolved_commit_sha: resolved_commit_sha.map(ToOwned::to_owned),
        config_sha256: sha256_hex(raw_config.as_bytes()),
        plan_sha256: sha256_hex(&plan_bytes),
        raw_config,
        plan,
    }
}

fn build_v1_execution_plan(
    git_ref: &str,
    resolved_commit_sha: Option<&str>,
    config_source: &'static str,
    plan: &V1PlanData,
) -> V1ExecutionPlan {
    V1ExecutionPlan {
        format: "v1-dag",
        version: 1,
        parser_version: V1_PIPELINE_PLAN_PARSER_VERSION,
        config_source,
        git_ref: git_ref.to_string(),
        resolved_commit_sha: resolved_commit_sha.map(ToOwned::to_owned),
        jobs: plan.jobs.clone(),
        dependencies: plan.dependencies.clone(),
    }
}

fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug)]
struct NormalizedV1Job {
    key: String,
    image: String,
    commands: Vec<String>,
    required_tags: Vec<String>,
    required_secrets: Vec<String>,
    artifact_paths: Vec<String>,
    timeout_seconds: Option<i32>,
    allow_failure: bool,
    manual: bool,
    needs: Vec<String>,
    image_build: Option<cicd_domain::image_build::ImageBuildSpec>,
    image_publish: Option<cicd_domain::image_publish::ImagePublishSpec>,
    helm_deploy: Option<cicd_domain::helm_deploy::HelmDeploySpec>,
    workspace_deploy: Option<WorkspaceDeploySpec>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceDeploySpec {
    compose: String,
    images_manifest: String,
}

impl WorkspaceDeploySpec {
    fn validate(&self) -> Result<(), String> {
        if !cicd_domain::image_build::valid_relative_path(&self.compose, false)
            || !cicd_domain::image_build::valid_relative_path(&self.images_manifest, false)
            || self.compose == self.images_manifest
        {
            return Err("workspace_deploy requires distinct portable relative files".into());
        }
        Ok(())
    }
}

fn deserialize_workspace_deploy<'de, D>(
    deserializer: D,
) -> Result<Option<WorkspaceDeploySpec>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    <WorkspaceDeploySpec as serde::Deserialize>::deserialize(deserializer).map(Some)
}

pub(super) fn parse_pipeline_config(raw: Option<&str>) -> Result<ParsedPipelineConfig, String> {
    let raw = raw.ok_or("Required .forge-ci.yml is missing")?;
    if raw.len() > 1024 * 1024 {
        return Err(".forge-ci.yml must be no larger than 1 MiB".into());
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct YamlV1Config {
        version: u8,
        #[serde(default)]
        defaults: YamlV1Defaults,
        jobs: BTreeMap<String, YamlV1Job>,
    }

    #[derive(Default, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct YamlV1Defaults {
        image: Option<String>,
        timeout: Option<String>,
        #[serde(default)]
        tags: Vec<String>,
    }

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct YamlV1Job {
        #[serde(default)]
        needs: Vec<String>,
        image: Option<String>,
        #[serde(default)]
        commands: Vec<String>,
        image_build: Option<cicd_domain::image_build::ImageBuildSpec>,
        #[serde(default, deserialize_with = "deserialize_present")]
        image_publish: Option<cicd_domain::image_publish::ImagePublishSpec>,
        #[serde(default, deserialize_with = "deserialize_present")]
        helm_deploy: Option<cicd_domain::helm_deploy::HelmDeploySpec>,
        #[serde(default, deserialize_with = "deserialize_workspace_deploy")]
        workspace_deploy: Option<WorkspaceDeploySpec>,
        timeout: Option<String>,
        tags: Option<Vec<String>>,
        #[serde(default)]
        secrets: Vec<String>,
        #[serde(default)]
        artifacts: Option<YamlV1Artifacts>,
        #[serde(default)]
        allow_failure: bool,
        #[serde(default)]
        manual: bool,
    }

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct YamlV1Artifacts {
        #[serde(default)]
        paths: Vec<String>,
    }

    let parsed: YamlV1Config =
        serde_yaml::from_str(raw).map_err(|error| format!("invalid .forge-ci.yml v1: {error}"))?;
    if parsed.version != 1 {
        return Err("unsupported .forge-ci.yml version; only version: 1 is supported".into());
    }
    if parsed.jobs.is_empty() {
        return Err(".forge-ci.yml v1 must define at least one job".into());
    }
    if parsed.jobs.len() > 500 {
        return Err(".forge-ci.yml v1 supports at most 500 jobs".into());
    }

    let default_image = parsed
        .defaults
        .image
        .unwrap_or_else(|| "alpine:3.21".into());
    if !is_safe_image_reference(&default_image) {
        return Err(".forge-ci.yml v1 defaults.image must be a safe image reference".into());
    }
    let default_timeout = parse_v1_timeout("defaults.timeout", parsed.defaults.timeout.as_deref())?;
    let default_tags = normalize_v1_tags("defaults.tags", parsed.defaults.tags)?;

    let mut jobs = BTreeMap::new();
    let mut edge_count = 0usize;
    for (key, job) in parsed.jobs {
        if !is_valid_v1_job_key(&key) {
            return Err(format!(
                ".forge-ci.yml v1 job key '{key}' must match ^[a-zA-Z][a-zA-Z0-9_.-]{{0,62}}$"
            ));
        }
        if job.manual
            && (job.image_build.is_some()
                || job.image_publish.is_some()
                || job.helm_deploy.is_some()
                || job.workspace_deploy.is_some())
        {
            return Err(format!(
                ".forge-ci.yml v1 job '{key}': manual is supported for command jobs only"
            ));
        }
        if let Some(deployment) = &job.workspace_deploy {
            deployment.validate()?;
            if job.image_build.is_some()
                || job.image_publish.is_some()
                || job.helm_deploy.is_some()
                || job.artifacts.is_some()
                || job.allow_failure
                || job.tags.is_some()
                || !default_tags.is_empty()
            {
                return Err("workspace_deploy requires repo commands and owner receipt only; no image_build, artifacts, allow_failure or external tags".into());
            }
        }
        if let Some(deploy) = &job.helm_deploy {
            deploy.validate()?;
            if job.image_build.is_some()
                || job.image_publish.is_some()
                || job.workspace_deploy.is_some()
                || !job.commands.is_empty()
                || job.image.is_some()
                || job.artifacts.is_some()
                || !job.secrets.is_empty()
                || job.allow_failure
            {
                return Err(
                    "helm_deploy cannot be combined with arbitrary execution or secrets".into(),
                );
            }
        }
        if let Some(build) = &job.image_publish {
            build.validate()?;
            if job.image_build.is_some()
                || job.workspace_deploy.is_some()
                || !job.commands.is_empty()
                || job.image.is_some()
                || job.artifacts.is_some()
                || !job.secrets.is_empty()
                || job.allow_failure
            {
                return Err(
                    "image_publish cannot be combined with another execution or arbitrary secrets"
                        .into(),
                );
            }
        }
        if let Some(build) = &job.image_build {
            build.validate()?;
            if !job.commands.is_empty()
                || job.image.is_some()
                || job.tags.is_some()
                || !job.secrets.is_empty()
                || job.artifacts.is_some()
                || job.allow_failure
                || !default_tags.is_empty()
            {
                return Err(format!(
                    ".forge-ci.yml v1 job '{key}': image_build несовместим с commands, image, tags, secrets, artifacts и allow_failure"
                ));
            }
        } else if job.image_publish.is_none()
            && job.helm_deploy.is_none()
            && (job.commands.is_empty() || job.commands.len() > 64)
        {
            return Err(format!(
                ".forge-ci.yml v1 job '{key}' must define 1..64 commands"
            ));
        }
        for command in &job.commands {
            if command.trim().is_empty() || command.len() > 16 * 1024 || command.contains('\0') {
                return Err(format!(
                    ".forge-ci.yml v1 job '{key}' has an empty or oversized command"
                ));
            }
        }

        let image = if job.helm_deploy.is_some() {
            "forge:runner-helm-deploy".into()
        } else if job.image_publish.is_some() {
            "forge:runner-image-publish".into()
        } else if job.image_build.is_some() {
            "forge:backend-image-build".into()
        } else {
            job.image.unwrap_or_else(|| default_image.clone())
        };
        if !is_safe_image_reference(&image) {
            return Err(format!(
                ".forge-ci.yml v1 job '{key}' image must be a safe image reference"
            ));
        }
        let timeout_seconds = match job.timeout.as_deref() {
            Some(raw) => parse_v1_timeout(&format!("jobs.{key}.timeout"), Some(raw))?,
            None => default_timeout,
        };
        let required_tags = match job.tags {
            Some(tags) => normalize_v1_tags(&format!("jobs.{key}.tags"), tags)?,
            None => default_tags.clone(),
        };
        let required_secrets =
            normalize_v1_secret_names(&format!("jobs.{key}.secrets"), job.secrets)?;
        let artifact_paths = if let Some(deploy) = &job.helm_deploy {
            vec![deploy.receipt_artifact.clone()]
        } else if let Some(build) = &job.image_publish {
            vec![
                build.descriptor_artifact.clone(),
                build.published_artifact.clone(),
            ]
        } else if let Some(deployment) = &job.workspace_deploy {
            vec![deployment.images_manifest.clone()]
        } else {
            match &job.image_build {
                Some(build) => vec![build.descriptor_artifact.clone()],
                None => match job.artifacts {
                    Some(artifacts) => {
                        if artifacts.paths.is_empty() {
                            return Err(format!(
                                ".forge-ci.yml v1 jobs.{key}.artifacts.paths must define at least one path"
                            ));
                        }
                        normalize_v1_artifact_paths(
                            &format!("jobs.{key}.artifacts.paths"),
                            artifacts.paths,
                        )?
                    }
                    None => Vec::new(),
                },
            }
        };

        if job.needs.len() > 64 {
            return Err(format!(
                ".forge-ci.yml v1 job '{key}' can depend on at most 64 jobs"
            ));
        }
        let mut unique_needs = BTreeSet::new();
        let mut needs = Vec::with_capacity(job.needs.len());
        for need in job.needs {
            if !is_valid_v1_job_key(&need) {
                return Err(format!(
                    ".forge-ci.yml v1 job '{key}' has invalid need key '{need}'"
                ));
            }
            if !unique_needs.insert(need.clone()) {
                return Err(format!(
                    ".forge-ci.yml v1 job '{key}' lists dependency '{need}' more than once"
                ));
            }
            needs.push(need);
        }
        needs.sort();
        edge_count += needs.len();
        if edge_count > 10_000 {
            return Err(".forge-ci.yml v1 supports at most 10000 DAG edges".into());
        }

        jobs.insert(
            key.clone(),
            NormalizedV1Job {
                key,
                image,
                commands: job.commands,
                required_tags,
                required_secrets,
                artifact_paths,
                timeout_seconds,
                allow_failure: job.allow_failure,
                manual: job.manual,
                needs,
                helm_deploy: job.helm_deploy,
                image_publish: job.image_publish,
                image_build: job.image_build,
                workspace_deploy: job.workspace_deploy,
            },
        );
    }

    for job in jobs.values() {
        if let Some(deploy) = &job.helm_deploy
            && deploy.source_pipeline_id.is_some()
            && (!job.needs.is_empty() || jobs.len() != 1)
        {
            return Err(
                "helm_deploy with source_pipeline_id must be a deploy-only pipeline".into(),
            );
        }
        if let Some(deploy) = &job.helm_deploy
            && deploy.source_pipeline_id.is_none()
        {
            for binding in deploy.images.values() {
                let producer = jobs
                    .get(&binding.job)
                    .ok_or("helm_deploy references an unknown build job")?;
                let build = producer
                    .image_publish
                    .as_ref()
                    .ok_or("helm_deploy accepts only typed image publication artifacts")?;
                if !job.needs.contains(&binding.job) || binding.artifact != build.published_artifact
                {
                    return Err("helm_deploy image binding must match a required build and its publication artifact".into());
                }
            }
        }
        for need in &job.needs {
            if need == &job.key {
                return Err(format!(
                    ".forge-ci.yml v1 job '{}' cannot depend on itself",
                    job.key
                ));
            }
            if !jobs.contains_key(need) {
                return Err(format!(
                    ".forge-ci.yml v1 job '{}' depends on missing job '{need}'",
                    job.key
                ));
            }
        }
    }

    let levels = compute_v1_job_levels(&jobs)?;
    let mut grouped: BTreeMap<i32, Vec<NormalizedV1Job>> = BTreeMap::new();
    for (key, job) in jobs {
        let level = *levels
            .get(&key)
            .expect("every v1 job must have a computed topological level");
        grouped.entry(level).or_default().push(job);
    }

    let mut stages = Vec::with_capacity(grouped.len());
    let mut plan_jobs = Vec::new();
    for (stage_position, jobs) in grouped.into_values().enumerate() {
        let stage_position = stage_position as i32;
        let stage_name = format!("dag-{stage_position}");
        let mut ci_jobs = Vec::with_capacity(jobs.len());
        for (job_position, job) in jobs.into_iter().enumerate() {
            let job_position = job_position as i32;
            let command = if job.helm_deploy.is_some() {
                "forge:helm-deploy".into()
            } else if job.image_publish.is_some() {
                "forge:image-publish".into()
            } else if job.image_build.is_some() {
                "forge:image-build".into()
            } else {
                v1_runtime_command(&job.commands)
            };
            ci_jobs.push(CiJob {
                name: job.key.clone(),
                image: job.image.clone(),
                command: command.clone(),
                required_tags: job.required_tags.clone(),
                required_secrets: job.required_secrets.clone(),
                artifact_paths: job.artifact_paths.clone(),
                timeout_seconds: job.timeout_seconds,
                allow_failure: job.allow_failure,
                manual: job.manual,
            });
            plan_jobs.push(V1PlanJob {
                key: job.key,
                stage: stage_name.clone(),
                stage_position,
                position: job_position,
                image: job.image,
                commands: job.commands,
                command,
                required_tags: job.required_tags,
                required_secrets: job.required_secrets,
                artifact_paths: job.artifact_paths,
                timeout_seconds: job.timeout_seconds,
                allow_failure: job.allow_failure,
                manual: job.manual,
                needs: job.needs,
                helm_deploy: job.helm_deploy,
                image_publish: job.image_publish,
                image_build: job.image_build,
                workspace_deploy: job.workspace_deploy,
            });
        }
        stages.push(CiStage {
            name: stage_name,
            jobs: ci_jobs,
        });
    }
    validate_ci_stages(&stages)?;

    let mut dependencies = Vec::with_capacity(edge_count);
    for job in &plan_jobs {
        for need in &job.needs {
            dependencies.push(PlanDependency {
                from: need.clone(),
                to: job.key.clone(),
            });
        }
    }

    Ok(ParsedPipelineConfig {
        stages,
        plan: V1PlanData {
            jobs: plan_jobs,
            dependencies,
        },
    })
}

fn v1_runtime_command(commands: &[String]) -> String {
    format!("set -e\n{}", commands.join("\n"))
}

#[cfg(test)]
mod workspace_deploy_parser_tests {
    use super::*;

    const DEPLOY: &str = "version: 1\njobs:\n  verify:\n    commands: [echo must-not-run]\n    workspace_deploy:\n      compose: deploy/task.compose.json\n      images_manifest: reports/images.json\n";

    #[test]
    fn closed_workspace_deploy_spec_accepts_only_distinct_relative_files() {
        let spec: WorkspaceDeploySpec = serde_yaml::from_str(
            "compose: deploy/task.compose.json\nimages_manifest: reports/images.json\n",
        )
        .unwrap();
        assert!(spec.validate().is_ok());
        for path in ["", "/host", "../host", "C:/host", "a\\b", "a//b", "-option"] {
            for field in ["compose", "images_manifest"] {
                let mut spec = WorkspaceDeploySpec {
                    compose: "compose.json".into(),
                    images_manifest: "images.json".into(),
                };
                if field == "compose" {
                    spec.compose = path.into();
                } else {
                    spec.images_manifest = path.into();
                }
                assert!(spec.validate().is_err());
            }
        }
        let same = WorkspaceDeploySpec {
            compose: "same.json".into(),
            images_manifest: "same.json".into(),
        };
        assert!(same.validate().is_err());
    }

    #[test]
    fn workspace_deploy_unknown_authority_fields_are_rejected() {
        for field in [
            "daemon",
            "privileged",
            "token",
            "verified",
            "network",
            "command",
        ] {
            let input =
                format!("compose: compose.json\nimages_manifest: images.json\n{field}: forged\n");
            assert!(serde_yaml::from_str::<WorkspaceDeploySpec>(&input).is_err());
        }
    }

    #[test]
    fn null_workspace_deploy_is_not_an_absent_declaration() {
        let raw = "version: 1\njobs:\n  verify:\n    commands: [echo must-not-run]\n    workspace_deploy: null\n";
        assert!(parse_pipeline_config(Some(raw)).is_err());
    }

    #[test]
    fn legacy_jobs_cannot_ignore_a_deployment_declaration() {
        let raw = "stages:\n  - name: verify\n    jobs:\n      - name: verify\n        command: echo must-not-run\n        workspace_deploy:\n          compose: compose.json\n          images_manifest: images.json\n";
        let error = parse_pipeline_config(Some(raw)).err().unwrap();
        assert!(error.contains("unknown field `stages`"));
    }

    #[test]
    fn workspace_deploy_cannot_fall_through_to_ordinary_commands() {
        let parsed = parse_pipeline_config(Some(DEPLOY)).unwrap();
        assert!(parsed.has_workspace_deploy());
        assert_eq!(
            parsed.stages[0].jobs[0].artifact_paths,
            vec!["reports/images.json"]
        );
        let snapshot = build_pipeline_plan_snapshot(
            &"a".repeat(40),
            Some(&"a".repeat(40)),
            "repository",
            DEPLOY.into(),
            &parsed,
        );
        assert_eq!(
            snapshot.plan["jobs"][0]["workspace_deploy"]["compose"],
            "deploy/task.compose.json"
        );
        assert_eq!(
            snapshot.plan["jobs"][0]["commands"],
            serde_json::json!(["echo must-not-run"])
        );
        let mixed = DEPLOY.replace("    commands:", "    image_build: {}\n    commands:");
        assert!(parse_pipeline_config(Some(&mixed)).is_err());
    }

    #[test]
    fn workspace_deploy_requires_commands_and_owner_output_without_failure_or_external_override() {
        for field in [
            "    allow_failure: true\n",
            "    tags: [external]\n",
            "    artifacts: {paths: [forged.json]}\n",
        ] {
            assert!(
                parse_pipeline_config(Some(&DEPLOY.replace(
                    "    workspace_deploy:",
                    &format!("{field}    workspace_deploy:")
                )))
                .is_err()
            );
        }
        assert!(
            parse_pipeline_config(Some(
                &DEPLOY.replace("    commands: [echo must-not-run]\n", "")
            ))
            .is_err()
        );
    }

    #[test]
    fn ordinary_command_jobs_keep_their_existing_plan() {
        let raw = "version: 1\njobs:\n  verify:\n    commands: [echo ordinary]\n";
        let parsed = parse_pipeline_config(Some(raw)).unwrap();
        let snapshot = build_pipeline_plan_snapshot(
            &"a".repeat(40),
            Some(&"a".repeat(40)),
            "repository",
            raw.into(),
            &parsed,
        );
        let job = &snapshot.plan["jobs"][0];
        assert_eq!(job["commands"], serde_json::json!(["echo ordinary"]));
        assert!(job.get("workspace_deploy").is_none());
        assert!(!parsed.has_image_build());
    }
}

#[cfg(test)]
mod image_build_parser_tests {
    use super::*;

    const BUILD: &str = "version: 1\njobs:\n  package:\n    image_build:\n      context: .\n      dockerfile: Dockerfile\n      descriptor_artifact: output/image.json\n      readable_schema_versions: [1]\n";

    #[test]
    fn typed_image_build_freezes_action_and_declares_only_its_descriptor() {
        let parsed = parse_pipeline_config(Some(BUILD)).unwrap();
        assert!(parsed.has_image_build());
        let job = &parsed.stages[0].jobs[0];
        assert_eq!(job.command, "forge:image-build");
        assert_eq!(job.image, "forge:backend-image-build");
        assert_eq!(job.artifact_paths, ["output/image.json"]);
        assert!(job.required_secrets.is_empty() && job.required_tags.is_empty());
        assert!(!job.allow_failure);
        let snapshot = build_pipeline_plan_snapshot(
            &"a".repeat(40),
            Some(&"a".repeat(40)),
            "repository",
            BUILD.into(),
            &parsed,
        );
        let frozen = &snapshot.plan["jobs"][0];
        assert_eq!(frozen["image_build"]["context"], ".");
        assert_eq!(frozen["image_build"]["dockerfile"], "Dockerfile");
        assert_eq!(frozen["commands"], serde_json::json!([]));
    }

    #[test]
    fn image_build_rejects_mixed_commands_or_job_level_execution_overrides() {
        for extra in [
            "commands: [echo mixed]",
            "image: alpine:3.21",
            "tags: [privileged]",
            "secrets: [TOKEN]",
            "artifacts: {paths: [extra.txt]}",
            "allow_failure: true",
        ] {
            let raw = BUILD.replace("  package:\n", &format!("  package:\n    {extra}\n"));
            assert!(parse_pipeline_config(Some(&raw)).is_err(), "{extra}");
        }
        let raw = BUILD.replace("jobs:\n", "defaults:\n  tags: [external]\njobs:\n");
        assert!(parse_pipeline_config(Some(&raw)).is_err());
    }

    #[test]
    fn ordinary_v1_plan_keeps_current_fields_and_shell_sentinel_is_not_an_action() {
        let raw = "version: 1\njobs:\n  test:\n    commands: [forge:image-build]\n";
        let parsed = parse_pipeline_config(Some(raw)).unwrap();
        assert!(!parsed.has_image_build());
        let snapshot =
            build_pipeline_plan_snapshot("main", None, "repository", raw.into(), &parsed);
        let job = snapshot.plan["jobs"][0].as_object().unwrap();
        assert_eq!(job.len(), 14);
        assert_eq!(job["manual"], false);
        assert!(!job.contains_key("image_build"));
        assert_eq!(job["command"], "set -e\nforge:image-build");
        assert_eq!(job["image"], "alpine:3.21");
        assert_eq!(job["commands"], serde_json::json!(["forge:image-build"]));
    }
}

fn compute_v1_job_levels(
    jobs: &BTreeMap<String, NormalizedV1Job>,
) -> Result<BTreeMap<String, i32>, String> {
    fn visit(
        key: &str,
        jobs: &BTreeMap<String, NormalizedV1Job>,
        levels: &mut BTreeMap<String, i32>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<i32, String> {
        if let Some(level) = levels.get(key) {
            return Ok(*level);
        }
        if !visiting.insert(key.to_string()) {
            return Err(format!(
                ".forge-ci.yml v1 jobs.needs contains a dependency cycle at '{key}'"
            ));
        }
        let job = jobs
            .get(key)
            .ok_or_else(|| format!(".forge-ci.yml v1 references missing job '{key}'"))?;
        let mut level = 0;
        for need in &job.needs {
            level = level.max(visit(need, jobs, levels, visiting)? + 1);
        }
        visiting.remove(key);
        levels.insert(key.to_string(), level);
        Ok(level)
    }

    let mut levels = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    for key in jobs.keys() {
        visit(key, jobs, &mut levels, &mut visiting)?;
    }
    Ok(levels)
}

fn parse_v1_timeout(field: &str, raw: Option<&str>) -> Result<Option<i32>, String> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(None);
    };
    let digit_count = raw
        .char_indices()
        .find(|(_, character)| !character.is_ascii_digit())
        .map(|(index, _)| index)
        .unwrap_or(raw.len());
    if digit_count == 0 || digit_count == raw.len() {
        return Err(format!(
            ".forge-ci.yml v1 {field} must use a positive duration with unit s, m, h, or d"
        ));
    }
    let value: i32 = raw[..digit_count]
        .parse()
        .map_err(|_| format!(".forge-ci.yml v1 {field} duration is too large"))?;
    if value <= 0 {
        return Err(format!(
            ".forge-ci.yml v1 {field} must use a positive duration"
        ));
    }
    let seconds = match &raw[digit_count..] {
        "s" => value,
        "m" => value
            .checked_mul(60)
            .ok_or_else(|| format!(".forge-ci.yml v1 {field} duration is too large"))?,
        "h" => value
            .checked_mul(3600)
            .ok_or_else(|| format!(".forge-ci.yml v1 {field} duration is too large"))?,
        "d" => value
            .checked_mul(86_400)
            .ok_or_else(|| format!(".forge-ci.yml v1 {field} duration is too large"))?,
        _ => {
            return Err(format!(
                ".forge-ci.yml v1 {field} must use duration unit s, m, h, or d"
            ));
        }
    };
    if seconds > 86_400 {
        return Err(format!(".forge-ci.yml v1 {field} must not exceed 24h"));
    }
    Ok(Some(seconds))
}

fn normalize_v1_tags(field: &str, tags: Vec<String>) -> Result<Vec<String>, String> {
    if tags.len() > 64 {
        return Err(format!(".forge-ci.yml v1 {field} supports at most 64 tags"));
    }
    let mut normalized = BTreeSet::new();
    for tag in tags {
        let tag = tag.trim();
        if !is_valid_runner_tag(tag) {
            return Err(format!(
                ".forge-ci.yml v1 {field} tag '{tag}' must match ^[a-z0-9][a-z0-9._-]{{0,62}}$"
            ));
        }
        normalized.insert(tag.to_string());
    }
    Ok(normalized.into_iter().collect())
}

fn normalize_v1_secret_names(field: &str, names: Vec<String>) -> Result<Vec<String>, String> {
    if names.len() > 64 {
        return Err(format!(
            ".forge-ci.yml v1 {field} supports at most 64 secrets"
        ));
    }
    let mut normalized = BTreeSet::new();
    for name in names {
        let name = name.trim();
        if !is_valid_v1_secret_name(name) {
            return Err(format!(
                ".forge-ci.yml v1 {field} secret '{name}' must match ^[A-Z][A-Z0-9_]{{0,127}}$"
            ));
        }
        normalized.insert(name.to_string());
    }
    Ok(normalized.into_iter().collect())
}

fn normalize_v1_artifact_paths(field: &str, paths: Vec<String>) -> Result<Vec<String>, String> {
    if paths.len() > 32 {
        return Err(format!(
            ".forge-ci.yml v1 {field} supports at most 32 paths"
        ));
    }
    let mut normalized = BTreeSet::new();
    for path in paths {
        let path = path.trim();
        if !is_valid_v1_artifact_path(path) {
            return Err(format!(
                ".forge-ci.yml v1 {field} path '{path}' must be a safe relative file path"
            ));
        }
        normalized.insert(path.to_string());
    }
    Ok(normalized.into_iter().collect())
}

fn is_valid_runner_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_valid_v1_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_uppercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn is_valid_v1_artifact_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains('\\')
        && !path.contains(':')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn is_valid_v1_job_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    key.len() <= 63
        && first.is_ascii_alphabetic()
        && chars.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-')
        })
}

fn validate_ci_stages(stages: &[CiStage]) -> Result<(), String> {
    if stages.is_empty() {
        return Err(".forge-ci.yml must define at least one stage".into());
    }
    for stage in stages {
        if stage.name.trim().is_empty() || stage.jobs.is_empty() {
            return Err("every stage must have a name and at least one job".into());
        }
        for job in &stage.jobs {
            if job.name.trim().is_empty()
                || job.command.trim().is_empty()
                || !is_safe_image_reference(&job.image)
                || job
                    .required_tags
                    .iter()
                    .any(|tag| !is_valid_runner_tag(tag))
                || job
                    .required_secrets
                    .iter()
                    .any(|secret| !is_valid_v1_secret_name(secret))
            {
                return Err(
                    "every job needs a name, command, safe image reference, safe runner tags and safe secret names"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

fn is_safe_image_reference(image: &str) -> bool {
    let name = match image.split_once('@') {
        Some((name, digest)) => {
            let Some(hash) = digest.strip_prefix("sha256:") else {
                return false;
            };
            if hash.len() != 64
                || !hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            {
                return false;
            }
            name
        }
        None => image,
    };
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '/' | ':' | '.' | '_' | '-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_and_retired_recipes() {
        assert_eq!(
            parse_pipeline_config(None).unwrap_err(),
            "Required .forge-ci.yml is missing"
        );
        for source in [
            "version: 1\njobs:\n  compile:\n    commands: [make]\n    timeout: ''",
            "stages: []",
            "stages:\n  - name: build\n    jobs: []",
            "stages:\n  - name: build\n    jobs:\n      - name: compile\n        command: ''",
            "stages:\n  - name: build\n    jobs:\n      - name: compile\n        image: ../unsafe\n        command: echo nope",
        ] {
            assert!(parse_pipeline_config(Some(source)).is_err(), "{source}");
        }
    }

    #[test]
    fn parses_v1_dag_into_topological_stages() {
        let parsed = parse_pipeline_config(Some(
            r#"
version: 1
defaults:
  image: alpine:3.21
  timeout: 20m
  tags: [linux, docker]
jobs:
  build:
    commands:
      - cargo build --release
  lint:
    commands:
      - cargo fmt --check
    allow_failure: true
    manual: true
  test:
    needs: [build, lint]
    image: rust:1.86
    timeout: 45m
    tags: [linux]
    secrets: [DEPLOY_TOKEN, AWS_ACCESS_KEY_ID, DEPLOY_TOKEN]
    artifacts:
      paths: [target/release/app.tar.gz, reports/junit.xml, reports/junit.xml]
    commands:
      - cargo test
      - cargo clippy --all-targets
"#,
        ))
        .expect("valid v1 configuration");

        assert!(!parsed.stages[0].jobs[0].manual);
        assert!(parsed.stages[0].jobs[1].manual);
        let snapshot = build_pipeline_plan_snapshot(
            "main",
            Some("abc123"),
            "repository",
            String::new(),
            &parsed,
        );
        assert_eq!(snapshot.plan["jobs"][0]["manual"], false);
        assert_eq!(snapshot.plan["jobs"][1]["manual"], true);
        assert_eq!(
            parsed
                .stages
                .iter()
                .map(|stage| stage.name.as_str())
                .collect::<Vec<_>>(),
            ["dag-0", "dag-1"]
        );
        assert_eq!(
            parsed.stages[0]
                .jobs
                .iter()
                .map(|job| job.name.as_str())
                .collect::<Vec<_>>(),
            ["build", "lint"]
        );
        assert_eq!(parsed.stages[0].jobs[0].timeout_seconds, Some(1200));
        assert_eq!(
            parsed.stages[0].jobs[0].required_tags,
            vec!["docker".to_string(), "linux".to_string()]
        );
        assert!(parsed.stages[0].jobs[1].allow_failure);
        assert_eq!(
            parsed.stages[0].jobs[1].required_tags,
            vec!["docker".to_string(), "linux".to_string()]
        );
        assert_eq!(parsed.stages[1].jobs[0].name, "test");
        assert_eq!(parsed.stages[1].jobs[0].image, "rust:1.86");
        assert_eq!(parsed.stages[1].jobs[0].timeout_seconds, Some(2700));
        assert_eq!(
            parsed.stages[1].jobs[0].required_tags,
            vec!["linux".to_string()]
        );
        assert_eq!(
            parsed.stages[1].jobs[0].required_secrets,
            vec!["AWS_ACCESS_KEY_ID".to_string(), "DEPLOY_TOKEN".to_string()]
        );
        assert_eq!(
            parsed.stages[1].jobs[0].artifact_paths,
            vec![
                "reports/junit.xml".to_string(),
                "target/release/app.tar.gz".to_string()
            ]
        );
        assert_eq!(
            parsed.stages[1].jobs[0].command,
            "set -e\ncargo test\ncargo clippy --all-targets"
        );
    }

    #[test]
    fn v1_pipeline_plan_is_deterministic_and_records_needs() {
        let raw_config = r#"
version: 1
jobs:
  package:
    needs: [test]
    commands: ["tar -cf app.tar target/release/app"]
  build:
    commands: ["cargo build --release"]
  test:
    needs: [build]
    commands: ["cargo test"]
"#;
        let parsed = parse_pipeline_config(Some(raw_config)).expect("valid v1");
        let first = build_pipeline_plan_snapshot(
            "main",
            Some("abc123"),
            "repository",
            raw_config.into(),
            &parsed,
        );
        let second = build_pipeline_plan_snapshot(
            "main",
            Some("abc123"),
            "repository",
            raw_config.into(),
            &parsed,
        );

        assert_eq!(first.parser_version, "forge-dsl/1.0.0");
        assert_eq!(first.plan_sha256, second.plan_sha256);
        assert_eq!(first.config_sha256, second.config_sha256);
        assert_eq!(first.plan["format"], "v1-dag");
        assert_eq!(first.plan["version"], 1);
        assert_eq!(first.plan["jobs"].as_array().unwrap().len(), 3);
        assert_eq!(
            first.plan["jobs"][0]["required_tags"],
            serde_json::json!([])
        );
        assert_eq!(
            first.plan["jobs"][0]["required_secrets"],
            serde_json::json!([])
        );
        assert_eq!(
            first.plan["jobs"][0]["artifact_paths"],
            serde_json::json!([])
        );
        assert_eq!(first.plan["dependencies"].as_array().unwrap().len(), 2);
        assert_eq!(first.plan["dependencies"][0]["from"], "build");
        assert_eq!(first.plan["dependencies"][0]["to"], "test");
        assert_eq!(first.plan["dependencies"][1]["from"], "test");
        assert_eq!(first.plan["dependencies"][1]["to"], "package");
    }

    #[test]
    fn pipeline_accepts_sha256_image_pins() {
        let digest = format!("sha256:{}", "a1".repeat(32));
        let default_image = format!("alpine@{digest}");
        let job_image = format!("registry.example:5000/team/build:stable@{digest}");
        for (source, expected) in [
            (
                format!(
                    "version: 1\ndefaults:\n  image: {default_image}\njobs:\n  build:\n    commands: [echo build]\n"
                ),
                &default_image,
            ),
            (
                format!(
                    "version: 1\ndefaults:\n  image: {default_image}\njobs:\n  build:\n    image: {job_image}\n    commands: [echo build]\n"
                ),
                &job_image,
            ),
        ] {
            let parsed = parse_pipeline_config(Some(&source)).expect("valid SHA-256 image pin");
            assert_eq!(&parsed.stages[0].jobs[0].image, expected);
        }
    }

    #[test]
    fn rejects_malformed_image_digest() {
        for image in [
            "alpine@sha256:".to_owned(),
            format!("alpine@sha256:{}", "a".repeat(63)),
            format!("alpine@sha256:{}", "a".repeat(65)),
            format!("alpine@sha256:{}", "g".repeat(64)),
            format!("@sha256:{}", "a".repeat(64)),
            format!("../alpine@sha256:{}", "a".repeat(64)),
            format!("alpine;echo@sha256:{}", "a".repeat(64)),
            format!("alpine@sha256:{}@sha256:{}", "a".repeat(64), "a".repeat(64)),
            format!("alpine@sha512:{}", "a".repeat(64)),
        ] {
            assert!(!is_safe_image_reference(&image), "{image}");
            let source = format!(
                "version: 1\ndefaults:\n  image: '{image}'\njobs:\n  build:\n    commands: [echo build]\n"
            );
            assert!(parse_pipeline_config(Some(&source)).is_err(), "{image}");
        }
    }

    #[test]
    fn helm_delivery_of_a_completed_publication_has_no_build_jobs() {
        let source = r#"version: 1
jobs:
  deploy:
    helm_deploy:
      environment_id: 6d589eaa-95e8-4d1b-99af-5a00686dea77
      source_pipeline_id: 3a10c3aa-c2f5-45ac-b14f-76651725003b
      images:
        images.web:
          job: build
          artifact: out/image.json
      receipt_artifact: out/deploy.json
"#;
        let parsed = parse_pipeline_config(Some(source)).unwrap();
        let snapshot = build_pipeline_plan_snapshot(
            "main",
            Some(&"a".repeat(40)),
            "development_workspace",
            source.into(),
            &parsed,
        );
        let entries = snapshot.plan["jobs"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]["helm_deploy"]["source_pipeline_id"],
            "3a10c3aa-c2f5-45ac-b14f-76651725003b"
        );
        assert!(
            parse_pipeline_config(Some(&source.replace(
                "  deploy:",
                "  other:\n    commands: [echo other]\n  deploy:",
            )))
            .is_err()
        );
    }

    #[test]
    fn publication_and_helm_jobs_bind_exact_producers_without_changing_ordinary_jobs() {
        let source = r#"version: 1
jobs:
  test:
    image: alpine:3.21
    commands: [echo test]
  build:
    needs: [test]
    image_publish:
      context: .
      dockerfile: Dockerfile
      repository: registry.test/ci/app
      descriptor_artifact: out/build.json
      published_artifact: out/image.json
  deploy:
    needs: [build]
    helm_deploy:
      environment_id: 6d589eaa-95e8-4d1b-99af-5a00686dea77
      images:
        images.web:
          job: build
          artifact: out/image.json
      receipt_artifact: out/deploy.json
"#;
        let parsed = parse_pipeline_config(Some(source)).unwrap();
        assert!(!parsed.has_workspace_deploy());
        assert!(!parsed.has_image_build());
        let snapshot = build_pipeline_plan_snapshot(
            "main",
            Some(&"a".repeat(40)),
            "repository",
            source.into(),
            &parsed,
        );
        let entries = snapshot.plan["jobs"].as_array().unwrap();
        let test = entries.iter().find(|entry| entry["key"] == "test").unwrap();
        assert!(test.get("image_publish").is_none());
        assert!(test.get("helm_deploy").is_none());
        assert_eq!(test["commands"], serde_json::json!(["echo test"]));
        let mut rollback = parse_pipeline_config(Some(source)).unwrap();
        rollback
            .helm_rollback_only(Uuid::parse_str("6d589eaa-95e8-4d1b-99af-5a00686dea77").unwrap())
            .unwrap();
        assert_eq!(rollback.stages.len(), 1);
        assert_eq!(rollback.stages[0].jobs.len(), 1);
        assert_eq!(rollback.stages[0].jobs[0].command, "forge:helm-deploy");
        assert!(rollback.plan.jobs[0].needs.is_empty());
        assert!(rollback.plan.dependencies.is_empty());
        // Renaming both ends is a legitimate neighboring configuration.
        assert!(
            parse_pipeline_config(Some(&source.replace("out/image.json", "out/renamed.json")))
                .is_ok()
        );
        for changed in [
            source.replace("          artifact: out/image.json", "          artifact: out/other.json"),
            source.replace("needs: [build]", "needs: [test]"),
            "version: 1\njobs:\n  test:\n    commands: [echo ordinary]\n    image_publish: null\n".into(),
            "version: 1\njobs:\n  test:\n    commands: [echo ordinary]\n    helm_deploy: null\n".into(),
            "stages:\n- name: legacy\n  jobs:\n  - name: test\n    command: echo ordinary\n    image_publish: null\n".into(),
            source.replace(
                "image_publish:",
                "commands: [echo forged]\n    image_publish:",
            ),
        ] {
            assert!(parse_pipeline_config(Some(&changed)).is_err(),"{changed}");
        }
    }

    #[test]
    fn rejects_invalid_v1_dag_configuration() {
        for source in [
            "version: 1\njobs: {}\n",
            "version: 2\njobs:\n  build:\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    needs: [missing]\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    needs: [test]\n    commands: [echo build]\n  test:\n    needs: [build]\n    commands: [echo test]\n",
            "version: 1\njobs:\n  build:\n    commands: []\n",
            "version: 1\njobs:\n  build:\n    timeout: 25h\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    tags: [Prod]\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    secrets: [deploy_token]\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    artifacts:\n      paths: []\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    artifacts:\n      paths: [../target]\n    commands: [echo build]\n",
            "version: 1\njobs:\n  build:\n    artifacts:\n      paths: [target\\\\app.bin]\n    commands: [echo build]\n",
        ] {
            assert!(parse_pipeline_config(Some(source)).is_err(), "{source}");
        }
    }
}
