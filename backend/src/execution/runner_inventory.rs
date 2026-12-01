//! Human-operated runner inventory and its audit transactions.

use cicd_infra::{
    audit_log,
    runner_inventory::{self, Runner},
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
