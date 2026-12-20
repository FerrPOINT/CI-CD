//! Human-operated runner inventory and its audit transactions.

use cicd_infra::{
    audit_log,
    runner_inventory::{self, DispatchGrant, Runner},
};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum InventoryError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("runner not found")]
    NotFound,
    #[error("storage unavailable")]
    Unavailable,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(crate) async fn list(
    pool: Option<&PgPool>,
    limit: i64,
    offset: i64,
    search: &str,
    status: Option<&str>,
) -> Result<(Vec<Runner>, i64), InventoryError> {
    if status.is_some_and(|value| !matches!(value, "online" | "offline" | "paused")) {
        return Err(InventoryError::Invalid("invalid list status"));
    }
    let db = pool.ok_or(InventoryError::Unavailable)?;
    Ok(runner_inventory::list(db, limit, offset, search, status).await?)
}

pub(crate) async fn register(
    pool: &PgPool,
    actor: Uuid,
    name: &str,
    tags: Vec<String>,
) -> Result<Runner, InventoryError> {
    let mut tx = pool.begin().await?;
    let name = name.trim();
    if name.is_empty() {
        return Err(InventoryError::Invalid("runner name is required"));
    }
    let runner = runner_inventory::insert(&mut tx, name, tags).await?;
    record_change(&mut tx, "runner.registered", runner.id, actor).await?;
    tx.commit().await?;
    Ok(runner)
}

pub(crate) async fn delete(
    pool: &PgPool,
    actor: Uuid,
    runner: Uuid,
) -> Result<Uuid, InventoryError> {
    let mut tx = pool.begin().await?;
    let deleted = runner_inventory::delete(&mut tx, runner)
        .await?
        .ok_or(InventoryError::NotFound)?;
    record_change(&mut tx, "runner.deleted", deleted, actor).await?;
    tx.commit().await?;
    Ok(deleted)
}

pub(crate) async fn set_dispatch_grant(
    pool: &PgPool,
    actor: Uuid,
    runner: Uuid,
    mut grant: DispatchGrant,
) -> Result<DispatchGrant, InventoryError> {
    validate_dispatch_grant(&mut grant)?;
    let mut tx = pool.begin().await?;
    let exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM projects WHERE id = $1 FOR KEY SHARE")
            .bind(grant.project_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(InventoryError::Invalid("dispatch project not found"));
    }
    let environments: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM environments WHERE project_id = $1 AND id = ANY($2) FOR KEY SHARE",
    )
    .bind(grant.project_id)
    .bind(&grant.helm_environments)
    .fetch_all(&mut *tx)
    .await?;
    if environments.len() != grant.helm_environments.len() {
        return Err(InventoryError::Invalid(
            "dispatch environments must belong to the project",
        ));
    }
    lock_runner(&mut tx, runner).await?;
    if runner_inventory::save_dispatch_grant(&mut tx, runner, &grant).await? {
        record_change(&mut tx, "runner.dispatch_grant_set", runner, actor).await?;
        sqlx::query("SELECT pg_notify($1, '')")
            .bind(crate::dispatch_signal::RUNNER_WORK_CHANNEL)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(grant)
}

pub(crate) async fn clear_dispatch_grant(
    pool: &PgPool,
    actor: Uuid,
    runner: Uuid,
    project: Uuid,
) -> Result<(), InventoryError> {
    let mut tx = pool.begin().await?;
    lock_runner(&mut tx, runner).await?;
    if runner_inventory::revoke_dispatch_grant(&mut tx, runner, project).await? {
        record_change(&mut tx, "runner.dispatch_grant_revoked", runner, actor).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn lock_runner(tx: &mut PgConnection, runner: Uuid) -> Result<(), InventoryError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM runners WHERE id = $1 FOR NO KEY UPDATE")
        .bind(runner)
        .fetch_optional(tx)
        .await?
        .ok_or(InventoryError::NotFound)?;
    Ok(())
}

fn validate_dispatch_grant(grant: &mut DispatchGrant) -> Result<(), InventoryError> {
    if grant.project_id.is_nil() {
        return Err(InventoryError::Invalid("dispatch project UUID is required"));
    }
    if !grant.allow_commands
        && grant.publish_repositories.is_empty()
        && grant.helm_environments.is_empty()
    {
        return Err(InventoryError::Invalid(
            "at least one dispatch permission is required",
        ));
    }
    if grant.publish_repositories.len() > 32 || grant.helm_environments.len() > 32 {
        return Err(InventoryError::Invalid(
            "dispatch allows at most 32 repositories and 32 environments",
        ));
    }
    if grant.publish_repositories.iter().any(|repository| {
        !cicd_domain::published_image::immutable_registry_ref(&format!(
            "{repository}@sha256:{}",
            "0".repeat(64),
        ))
    }) {
        return Err(InventoryError::Invalid(
            "dispatch repositories must be canonical OCI repository names",
        ));
    }
    grant.publish_repositories.sort_unstable();
    grant.publish_repositories.dedup();
    grant.helm_environments.sort_unstable();
    grant.helm_environments.dedup();
    Ok(())
}

async fn record_change(
    tx: &mut PgConnection,
    action: &str,
    runner: Uuid,
    actor: Uuid,
) -> Result<(), sqlx::Error> {
    audit_log::append(
        tx,
        action,
        "runner",
        runner,
        Some(&actor.to_string()),
        Some(serde_json::json!([{"kind":"local_user_id","alias":actor}])),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn list_validates_status_before_opening_storage() {
        assert!(matches!(
            list(None, 1, 0, "", Some("running")).await,
            Err(InventoryError::Invalid("invalid list status"))
        ));
        for status in [None, Some("online"), Some("offline"), Some("paused")] {
            assert!(matches!(
                list(None, 1, 0, "", status).await,
                Err(InventoryError::Unavailable)
            ));
        }
    }
}
