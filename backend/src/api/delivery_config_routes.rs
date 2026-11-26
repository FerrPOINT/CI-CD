//! Delivery configuration HTTP entry points and admission.
use crate::api::{ApiError, AppState, authz_mw::VerifiedRequestIdentity};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
};
use cicd_infra::delivery_configs::{
    self as store, ConfigFilters, ConfigPage, ConfigVisibility, DeliveryConfig,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateConfig {
    pub operation_id: Uuid,
    pub name: String,
    pub default_branch: String,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PushConfig {
    pub configuration_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs: Option<Vec<String>>,
}
#[derive(Default, Deserialize, utoipa::IntoParams)]
pub struct ConfigQuery {
    pub view_spaces: Option<String>,
    pub view_projects: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub unbound: Option<bool>,
    pub managed: Option<bool>,
    pub registry_instance_id: Option<Uuid>,
    pub namespace_id: Option<Uuid>,
}
#[utoipa::path(get,operation_id="forge_delivery_get",path="/api/v1/delivery-configurations/{id}",tag="delivery-configurations",params(("id"=Uuid,Path)),responses((status=200,body=DeliveryConfig)))]
pub async fn get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    if !store::configuration_visible(pool, id, claims.role == "admin", claims.sub)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::not_found());
    }
    store::get(pool, id)
        .await
        .map_err(ApiError::internal)?
        .map(Json)
        .ok_or_else(ApiError::not_found)
}
#[utoipa::path(get,operation_id="forge_delivery_readback",path="/api/v1/catalog/repositories/{id}/delivery-config-operations/{operation}",tag="delivery-configurations",params(("id"=Uuid,Path),("operation"=Uuid,Path)),responses((status=200,body=DeliveryConfig),(status=404,description="Original operation not found")))]
pub async fn readback(
    State(state): State<Arc<AppState>>,
    Path((id, operation)): Path<(Uuid, Uuid)>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    let value = store::readback(
        state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
        operation,
        id,
        claims.sub,
    )
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(Json(serde_json::from_value(value).map_err(|_| {
        ApiError::service_unavailable("invalid_delivery_readback")
    })?))
}
async fn read_configs(
    pool: &sqlx::PgPool,
    repo: Option<Uuid>,
    query: ConfigQuery,
    identity: &VerifiedRequestIdentity,
) -> Result<Response, ApiError> {
    if query.registry_instance_id.is_some() != query.namespace_id.is_some() {
        return Err(ApiError::bad_request("invalid_namespace_ref"));
    }
    identity.require_scope("ci-cd:read")?;
    let user = identity.claims.sub;
    let admin = identity.claims.role == "admin";
    let unbound = query.unbound.unwrap_or(false);
    let selection =
        crate::workspace_spaces::parse_view_selection(query.view_spaces, query.view_projects)?;
    let scoped = selection.spaces.is_some() || selection.projects.is_some();
    let search = query.search.unwrap_or_default();
    let managed = query.managed.unwrap_or(false);
    let filters = ConfigFilters {
        repository: repo,
        unbound,
        search: &search,
        registry: query.registry_instance_id,
        namespace: query.namespace_id,
        managed,
    };
    let (registries, spaces) =
        crate::space_admission::space_ref_columns(selection.spaces.as_deref());
    let candidate_scope = (registries.as_deref(), spaces.as_deref());
    let probe_limit = crate::workspace_spaces::REPOSITORY_CANDIDATE_PROBE;
    let repository_ids = if selection
        .projects
        .as_ref()
        .is_some_and(|projects| !projects.is_empty())
        && (repo.is_some()
            || unbound
            || !search.is_empty()
            || query.namespace_id.is_some()
            || managed)
    {
        let ids = store::repository_candidates(pool, &filters, candidate_scope, probe_limit)
            .await
            .map_err(ApiError::internal)?;
        crate::workspace_spaces::bounded_repository_candidates(ids)
    } else {
        None
    };
    let catalog = if unbound && !scoped {
        None
    } else {
        Some(
            crate::workspace_spaces::view_catalog(
                pool,
                identity,
                selection,
                repository_ids.clone(),
            )
            .await?,
        )
    };
    let mut tx = crate::workspace_spaces::view_snapshot(pool).await?;
    if let Some(expected) = repository_ids.as_deref() {
        crate::workspace_spaces::check_repository_candidates(
            expected,
            &store::repository_candidates(&mut *tx, &filters, candidate_scope, probe_limit)
                .await
                .map_err(ApiError::internal)?,
        )?;
    }
    let groups = catalog
        .as_ref()
        .map_or(&[][..], |scope| scope.groups.as_slice());
    let (view_groups, view_repositories) = catalog
        .as_ref()
        .map_or((None, None), |scope| scope.view_bindings());
    let page = store::page(
        &mut tx,
        &filters,
        ConfigVisibility {
            admin,
            user,
            groups,
            scoped,
            bindings: (view_groups, view_repositories),
        },
        query.limit.unwrap_or(50).clamp(1, 100),
        query.offset.unwrap_or(0).max(0),
    )
    .await
    .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    let response = Json(page).into_response();
    match catalog {
        Some(scope) => scope.response(response),
        None => Ok(response),
    }
}
#[utoipa::path(get,operation_id="forge_delivery_unbound",path="/api/v1/delivery-configurations",tag="delivery-configurations",params(ConfigQuery),responses((status=200,body=ConfigPage)))]
pub(crate) async fn unbound(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ConfigQuery>,
) -> Result<Response, ApiError> {
    read_configs(
        state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
        None,
        query,
        &identity,
    )
    .await
}
#[utoipa::path(get,operation_id="forge_delivery_list",path="/api/v1/catalog/repositories/{id}/delivery-configs",tag="delivery-configurations",params(("id"=Uuid,Path),ConfigQuery),responses((status=200,body=ConfigPage)))]
pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ConfigQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    read_configs(pool, Some(id), query, &identity).await
}
#[utoipa::path(post,operation_id="forge_delivery_create",path="/api/v1/catalog/repositories/{id}/delivery-configs",tag="delivery-configurations",params(("id"=Uuid,Path)),request_body=CreateConfig,responses((status=200,body=DeliveryConfig),(status=409,description="Original operation conflict")))]
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    identity: Option<Extension<crate::api::authz_mw::VerifiedRequestIdentity>>,
    Json(input): Json<CreateConfig>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    if input.operation_id.is_nil()
        || input.name.trim().is_empty()
        || input.name.len() > 255
        || input.default_branch.trim().is_empty()
        || input.default_branch.len() > 255
    {
        return Err(ApiError::bad_request("invalid_delivery_configuration"));
    }
    let payload = serde_json::to_value(&input)
        .map_err(|_| ApiError::bad_request("invalid_delivery_configuration"))?;
    let pool = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    if let Some(row) = store::lock_and_load_operation(&mut tx, input.operation_id)
        .await
        .map_err(ApiError::internal)?
    {
        if row.repository_id != id || row.actor_id != claims.sub || row.payload != payload {
            return Err(ApiError::conflict("delivery_operation_payload_conflict"));
        }
        let readback = serde_json::from_value(row.readback)
            .map_err(|_| ApiError::service_unavailable("invalid_delivery_readback"))?;
        tx.commit().await.map_err(ApiError::internal)?;
        return Ok(Json(readback));
    }
    crate::repository_catalog::lock_catalog_write(&mut tx, id).await?;
    let row = store::ready_repository(&mut tx, id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("repository_not_ready_or_attached"))?;
    let url = if row.kind == "external" {
        row.external_url
            .ok_or_else(|| ApiError::service_unavailable("invalid_delivery_repository"))?
    } else {
        crate::repository_catalog::public_git_url(&row.group_slug, &row.slug)?
    };
    let configuration = Uuid::new_v4();
    let result = store::insert_configuration(
        &mut tx,
        store::NewConfiguration {
            configuration,
            repository: id,
            actor: claims.sub,
            name: input.name.trim(),
            url: &url,
            branch: input.default_branch.trim(),
        },
    )
    .await
    .map_err(ApiError::internal)?;
    crate::api::projects_routes::enroll_default_agents(
        &state,
        &mut tx,
        configuration,
        id,
        identity.as_ref().map(|value| &value.0),
    )
    .await?;
    let readback = serde_json::to_value(&result)
        .map_err(|_| ApiError::bad_request("invalid_delivery_configuration"))?;
    store::record_operation(
        &mut tx,
        input.operation_id,
        id,
        claims.sub,
        payload,
        configuration,
        readback,
    )
    .await
    .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(result))
}
#[utoipa::path(get,operation_id="forge_delivery_push_get",path="/api/v1/catalog/repositories/{id}/push-config",tag="delivery-configurations",params(("id"=Uuid,Path)),responses((status=200,body=PushConfig)))]
pub async fn push_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> Result<Json<PushConfig>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let result = store::push_policy(pool, id)
        .await
        .map_err(ApiError::internal)?;
    let (configuration_id, refs) = result.unwrap_or_default();
    Ok(Json(PushConfig {
        configuration_id,
        refs: if refs.is_empty() { None } else { Some(refs) },
    }))
}
#[utoipa::path(put,operation_id="forge_delivery_push_put",path="/api/v1/catalog/repositories/{id}/push-config",tag="delivery-configurations",params(("id"=Uuid,Path)),request_body=PushConfig,responses((status=200,body=PushConfig)))]
pub async fn push_put(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<PushConfig>,
) -> Result<Json<PushConfig>, ApiError> {
    if let Some(refs) = &input.refs {
        if refs.len() > 32
            || refs.iter().collect::<std::collections::BTreeSet<_>>().len() != refs.len()
        {
            return Err(ApiError::bad_request(
                "At most 32 distinct full Git refs are supported",
            ));
        }
        for reference in refs {
            if !reference.starts_with("refs/heads/") && !reference.starts_with("refs/tags/") {
                return Err(ApiError::bad_request(
                    "Push filters require full branch or tag refs",
                ));
            }
            if reference.len() > 255
                || !tokio::process::Command::new("git")
                    .args(["check-ref-format", reference])
                    .output()
                    .await
                    .map_err(|_| ApiError::bad_request("Git ref validation unavailable"))?
                    .status
                    .success()
            {
                return Err(ApiError::bad_request("Invalid push ref filter"));
            }
        }
    }
    let mut tx = crate::repository_catalog::catalog_write_lease(&state, id).await?;
    if let Some(config) = input.configuration_id {
        let matches = cicd_infra::projects::belongs_to_repository(&mut *tx, config, id)
            .await
            .map_err(ApiError::internal)?;
        if !matches {
            return Err(ApiError::conflict("push_configuration_repository_mismatch"));
        }
    }
    store::set_push_policy(&mut tx, id, input.configuration_id, input.refs.as_deref())
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(input))
}
