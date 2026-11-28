//! Delivery configuration HTTP entry points.
use crate::execution::delivery_config::{self as operations, CreateConfig, DeliveryError};
use crate::{
    api::{ApiError, AppState},
    request_identity::VerifiedRequestIdentity,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
};
use cicd_infra::delivery_configs::{self as store, ConfigFilters, ConfigPage, DeliveryConfig};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

impl From<DeliveryError> for ApiError {
    fn from(error: DeliveryError) -> Self {
        match error {
            DeliveryError::NotFound => Self::not_found(),
            DeliveryError::InvalidReadback | DeliveryError::InvalidRepository => {
                Self::service_unavailable(error.to_string())
            }
            DeliveryError::Unavailable => Self::unavailable(),
            DeliveryError::Invalid(message) => Self::bad_request(message),
            DeliveryError::Conflict(message) => Self::conflict(message),
            DeliveryError::Storage(source) => Self::internal(source),
            DeliveryError::Catalog(source) => source.into(),
            DeliveryError::Origin(source) => source.into(),
            DeliveryError::Membership(source) => source.into(),
            DeliveryError::View(source) => source.into(),
        }
    }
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
    let configuration = operations::get(super::pool(&state)?, id, &claims).await?;
    Ok(Json(configuration))
}
#[utoipa::path(get,operation_id="forge_delivery_readback",path="/api/v1/catalog/repositories/{id}/delivery-config-operations/{operation}",tag="delivery-configurations",params(("id"=Uuid,Path),("operation"=Uuid,Path)),responses((status=200,body=DeliveryConfig),(status=404,description="Original operation not found")))]
pub async fn readback(
    State(state): State<Arc<AppState>>,
    Path((id, operation)): Path<(Uuid, Uuid)>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    let configuration =
        operations::readback(super::pool(&state)?, id, operation, claims.sub).await?;
    Ok(Json(configuration))
}
async fn read_configs(
    state: &AppState,
    repo: Option<Uuid>,
    query: ConfigQuery,
    identity: &VerifiedRequestIdentity,
) -> Result<Response, ApiError> {
    let pool = super::pool(state)?;
    if query.registry_instance_id.is_some() != query.namespace_id.is_some() {
        return Err(ApiError::bad_request("invalid_namespace_ref"));
    }
    identity.require_scope("ci-cd:read")?;
    let selection =
        crate::workspace_spaces::parse_view_selection(query.view_spaces, query.view_projects)?;
    let filters = ConfigFilters {
        repository: repo,
        unbound: query.unbound.unwrap_or(false),
        search: query.search.as_deref().unwrap_or_default(),
        registry: query.registry_instance_id,
        namespace: query.namespace_id,
        managed: query.managed.unwrap_or(false),
    };
    let (page, catalog) = operations::list(
        pool,
        identity,
        selection,
        &filters,
        query.limit.unwrap_or(50).clamp(1, 100),
        query.offset.unwrap_or(0).max(0),
    )
    .await?;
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
    read_configs(&state, None, query, &identity).await
}
#[utoipa::path(get,operation_id="forge_delivery_list",path="/api/v1/catalog/repositories/{id}/delivery-configs",tag="delivery-configurations",params(("id"=Uuid,Path),ConfigQuery),responses((status=200,body=ConfigPage)))]
pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ConfigQuery>,
) -> Result<Response, ApiError> {
    read_configs(&state, Some(id), query, &identity).await
}
#[utoipa::path(post,operation_id="forge_delivery_create",path="/api/v1/catalog/repositories/{id}/delivery-configs",tag="delivery-configurations",params(("id"=Uuid,Path)),request_body=CreateConfig,responses((status=200,body=DeliveryConfig),(status=409,description="Original operation conflict")))]
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    identity: Option<Extension<crate::request_identity::VerifiedRequestIdentity>>,
    Json(input): Json<CreateConfig>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    let configuration = operations::create(
        state.namespace_admission_pool.as_ref(),
        &state.config.sdlc_workspace,
        id,
        claims.sub,
        identity.as_ref().map(|value| &value.0),
        input,
    )
    .await?;
    Ok(Json(configuration))
}

#[utoipa::path(put,operation_id="forge_repository_catalog_connect_delivery",path="/api/v1/catalog/repositories/{id}/delivery-configs/{project_id}",tag="namespaces",params(("id"=Uuid,Path),("project_id"=Uuid,Path)),responses((status=200,description="Explicit stable repository/config mapping")))]
pub(crate) async fn connect(
    State(state): State<Arc<AppState>>,
    Path((repository, configuration)): Path<(Uuid, Uuid)>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    identity: Option<Extension<VerifiedRequestIdentity>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    operations::connect(
        super::pool(&state)?,
        state.namespace_admission_pool.as_ref(),
        &state.config.sdlc_workspace,
        repository,
        configuration,
        &claims,
        identity.as_ref().map(|value| &value.0),
    )
    .await?;
    Ok(Json(
        serde_json::json!({"repository_id":repository,"project_id":configuration}),
    ))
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
    operations::set_push_policy(
        state.namespace_admission_pool.as_ref(),
        id,
        input.configuration_id,
        input.refs.as_deref(),
    )
    .await?;
    Ok(Json(input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        development_workspaces::tracker::TrackerReadError,
        execution::project_membership::MembershipError,
        namespace::ProjectionError,
        repository_catalog::{RepositoryAccessError, GitOriginError},
        space_admission::CatalogError,
    };
    use axum::http::StatusCode;

    #[test]
    fn delivery_errors_keep_their_http_contract() {
        for (error, status, message) in [
            (
                DeliveryError::Invalid("invalid_delivery_configuration"),
                StatusCode::BAD_REQUEST,
                "invalid_delivery_configuration",
            ),
            (
                DeliveryError::Conflict("delivery_operation_payload_conflict"),
                StatusCode::CONFLICT,
                "delivery_operation_payload_conflict",
            ),
            (
                RepositoryAccessError::ReadOnly.into(),
                StatusCode::CONFLICT,
                "namespace_resource_read_only",
            ),
            (
                RepositoryAccessError::Projection(ProjectionError::Missing).into(),
                StatusCode::SERVICE_UNAVAILABLE,
                "namespace_projection_missing",
            ),
            (
                GitOriginError::Invalid.into(),
                StatusCode::SERVICE_UNAVAILABLE,
                "invalid_public_git_origin",
            ),
            (
                MembershipError::Forbidden.into(),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                CatalogError::Tracker(TrackerReadError::Denied).into(),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                CatalogError::Tracker(TrackerReadError::Unavailable).into(),
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace_tracker_reader_unavailable",
            ),
            (
                CatalogError::Unavailable("view_repository_candidates_changed").into(),
                StatusCode::SERVICE_UNAVAILABLE,
                "view_repository_candidates_changed",
            ),
        ] {
            let mapped = ApiError::from(error);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
        }
    }
}
