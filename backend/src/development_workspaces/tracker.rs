//! Exact Tracker owner reads for task metadata and workspace assignment.
use crate::{api::ApiError, config::TrackerOwnerConfig};
use pdlc_shared::{
    project_spaces::{
        ProjectContextSelector, ProjectSpaceContextBatch, ProjectSpaceContextQuery,
        ProjectSpaceOwnerQuery, ProjectSpaceOwnerReadback, ProjectSpaceOwnerSelector,
    },
    resource_context::{NamespaceRef, TaskRef},
    space_access::{ProjectRef, SpaceReadDelegation, SpaceRef},
    view_selection::{ViewRepositories, ViewRepositoryPage, ViewRepositoryQuery, ViewSelection},
};
use reqwest::{Client, StatusCode, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, time::Duration};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum TrackerReadError {
    #[error("Tracker denied the requested context")]
    Denied,
    #[error("workspace_task_not_in_project")]
    TaskNotInProject,
    #[error("{0}")]
    ContextChanged(&'static str),
    #[error("workspace_tracker_context_invalid")]
    InvalidContext,
    #[error("workspace_tracker_reader_unavailable")]
    Unavailable,
    #[error(transparent)]
    Configuration(#[from] crate::space_owner::OwnerConfigError),
}

fn unavailable() -> ApiError {
    TrackerReadError::Unavailable.into()
}

fn owner_config() -> TrackerOwnerConfig {
    TrackerOwnerConfig::from_source(|key| std::env::var(key).ok())
}

pub(crate) async fn read_task(
    config: &TrackerOwnerConfig,
    space: &SpaceRef,
    tracker_instance: Uuid,
    project: Uuid,
    identifier: &str,
) -> Result<(Uuid, String), TrackerReadError> {
    let (client, base, token) =
        reader(config, space.registry_instance_id, tracker_instance).await?;
    tokio::time::timeout(
        Duration::from_secs(3),
        resolve(
            &client,
            &base,
            &token,
            space,
            tracker_instance,
            Some(project),
            identifier,
        ),
    )
    .await
    .map_err(|_| TrackerReadError::Unavailable)?
}

async fn reader(
    config: &TrackerOwnerConfig,
    registry: Uuid,
    tracker_instance: Uuid,
) -> Result<(Client, Url, String), TrackerReadError> {
    if config.tracker_instance_id != Some(tracker_instance)
        || config.registry_instance_id != Some(registry)
    {
        return Err(TrackerReadError::Unavailable);
    }
    let raw = config
        .origin
        .as_deref()
        .ok_or(TrackerReadError::Unavailable)?;
    let base = Url::parse(raw).map_err(|_| TrackerReadError::Unavailable)?;
    if !matches!(base.scheme(), "http" | "https")
        || base.host_str().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.path() != "/"
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err(TrackerReadError::Unavailable);
    }
    let path = config
        .token_file
        .as_ref()
        .ok_or(TrackerReadError::Unavailable)?;
    let token = tokio::fs::read_to_string(path)
        .await
        .map_err(|_| TrackerReadError::Unavailable)?;
    if token.trim().is_empty() || token.len() > 65536 {
        return Err(TrackerReadError::Unavailable);
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| TrackerReadError::Unavailable)?;
    Ok((client, base, token.trim().to_owned()))
}

pub(crate) async fn read_namespace_task(
    namespace: &NamespaceRef,
    tracker: Uuid,
    identifier: &str,
) -> Result<(Uuid, String), ApiError> {
    let space = SpaceRef {
        registry_instance_id: namespace.registry_instance_id,
        space_id: namespace.namespace_id,
    };
    let (client, base, token) =
        reader(&owner_config(), space.registry_instance_id, tracker).await?;
    tokio::time::timeout(
        Duration::from_secs(3),
        resolve(&client, &base, &token, &space, tracker, None, identifier),
    )
    .await
    .map_err(|_| TrackerReadError::Unavailable)?
    .map_err(Into::into)
}

pub(super) async fn read_assignment(
    space: &SpaceRef,
    workspace: &cicd_infra::development_workspace::Workspace,
    task: Uuid,
    subject: Uuid,
    access: super::assignment::AssignmentAccess,
) -> Result<
    (
        super::assignment::WorkspaceAssignment,
        Option<super::assignment::WorkspacePreparation>,
        Option<Vec<pdlc_shared::task_delivery::DeliveryPullRequest>>,
        BTreeSet<Uuid>,
    ),
    ApiError,
> {
    let (client, base, token) = reader(
        &owner_config(),
        space.registry_instance_id,
        workspace.tracker_instance_id,
    )
    .await?;
    let url = base
        .join("api/v2/project-contexts/execution")
        .map_err(|_| unavailable())?;
    let tracker_instance_id = workspace.tracker_instance_id;
    let context = read_reply(
        client.post(url).json(&serde_json::json!({
            "space": space,
            "project": ProjectRef { tracker_instance_id, project_id: workspace.tracker_project_id },
            "task": TaskRef { tracker_instance_id, task_id: task },
        })),
        &token,
    )
    .await?;
    let forge = std::env::var("CICD_NAMESPACE__INSTANCE_ID")
        .ok()
        .and_then(|s| s.parse::<Uuid>().ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(unavailable)?;
    if context["execution"]["source_binding"]["forge_instance_id"] != forge.to_string() {
        return Err(ApiError::forbidden());
    }
    let (assignment, preparation) = super::assignment::WorkspaceAssignment::read(
        &context,
        space,
        workspace.tracker_instance_id,
        workspace.tracker_project_id,
        task,
        subject,
        workspace.repository_id,
        workspace.id,
        access,
    )?;
    let tested_pull_requests =
        serde_json::from_value(context["execution"]["tested_pull_requests"].clone())
            .map_err(|_| unavailable())?;
    let repository_ids = repository_ids(&context["execution"]["repository_ids"])?;
    if !repository_ids.contains(&workspace.repository_id) {
        return Err(ApiError::forbidden());
    }
    Ok((
        assignment,
        preparation,
        tested_pull_requests,
        repository_ids,
    ))
}

fn repository_ids(value: &Value) -> Result<BTreeSet<Uuid>, ApiError> {
    let ids: Vec<Uuid> = serde_json::from_value(value.clone()).map_err(|_| unavailable())?;
    let unique: BTreeSet<_> = ids.iter().copied().collect();
    if ids.len() != unique.len() || unique.iter().any(Uuid::is_nil) {
        return Err(unavailable());
    }
    Ok(unique)
}

pub(crate) async fn project_repositories(
    space: &SpaceRef,
    project: ProjectRef,
) -> Result<BTreeSet<Uuid>, ApiError> {
    let (client, base, token) = reader(
        &owner_config(),
        space.registry_instance_id,
        project.tracker_instance_id,
    )
    .await?;
    let forge = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")
        .map_err(TrackerReadError::Configuration)?;
    let request = serde_json::json!({"project":project,"space":space,"forge_instance_id":forge});
    let url = base
        .join("api/v2/project-repositories/readback")
        .map_err(|_| unavailable())?;
    let response = read_bounded_reply(client.post(url).json(&request), &token, 262144).await?;
    if response["project"] != request["project"]
        || response["space"] != request["space"]
        || response["forge_instance_id"] != request["forge_instance_id"]
    {
        return Err(unavailable());
    }
    repository_ids(&response["repository_ids"])
}

pub(crate) async fn approved_planned_source(
    query: &pdlc_shared::project_spaces::PlannedSourceQuery,
) -> Result<pdlc_shared::project_spaces::ApprovedPlannedSource, ApiError> {
    let (client, base, token) = reader(
        &owner_config(),
        query.space.registry_instance_id,
        query.project.tracker_instance_id,
    )
    .await?;
    let url = base
        .join("api/v2/project-repositories/planned-source")
        .map_err(|_| unavailable())?;
    let response = read_bounded_reply(client.post(url).json(query), &token, 262144).await?;
    let response: pdlc_shared::project_spaces::ApprovedPlannedSource =
        serde_json::from_value(response).map_err(|_| unavailable())?;
    if !response.valid_for(query) {
        return Err(unavailable());
    }
    Ok(response)
}

pub(crate) async fn require_task_repository(
    namespace: &NamespaceRef,
    task: &TaskRef,
    repository: Uuid,
) -> Result<(), ApiError> {
    let space = SpaceRef {
        registry_instance_id: namespace.registry_instance_id,
        space_id: namespace.namespace_id,
    };
    let (client, base, token) = reader(
        &owner_config(),
        space.registry_instance_id,
        task.tracker_instance_id,
    )
    .await?;
    let query = ProjectSpaceOwnerQuery {
        space: space.clone(),
        selector: ProjectSpaceOwnerSelector::Task { task: task.clone() },
    };
    let relation = owner_readback(&client, &base, &token, &query).await?;
    if !project_repositories(&space, relation.project)
        .await?
        .contains(&repository)
    {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

async fn read_reply(
    request: reqwest::RequestBuilder,
    token: &str,
) -> Result<Value, TrackerReadError> {
    read_bounded_reply(request, token, 262144)
        .await
        .map_err(|error| match error {
            TrackerReadError::Denied => TrackerReadError::TaskNotInProject,
            error => error,
        })
}

async fn read_bounded_reply(
    request: reqwest::RequestBuilder,
    token: &str,
    max_bytes: usize,
) -> Result<Value, TrackerReadError> {
    let mut response = request
        .bearer_auth(token)
        .header("accept-encoding", "identity")
        .header("cache-control", "no-store")
        .send()
        .await
        .map_err(|_| TrackerReadError::Unavailable)?;
    if matches!(
        response.status(),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ) {
        return Err(TrackerReadError::Denied);
    }
    if response.status() == StatusCode::CONFLICT {
        return Err(TrackerReadError::ContextChanged(
            "workspace_tracker_context_changed",
        ));
    }
    if response.status() != StatusCode::OK
        || response
            .headers()
            .get("content-encoding")
            .is_some_and(|v| v != "identity")
        || response
            .content_length()
            .is_some_and(|v| v > max_bytes as u64)
    {
        return Err(TrackerReadError::Unavailable);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| TrackerReadError::Unavailable)?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(TrackerReadError::Unavailable);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| TrackerReadError::Unavailable)
}

pub(crate) async fn view_repositories(
    spaces: Option<Vec<SpaceRef>>,
    projects: Vec<ProjectRef>,
    actor: SpaceReadDelegation,
    policy_revision: i64,
    binding_page: Option<ViewRepositoryPage>,
) -> Result<ViewRepositories, TrackerReadError> {
    let config = owner_config();
    let tracker = config
        .tracker_instance_id
        .ok_or(TrackerReadError::Unavailable)?;
    let registry = config
        .registry_instance_id
        .ok_or(TrackerReadError::Unavailable)?;
    if spaces.as_ref().is_some_and(|selected| {
        selected
            .iter()
            .any(|space| space.registry_instance_id != registry)
    }) || projects
        .iter()
        .any(|project| project.tracker_instance_id != tracker)
    {
        return Err(TrackerReadError::Denied);
    }
    let forge = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")?;
    let (client, base, token) = reader(&config, registry, tracker).await?;
    let mut query = ViewRepositoryQuery {
        tracker_instance_id: tracker,
        forge_instance_id: forge,
        actor,
        policy_revision,
        spaces,
        projects,
        binding_page,
    };
    let url = base
        .join("api/v2/project-repositories/query")
        .map_err(|_| TrackerReadError::Unavailable)?;
    let read = async |query: &ViewRepositoryQuery| -> Result<ViewRepositories, TrackerReadError> {
        let value = read_bounded_reply(
            client.post(url.clone()).json(query),
            &token,
            ViewRepositories::MAX_RESPONSE_BYTES,
        )
        .await?;
        let matched: ViewRepositories =
            serde_json::from_value(value).map_err(|_| TrackerReadError::Unavailable)?;
        if !matched.valid_for(query, time::OffsetDateTime::now_utc().unix_timestamp()) {
            return Err(TrackerReadError::Unavailable);
        }
        Ok(matched)
    };
    let mut result = read(&query).await?;
    while result.has_more {
        let after = result
            .bindings
            .last()
            .cloned()
            .ok_or(TrackerReadError::Unavailable)?;
        query
            .binding_page
            .as_mut()
            .ok_or(TrackerReadError::Unavailable)?
            .after = Some(after);
        let matched = read(&query).await?;
        if matched.spaces != result.spaces {
            return Err(TrackerReadError::Unavailable);
        }
        result.validity.valid_until = result
            .validity
            .valid_until
            .min(matched.validity.valid_until);
        result.validity.observed_at = result
            .validity
            .observed_at
            .min(matched.validity.observed_at);
        if !result.validity.valid_at(
            time::OffsetDateTime::now_utc().unix_timestamp(),
            query.actor.validity.valid_until,
        ) {
            return Err(TrackerReadError::Denied);
        }
        result.has_more = matched.has_more;
        result.bindings.extend(matched.bindings);
    }
    if let Some(expected) = &result.binding_revision {
        let mut snapshot = Sha256::new();
        for binding in &result.bindings {
            snapshot.update(binding.space.registry_instance_id.as_bytes());
            snapshot.update(binding.space.space_id.as_bytes());
            snapshot.update(binding.repository_id.as_bytes());
        }
        if format!("{:x}", snapshot.finalize()) != *expected {
            return Err(TrackerReadError::Unavailable);
        }
    }
    Ok(result)
}

pub(crate) async fn require_project(space: &SpaceRef, project: ProjectRef) -> Result<(), ApiError> {
    let tracker = project.tracker_instance_id;
    let (client, base, token) =
        reader(&owner_config(), space.registry_instance_id, tracker).await?;
    let query = ProjectSpaceOwnerQuery {
        space: space.clone(),
        selector: ProjectSpaceOwnerSelector::Project { project },
    };
    let proof = owner_readback(&client, &base, &token, &query).await?;
    if proof.archived {
        return Err(ApiError::conflict("workspace_tracker_project_archived"));
    }
    Ok(())
}

pub(super) async fn registration_projects(
    space: SpaceRef,
    projects: Option<Vec<ProjectRef>>,
    actor: SpaceReadDelegation,
    policy_revision: i64,
    limit: u32,
    offset: u32,
) -> Result<ProjectSpaceContextBatch, ApiError> {
    project_contexts(
        ProjectContextSelector::Catalog {
            selection: ViewSelection {
                spaces: Some(vec![space]),
                projects,
            },
            limit,
            offset,
            all_matching_spaces: false,
            q: None,
        },
        actor,
        policy_revision,
    )
    .await
}

pub(crate) async fn project_contexts(
    selector: ProjectContextSelector,
    actor: SpaceReadDelegation,
    policy_revision: i64,
) -> Result<ProjectSpaceContextBatch, ApiError> {
    let config = owner_config();
    let tracker = config.tracker_instance_id.ok_or_else(unavailable)?;
    let registry = config.registry_instance_id.ok_or_else(unavailable)?;
    match &selector {
        ProjectContextSelector::Catalog { selection, .. }
            if selection.spaces.as_ref().is_some_and(|spaces| {
                spaces
                    .iter()
                    .any(|space| space.registry_instance_id != registry)
            }) =>
        {
            return Err(ApiError::forbidden());
        }
        ProjectContextSelector::Projects { projects }
            if projects
                .iter()
                .any(|project| project.tracker_instance_id != tracker) =>
        {
            return Err(ApiError::forbidden());
        }
        _ => (),
    }
    let (client, base, token) = reader(&config, registry, tracker).await?;
    let query = ProjectSpaceContextQuery {
        schema_version: 1,
        tracker_instance_id: tracker,
        actor,
        policy_revision,
        selector,
    };
    let url = base
        .join("api/v2/project-contexts/query")
        .map_err(|_| unavailable())?;
    let value = read_bounded_reply(
        client.post(url).json(&query),
        &token,
        ProjectSpaceContextBatch::MAX_RESPONSE_BYTES,
    )
    .await?;
    let result: ProjectSpaceContextBatch =
        serde_json::from_value(value).map_err(|_| unavailable())?;
    if !result.valid_for(&query, time::OffsetDateTime::now_utc().unix_timestamp()) {
        return Err(unavailable());
    }
    Ok(result)
}

async fn resolve(
    client: &Client,
    base: &Url,
    token: &str,
    space: &SpaceRef,
    tracker_instance: Uuid,
    project: Option<Uuid>,
    identifier: &str,
) -> Result<(Uuid, String), TrackerReadError> {
    let selector = match identifier.parse::<Uuid>() {
        Ok(task_id) => ProjectSpaceOwnerSelector::Task {
            task: TaskRef {
                tracker_instance_id: tracker_instance,
                task_id,
            },
        },
        Err(_) => ProjectSpaceOwnerSelector::TaskKey {
            tracker_instance_id: tracker_instance,
            task_key: identifier.into(),
        },
    };
    let query = ProjectSpaceOwnerQuery {
        space: space.clone(),
        selector,
    };
    let proof = owner_readback(client, base, token, &query).await?;
    if project.is_some_and(|expected| expected != proof.project.project_id) {
        return Err(TrackerReadError::ContextChanged(
            "workspace_task_context_changed",
        ));
    }
    match (proof.task, proof.task_key) {
        (Some(task), Some(key)) => Ok((task.task_id, key)),
        _ => Err(TrackerReadError::Unavailable),
    }
}

async fn owner_readback(
    client: &Client,
    base: &Url,
    token: &str,
    query: &ProjectSpaceOwnerQuery,
) -> Result<ProjectSpaceOwnerReadback, TrackerReadError> {
    let tracker = query.selector.tracker_instance_id();
    if !query.valid_for(tracker) {
        return Err(TrackerReadError::InvalidContext);
    }
    let url = base
        .join("api/v2/project-contexts/readback")
        .map_err(|_| TrackerReadError::Unavailable)?;
    let value = read_reply(client.post(url).json(query), token).await?;
    let proof: ProjectSpaceOwnerReadback =
        serde_json::from_value(value).map_err(|_| TrackerReadError::Unavailable)?;
    if !proof.valid_for(
        query,
        tracker,
        time::OffsetDateTime::now_utc().unix_timestamp(),
    ) {
        return Err(TrackerReadError::ContextChanged(
            "workspace_tracker_context_changed",
        ));
    }
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::post};
    use serde_json::json;

    #[tokio::test]
    async fn tracker_denial_keeps_the_task_and_catalog_error_contracts() {
        let app = Router::new()
            .route(
                "/denied",
                post(|| async { axum::http::StatusCode::FORBIDDEN }),
            )
            .route(
                "/missing",
                post(|| async { axum::http::StatusCode::NOT_FOUND }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder().no_proxy().build().unwrap();
        for path in ["denied", "missing"] {
            let request = || client.post(format!("{origin}/{path}"));
            let denied = read_bounded_reply(request(), "fixture-reader", 256)
                .await
                .unwrap_err();
            assert!(matches!(denied, TrackerReadError::Denied));
            let catalog = ApiError::from(denied);
            assert_eq!(catalog.status, axum::http::StatusCode::FORBIDDEN);
            let task = ApiError::from(read_reply(request(), "fixture-reader").await.unwrap_err());
            assert_eq!(task.status, axum::http::StatusCode::BAD_REQUEST);
            assert_eq!(task.message, "workspace_task_not_in_project");
        }
        server.abort();
    }

    #[tokio::test]
    async fn namespace_reader_resolves_keys_and_uuids_and_refuses_foreign_or_inactive_context() {
        for (key_lookup, changed) in [
            (true, "none"),
            (false, "none"),
            (true, "project"),
            (false, "archive"),
            (false, "uuid"),
            (true, "space"),
            (true, "key"),
            (true, "expired"),
        ] {
            let space = SpaceRef {
                registry_instance_id: Uuid::new_v4(),
                space_id: Uuid::new_v4(),
            };
            let instance = Uuid::new_v4();
            let project = Uuid::new_v4();
            let task = Uuid::new_v4();
            let key = "PROJECT-17".to_owned();
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let mut context = json!({
                "space": space,
                "project":{"tracker_instance_id":instance,"project_id":project},
                "task":{"tracker_instance_id":instance,"task_id":task},"task_key":key,
                "links_revision":2,"lifecycle_revision":1,"archived":false,
                "validity":{"observed_at":now,"valid_until":now+30}
            });
            let expected_selector = if key_lookup {
                json!({"kind":"task_key","tracker_instance_id":instance,"task_key":key})
            } else {
                json!({"kind":"task","task":{"tracker_instance_id":instance,"task_id":task}})
            };
            let expected = json!({"space":context["space"],"selector":expected_selector});
            match changed {
                "project" => context["project"]["project_id"] = json!(Uuid::new_v4()),
                "archive" => context["archived"] = json!(true),
                "uuid" => context["task"]["task_id"] = json!(Uuid::new_v4()),
                "space" => context["space"]["space_id"] = json!(Uuid::new_v4()),
                "key" => context["task_key"] = json!("PROJECT-18"),
                "expired" => context["validity"]["valid_until"] = json!(now),
                _ => {}
            }
            let app = Router::new().route(
                "/api/v2/project-contexts/readback",
                post(move |headers: HeaderMap, Json(input): Json<Value>| {
                    let context = context.clone();
                    let expected = expected.clone();
                    async move {
                        assert_eq!(headers["authorization"], "Bearer fixture-namespace-reader");
                        assert_eq!(input, expected);
                        Json(context)
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let private = tempfile::tempdir().unwrap();
            let token_file = private.path().join("tracker-reader");
            std::fs::write(&token_file, "fixture-namespace-reader").unwrap();
            let config = TrackerOwnerConfig {
                registry_instance_id: Some(space.registry_instance_id),
                tracker_instance_id: Some(instance),
                origin: Some(format!("http://{}", listener.local_addr().unwrap())),
                token_file: Some(token_file),
            };
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let identifier = if key_lookup {
                key.clone()
            } else {
                task.to_string()
            };
            let result = read_task(&config, &space, instance, project, &identifier).await;
            server.abort();
            let _ = server.await;
            if changed == "none" {
                assert_eq!(result.unwrap(), (task, key));
            } else {
                let error = ApiError::from(result.unwrap_err());
                assert!(!error.message.contains("fixture-namespace-reader"));
            }
        }
    }
}
