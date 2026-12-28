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
    config::SdlcWorkspaceConfig,
    repository_catalog::{GitOriginError, RepositoryAccessError, catalog_write_lease_on_pool},
    request_identity::VerifiedRequestIdentity,
    space_admission::{self, CatalogError, CatalogRead},
};

pub(crate) async fn list(
    pool: &PgPool,
    identity: &VerifiedRequestIdentity,
    selection: ViewSelection,
    filters: &ConfigFilters<'_>,
    limit: i64,
    offset: i64,
) -> Result<(ConfigPage, Option<CatalogRead>), DeliveryError> {
    let scoped = selection.spaces.is_some() || selection.projects.is_some();
    let (registries, spaces) = space_admission::space_ref_columns(selection.spaces.as_deref());
    let candidate_scope = (registries.as_deref(), spaces.as_deref());
    let probe_limit = space_admission::REPOSITORY_CANDIDATE_PROBE;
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
        let ids = store::repository_candidates(pool, filters, candidate_scope, probe_limit).await?;
        space_admission::bounded_repository_candidates(ids)
    } else {
        None
    };
    let catalog = if filters.unbound && !scoped {
        None
    } else {
        Some(
            space_admission::view_catalog(pool, identity, selection, repository_ids.clone())
                .await?,
        )
    };
    let mut tx = cicd_infra::read_snapshot(pool).await?;
    if let Some(expected) = repository_ids.as_deref() {
        let actual =
            store::repository_candidates(&mut *tx, filters, candidate_scope, probe_limit).await?;
        space_admission::check_repository_candidates(expected, &actual)?;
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
    .await?;
    tx.commit().await?;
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
pub(crate) enum DeliveryError {
    #[error("delivery configuration or operation is unavailable to the actor")]
    NotFound,
    #[error("invalid_delivery_readback")]
    InvalidReadback,
    #[error("invalid_delivery_repository")]
    InvalidRepository,
    #[error("database is unavailable")]
    Unavailable,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Catalog(#[from] RepositoryAccessError),
    #[error(transparent)]
    Origin(#[from] GitOriginError),
    #[error(transparent)]
    Membership(#[from] super::project_membership::MembershipError),
    #[error(transparent)]
    View(#[from] CatalogError),
}

pub(crate) async fn get(
    pool: &PgPool,
    configuration: Uuid,
    claims: &AccessClaims,
) -> Result<DeliveryConfig, DeliveryError> {
    store::get_visible(pool, configuration, claims.role == "admin", claims.sub)
        .await?
        .ok_or(DeliveryError::NotFound)
}

pub(crate) async fn readback(
    pool: &PgPool,
    repository: Uuid,
    operation: Uuid,
    actor: Uuid,
) -> Result<DeliveryConfig, DeliveryError> {
    let value = store::readback(pool, operation, repository, actor)
        .await?
        .ok_or(DeliveryError::NotFound)?;
    decode_readback(value)
}

fn decode_readback(value: Value) -> Result<DeliveryConfig, DeliveryError> {
    serde_json::from_value(value).map_err(|_| DeliveryError::InvalidReadback)
}

pub(crate) async fn create(
    pool: Option<&PgPool>,
    config: &SdlcWorkspaceConfig,
    id: Uuid,
    actor: Uuid,
    identity: Option<&VerifiedRequestIdentity>,
    input: CreateConfig,
) -> Result<DeliveryConfig, DeliveryError> {
    create_with_authority(
        pool,
        config,
        id,
        actor,
        actor,
        CreationAuthority::Human(identity),
        input,
    )
    .await
}

enum CreationAuthority<'a> {
    Human(Option<&'a VerifiedRequestIdentity>),
    Planned(&'a pdlc_shared::space_lifecycle::SpaceOwnerAuthority),
}

pub(crate) async fn create_planned(
    pool: &PgPool,
    config: &SdlcWorkspaceConfig,
    repository: Uuid,
    maintainer: Uuid,
    authority: &pdlc_shared::space_lifecycle::SpaceOwnerAuthority,
    input: CreateConfig,
) -> Result<DeliveryConfig, DeliveryError> {
    if !authority.is_current() {
        return Err(DeliveryError::Membership(
            super::project_membership::MembershipError::Forbidden,
        ));
    }
    let actor = Uuid::parse_str(&authority.identity().subject)
        .map_err(|_| DeliveryError::Invalid("invalid_source_provisioning_subject"))?;
    create_with_authority(
        Some(pool),
        config,
        repository,
        actor,
        maintainer,
        CreationAuthority::Planned(authority),
        input,
    )
    .await
}

async fn create_with_authority(
    pool: Option<&PgPool>,
    config: &SdlcWorkspaceConfig,
    id: Uuid,
    actor: Uuid,
    maintainer: Uuid,
    authority: CreationAuthority<'_>,
    input: CreateConfig,
) -> Result<DeliveryConfig, DeliveryError> {
    const INVALID_COMMAND: DeliveryError = DeliveryError::Invalid("invalid_delivery_configuration");
    if input.operation_id.is_nil()
        || input.name.trim().is_empty()
        || input.name.len() > 255
        || input.default_branch.trim().is_empty()
        || input.default_branch.len() > 255
    {
        return Err(INVALID_COMMAND);
    }
    let payload = serde_json::to_value(&input).map_err(|_| INVALID_COMMAND)?;
    let pool = pool.ok_or(DeliveryError::Unavailable)?;
    let mut tx = pool.begin().await?;
    if let Some(row) = store::lock_and_load_operation(&mut tx, input.operation_id).await? {
        if row.repository_id != id || row.actor_id != actor || row.payload != payload {
            return Err(DeliveryError::Conflict(
                "delivery_operation_payload_conflict",
            ));
        }
        let readback = decode_readback(row.readback)?;
        tx.commit().await?;
        return Ok(readback);
    }
    crate::repository_catalog::lock_catalog_write(&mut tx, id).await?;
    let row = store::ready_repository(&mut tx, id)
        .await?
        .ok_or(DeliveryError::Conflict("repository_not_ready_or_attached"))?;
    let url = if row.kind == "external" {
        row.external_url.ok_or(DeliveryError::InvalidRepository)?
    } else {
        crate::repository_catalog::public_git_url(&row.group_slug, &row.slug)?
    };
    let configuration = Uuid::new_v4();
    let result = store::insert_configuration(
        &mut tx,
        store::NewConfiguration {
            configuration,
            repository: id,
            actor: maintainer,
            name: input.name.trim(),
            url: &url,
            branch: input.default_branch.trim(),
        },
    )
    .await?;
    match authority {
        CreationAuthority::Human(identity) => {
            super::project_membership::enroll_default_agents(
                config,
                &mut tx,
                configuration,
                id,
                identity,
            )
            .await?
        }
        CreationAuthority::Planned(proof) => {
            super::project_membership::enroll_planned_source_agents(
                config,
                &mut tx,
                configuration,
                id,
                maintainer,
                proof,
            )
            .await?
        }
    }
    let readback = serde_json::to_value(&result).map_err(|_| INVALID_COMMAND)?;
    store::record_operation(
        &mut tx,
        input.operation_id,
        id,
        actor,
        payload,
        configuration,
        readback,
    )
    .await?;
    tx.commit().await?;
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
) -> Result<(), DeliveryError> {
    if !store::configuration_visible(pool, configuration, claims.role == "admin", claims.sub)
        .await?
    {
        return Err(DeliveryError::NotFound);
    }
    let admission_pool = admission_pool.ok_or(DeliveryError::Unavailable)?;
    let mut tx = catalog_write_lease_on_pool(admission_pool, repository).await?;
    let (group, state) = store::repository_group_state(&mut tx, repository)
        .await
        .map_err(RepositoryAccessError::Storage)?
        .ok_or(DeliveryError::NotFound)?;
    if group.is_some() && state.as_deref() != Some("active") {
        return Err(RepositoryAccessError::ReadOnly.into());
    }
    if !store::connect_repository(&mut tx, configuration, repository)
        .await
        .map_err(RepositoryAccessError::Storage)?
    {
        return Err(DeliveryError::Conflict("delivery_repository_already_bound"));
    }
    super::project_membership::enroll_default_agents(
        config,
        &mut tx,
        configuration,
        repository,
        identity,
    )
    .await?;
    tx.commit().await.map_err(RepositoryAccessError::Storage)?;
    Ok(())
}

pub(crate) async fn set_push_policy(
    pool: Option<&PgPool>,
    id: Uuid,
    configuration_id: Option<Uuid>,
    refs: Option<&[String]>,
) -> Result<(), DeliveryError> {
    if let Some(refs) = refs {
        if refs.len() > 32
            || refs.iter().collect::<std::collections::BTreeSet<_>>().len() != refs.len()
        {
            return Err(DeliveryError::Invalid(
                "At most 32 distinct full Git refs are supported",
            ));
        }
        for reference in refs {
            if !reference.starts_with("refs/heads/") && !reference.starts_with("refs/tags/") {
                return Err(DeliveryError::Invalid(
                    "Push filters require full branch or tag refs",
                ));
            }
            if reference.len() > 255
                || !tokio::process::Command::new("git")
                    .args(["check-ref-format", reference])
                    .output()
                    .await
                    .map_err(|_| DeliveryError::Invalid("Git ref validation unavailable"))?
                    .status
                    .success()
            {
                return Err(DeliveryError::Invalid("Invalid push ref filter"));
            }
        }
    }
    let pool = pool.ok_or(DeliveryError::Unavailable)?;
    let mut tx = catalog_write_lease_on_pool(pool, id).await?;
    if let Some(config) = configuration_id {
        let matches = cicd_infra::projects::belongs_to_repository(&mut *tx, config, id).await?;
        if !matches {
            return Err(DeliveryError::Conflict(
                "push_configuration_repository_mismatch",
            ));
        }
    }
    store::set_push_policy(&mut tx, id, configuration_id, refs).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn validates_create_before_opening_the_transaction() {
        let config = crate::config::RuntimeConfig::test_default();
        let valid = Uuid::new_v4();
        for (operation_id, name, branch, expected) in [
            (
                Uuid::nil(),
                "Build",
                "main",
                "invalid_delivery_configuration",
            ),
            (valid, " ", "main", "invalid_delivery_configuration"),
            (valid, "Build", " ", "invalid_delivery_configuration"),
            (valid, " Build ", "main", "database is unavailable"),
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
            assert_eq!(result.err().unwrap().to_string(), expected);
        }
    }

    #[tokio::test]
    async fn validates_push_filters_before_taking_the_repository_lease() {
        for (refs, expected) in [
            (vec!["main"], "Push filters require full branch or tag refs"),
            (
                vec!["refs/heads/main", "refs/heads/main"],
                "At most 32 distinct full Git refs are supported",
            ),
            (vec!["refs/heads/has space"], "Invalid push ref filter"),
            (
                vec!["refs/heads/main", "refs/tags/v1"],
                "database is unavailable",
            ),
        ] {
            let refs: Vec<_> = refs.into_iter().map(str::to_owned).collect();
            let result = set_push_policy(None, Uuid::new_v4(), None, Some(&refs)).await;
            assert_eq!(result.unwrap_err().to_string(), expected);
        }
    }
}
