//! Materialize a repository from Tracker's durable owner-approved decomposition.
use crate::{
    api::{ApiError, AppState},
    repository_catalog::{self, CreateRepository},
};
use axum::{Extension, Json, Router, extract::State, routing::post};
use pdlc_shared::{resource_context::NamespaceRef, space_lifecycle::SpaceOwnerAuthority};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) use pdlc_shared::project_spaces::PlannedSourceQuery;

#[derive(Serialize, utoipa::ToSchema)]
pub(crate) struct ProvisionedSource {
    query: PlannedSourceQuery,
    repository: Value,
    source: crate::registered_source::VerifiedSource,
    configuration_id: Uuid,
}

#[utoipa::path(post,operation_id="forge_create_approved_planned_repository",path="/api/v2/project-repositories/planned-source",tag="namespaces",
    request_body=PlannedSourceQuery,responses((status=200,body=ProvisionedSource,description="Exact approved hosted repository"),(status=403,description="Registered provisioning service and owner approval required")))]
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    Extension(authority): Extension<SpaceOwnerAuthority>,
    Json(query): Json<PlannedSourceQuery>,
) -> Result<Json<ProvisionedSource>, ApiError> {
    if !authority.is_current()
        || !query.valid()
        || query.forge_instance_id
            != crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")
                .map_err(|_| ApiError::unavailable())?
    {
        return Err(ApiError::forbidden());
    }
    let approved = crate::development_workspaces::tracker::approved_planned_source(&query).await?;
    let anchor_workspace = approved.anchor_workspace_id;
    let workspace = approved.workspace_id;
    let slug = approved.slug.as_str();
    let approved_by = approved.approved_by.as_str();
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let group: Uuid=sqlx::query_scalar(
        "SELECT c.group_id FROM development_workspaces w JOIN repository_catalog r ON r.id=w.repository_id
         JOIN forge_space_catalog c ON c.group_id=r.group_id AND c.state='active'
         WHERE w.id=$1 AND w.tracker_instance_id=$2 AND w.tracker_project_id=$3 AND w.retired_at IS NULL
           AND c.registry_instance_id=$4 AND c.space_id=$5",
    ).bind(anchor_workspace).bind(query.project.tracker_instance_id).bind(query.project.project_id)
        .bind(query.space.registry_instance_id).bind(query.space.space_id).fetch_optional(pool).await.map_err(ApiError::internal)?
        .ok_or_else(ApiError::forbidden)?;
    if !authority.is_current() {
        return Err(ApiError::unauthorized());
    }
    let maintainer: Uuid = sqlx::query_scalar(
        "SELECT id FROM users WHERE central_sub=$1 AND enabled AND role<>'service_account'",
    )
    .bind(approved_by)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::forbidden)?;
    let clock = crate::git_host::GitDeadline::native(authority.monotonic_deadline())?;
    let created = repository_catalog::create_catalog_repository(
        state.clone(),
        group,
        CreateRepository {
            id: query.repository_id,
            slug: slug.to_owned(),
            kind: "hosted".into(),
            visibility: "private".into(),
            external_url: None,
            provider_refs: json!({}),
            initialize_default_branch: true,
            import_source: None,
            initial_document: None,
        },
        repository_catalog::CreationAuthority::Planned(clock),
    )
    .await;
    let Json(repository) = match created {
        Ok(repository) => repository,
        Err(error) => {
            let name_taken:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repository_catalog WHERE group_id=$1 AND slug=$2 AND id<>$3)")
                .bind(group).bind(slug).bind(query.repository_id).fetch_one(pool).await.map_err(ApiError::internal)?;
            if name_taken {
                return Err(ApiError::conflict("repository_name_conflict"));
            }
            return Err(error);
        }
    };
    let configuration = crate::execution::delivery_config::create_planned(
        pool,
        &state.config.sdlc_workspace,
        query.repository_id,
        maintainer,
        &authority,
        crate::execution::delivery_config::CreateConfig {
            operation_id: query.repository_id,
            name: slug.to_owned(),
            default_branch: "main".into(),
        },
    )
    .await?;
    crate::development_workspaces::repository_workspace::register(
        &state,
        workspace,
        configuration.id,
        &query.project,
        anchor_workspace,
        maintainer,
        slug,
        &authority,
    )
    .await?;
    let source = crate::registered_source::observe_created(
        &state,
        query.repository_id,
        NamespaceRef {
            registry_instance_id: query.space.registry_instance_id,
            namespace_id: query.space.space_id,
        },
        query.project.clone(),
        workspace,
    )
    .await?;
    if !authority.is_current() {
        return Err(ApiError::unauthorized());
    }
    Ok(Json(ProvisionedSource {
        query,
        repository,
        source,
        configuration_id: configuration.id,
    }))
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/project-repositories/planned-source", post(create))
        .route_layer(axum::middleware::from_fn(
            crate::space_owner::planned_source_auth,
        ))
}
