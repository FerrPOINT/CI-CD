//! Replay and admission for delivery configuration commands.

use cicd_infra::delivery_configs::{self as store, DeliveryConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    api::{ApiError, authz_mw::VerifiedRequestIdentity},
    config::SdlcWorkspaceConfig,
};

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateConfig {
    pub operation_id: Uuid,
    pub name: String,
    pub default_branch: String,
}

pub(crate) async fn readback(
    pool: &PgPool,
    repository: Uuid,
    operation: Uuid,
    actor: Uuid,
) -> Result<DeliveryConfig, ApiError> {
    let value = store::readback(pool, operation, repository, actor)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    decode_readback(value)
}

fn decode_readback(value: Value) -> Result<DeliveryConfig, ApiError> {
    serde_json::from_value(value)
        .map_err(|_| ApiError::service_unavailable("invalid_delivery_readback"))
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
    let mut tx = crate::repository_catalog::catalog_write_lease_on_pool(pool, id).await?;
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
