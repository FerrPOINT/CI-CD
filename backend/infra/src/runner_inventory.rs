//! PostgreSQL access for the runner inventory.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Runner {
    pub id: Uuid,
    pub name: String,
    pub tags: Vec<String>,
    pub status: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

pub async fn list(
    db: &PgPool,
    limit: i64,
    offset: i64,
    search: &str,
    status: Option<&str>,
) -> Result<(Vec<Runner>, i64), sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx).await?;
    let filter = "FROM runners
         WHERE strpos(lower(name || ' ' || array_to_string(tags, ' ')), lower($1)) > 0
         AND ($2::text IS NULL OR status = $2)";
    let total = sqlx::query_scalar(&format!("SELECT count(*) {filter}"))
        .bind(search)
        .bind(status)
        .fetch_one(&mut *tx)
        .await?;
    let rows = sqlx::query_as(&format!(
        "SELECT id, name, tags, status, last_seen_at, created_at
         {filter}
         ORDER BY lower(name), id
         LIMIT $3 OFFSET $4",
    ))
    .bind(search)
    .bind(status)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((rows, total))
}

pub async fn insert(
    db: &mut PgConnection,
    name: &str,
    tags: Vec<String>,
) -> Result<Runner, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO runners (id, name, tags) VALUES ($1, $2, $3)
         RETURNING id, name, tags, status, last_seen_at, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(tags)
    .fetch_one(db)
    .await
}

pub async fn delete(db: &mut PgConnection, runner: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("DELETE FROM runners WHERE id = $1 RETURNING id")
        .bind(runner)
        .fetch_optional(db)
        .await
}
