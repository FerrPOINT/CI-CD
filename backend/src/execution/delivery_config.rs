//! Catalog reads, command replay and admission for delivery configurations.

use cicd_app::auth::AccessClaims;
use cicd_infra::delivery_configs::{
    self as store, ConfigFilters, ConfigPage, ConfigVisibility, DeliveryConfig,
};
use pdlc_shared::view_selection::ViewSelection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    api::ApiError,
    config::SdlcWorkspaceConfig,
    repository_catalog::{catalog_database_error, catalog_write_lease_on_pool},
    request_identity::VerifiedRequestIdentity,
    space_admission::{self, CatalogRead},
    workspace_spaces,
};

pub(crate) async fn list(
    pool: &PgPool,
    identity: &VerifiedRequestIdentity,
    selection: ViewSelection,
    filters: &ConfigFilters<'_>,
    limit: i64,
    offset: i64,
) -> Result<(ConfigPage, Option<CatalogRead>), ApiError> {
    let scoped = selection.spaces.is_some() || selection.projects.is_some();
    let (registries, spaces) = space_admission::space_ref_columns(selection.spaces.as_deref());
    let candidate_scope = (registries.as_deref(), spaces.as_deref());
    let probe_limit = workspace_spaces::REPOSITORY_CANDIDATE_PROBE;
    let repository_ids = if selection
        .projects
        .as_ref()
        .is_some_and(|projects| !projects.is_empty())
        && (filters.repository.is_some()
            || filters.unbound
            || !filters.search.is_empty()
            || filters.namespace.is_some()
            || filters.managed)
    {
        let ids = store::repository_candidates(pool, filters, candidate_scope, probe_limit)
            .await
            .map_err(ApiError::internal)?;
        workspace_spaces::bounded_repository_candidates(ids)
    } else {
        None
    };
    let catalog = if filters.unbound && !scoped {
        None
    } else {
        Some(workspace_spaces::view_catalog(pool, identity, selection, repository_ids.clone()).await?)
    };
    let mut tx = cicd_infra::read_snapshot(pool).await.map_err(ApiError::internal)?;
    if let Some(expected) = repository_ids.as_deref() {
        let actual = store::repository_candidates(&mut *tx, filters, candidate_scope, probe_limit)
            .await
            .map_err(ApiError::internal)?;
        workspace_spaces::check_repository_candidates(expected, &actual)?;
    }
    let groups = catalog
        .as_ref()
        .map_or(&[][..], |scope| scope.groups.as_slice());
    let bindings = catalog
        .as_ref()
        .map_or((None, None), CatalogRead::view_bindings);
    let page = store::page(
        &mut tx,
        filters,
        ConfigVisibility {
            admin: identity.claims.role == "admin",
            user: identity.claims.sub,
            groups,
            scoped,
            bindings,
        },
        limit,
        offset,
    )
    .await
    .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok((page, catalog))
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateConfig {
    pub operation_id: Uuid,
    pub name: String,
    pub default_branch: String,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadError {
    #[error("delivery configuration or operation is unavailable to the actor")]
    NotFound,
    #[error("invalid stored delivery readback")]
    InvalidReadback,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(crate) async fn get(
    pool: &PgPool,
    configuration: Uuid,
    claims: &AccessClaims,
) -> Result<DeliveryConfig, ReadError> {
    store::get_visible(pool, configuration, claims.role == "admin", claims.sub)
        .await?
        .ok_or(ReadError::NotFound)
}

pub(crate) async fn readback(
    pool: &PgPool,
    repository: Uuid,
    operation: Uuid,
    actor: Uuid,
) -> Result<DeliveryConfig, ReadError> {
    let value = store::readback(pool, operation, repository, actor)
        .await?
        .ok_or(ReadError::NotFound)?;
    decode_readback(value)
}

fn decode_readback(value: Value) -> Result<DeliveryConfig, ReadError> {
    serde_json::from_value(value).map_err(|_| ReadError::InvalidReadback)
}

pub(crate) async fn create(
    pool: Option<&PgPool>,
    config: &SdlcWorkspaceConfig,
    id: Uuid,
    actor: Uuid,
    identity: Option<&VerifiedRequestIdentity>,
    input: CreateConfig,
) -> Result<DeliveryConfig, ApiError> {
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
    let pool = pool.ok_or_else(ApiError::unavailable)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    if let Some(row) = store::lock_and_load_operation(&mut tx, input.operation_id)
        .await
        .map_err(ApiError::internal)?
    {
        if row.repository_id != id || row.actor_id != actor || row.payload != payload {
            return Err(ApiError::conflict("delivery_operation_payload_conflict"));
        }
        let readback = decode_readback(row.readback)?;
        tx.commit().await.map_err(ApiError::internal)?;
        return Ok(readback);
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
            actor,
            name: input.name.trim(),
            url: &url,
            branch: input.default_branch.trim(),
        },
    )
    .await
    .map_err(ApiError::internal)?;
    super::project_membership::enroll_default_agents(config, &mut tx, configuration, id, identity)
        .await?;
    let readback = serde_json::to_value(&result)
        .map_err(|_| ApiError::bad_request("invalid_delivery_configuration"))?;
    store::record_operation(
        &mut tx,
        input.operation_id,
        id,
        actor,
        payload,
        configuration,
        readback,
    )
    .await
    .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(result)
}

pub(crate) async fn connect(
    pool: &PgPool,
    admission_pool: Option<&PgPool>,
    config: &SdlcWorkspaceConfig,
    repository: Uuid,
    configuration: Uuid,
    claims: &AccessClaims,
    identity: Option<&VerifiedRequestIdentity>,
) -> Result<(), ApiError> {
    if !store::configuration_visible(pool, configuration, claims.role == "admin", claims.sub)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::not_found());
    }
    let admission_pool = admission_pool.ok_or_else(ApiError::unavailable)?;
    let mut tx = catalog_write_lease_on_pool(admission_pool, repository).await?;
    let (group, state) = store::repository_group_state(&mut tx, repository)
        .await
        .map_err(catalog_database_error)?
        .ok_or_else(ApiError::not_found)?;
    if group.is_some() && state.as_deref() != Some("active") {
        return Err(ApiError::conflict("namespace_resource_read_only"));
    }
    if !store::connect_repository(&mut tx, configuration, repository)
        .await
        .map_err(catalog_database_error)?
    {
        return Err(ApiError::conflict("delivery_repository_already_bound"));
    }
    super::project_membership::enroll_default_agents(
        config,
        &mut tx,
        configuration,
        repository,
        identity,
    )
    .await?;
    tx.commit().await.map_err(catalog_database_error)?;
    Ok(())
}

pub(crate) async fn set_push_policy(
    pool: Option<&PgPool>,
    id: Uuid,
    configuration_id: Option<Uuid>,
    refs: Option<&[String]>,
) -> Result<(), ApiError> {
    if let Some(refs) = refs {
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
    let pool = pool.ok_or_else(ApiError::unavailable)?;
    let mut tx = catalog_write_lease_on_pool(pool, id).await?;
    if let Some(config) = configuration_id {
        let matches = cicd_infra::projects::belongs_to_repository(&mut *tx, config, id)
            .await
            .map_err(ApiError::internal)?;
        if !matches {
            return Err(ApiError::conflict("push_configuration_repository_mismatch"));
        }
    }
    store::set_push_policy(&mut tx, id, configuration_id, refs)
        .await
        .map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[tokio::test]
    async fn validates_create_before_opening_the_transaction() {
        let config = crate::config::RuntimeConfig::test_default();
        let valid = Uuid::new_v4();
        for (operation_id, name, branch, expected) in [
            (Uuid::nil(), "Build", "main", StatusCode::BAD_REQUEST),
            (valid, " ", "main", StatusCode::BAD_REQUEST),
            (valid, "Build", " ", StatusCode::BAD_REQUEST),
            (valid, " Build ", "main", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let result = create(
                None,
                &config.sdlc_workspace,
                Uuid::new_v4(),
                Uuid::new_v4(),
                None,
                CreateConfig {
                    operation_id,
                    name: name.into(),
                    default_branch: branch.into(),
                },
            )
            .await;
            assert_eq!(result.err().unwrap().status, expected);
        }
    }

    #[tokio::test]
    async fn validates_push_filters_before_taking_the_repository_lease() {
        for (refs, expected) in [
            (vec!["main"], StatusCode::BAD_REQUEST),
            (
                vec!["refs/heads/main", "refs/heads/main"],
                StatusCode::BAD_REQUEST,
            ),
            (vec!["refs/heads/has space"], StatusCode::BAD_REQUEST),
            (
                vec!["refs/heads/main", "refs/tags/v1"],
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ] {
            let refs: Vec<_> = refs.into_iter().map(str::to_owned).collect();
            let result = set_push_policy(None, Uuid::new_v4(), None, Some(&refs)).await;
            assert_eq!(result.unwrap_err().status, expected);
        }
    }
}
