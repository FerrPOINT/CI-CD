//! Repository release metadata in PostgreSQL.

use serde::Serialize;
use serde_json::json;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Release {
    pub id: Uuid,
    pub repository_name: String,
    pub tag_name: String,
    pub name: String,
    pub description: String,
    pub prerelease: bool,
    pub created_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub struct NewRelease<'a> {
    pub tag: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub prerelease: bool,
    pub principal: Option<Uuid>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ReleasePage {
    pub items: Vec<Release>,
    pub total: u64,
}

pub async fn list(
    pool: &PgPool,
    repo: &str,
    limit: u32,
    offset: u32,
) -> Result<ReleasePage, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM releases WHERE repository_name = $1")
        .bind(repo)
        .fetch_one(&mut *tx)
        .await?;
    let items = sqlx::query_as::<_, Release>(
        "SELECT id, repository_name, tag_name, name, description, prerelease, created_by, created_at \
         FROM releases WHERE repository_name = $1 ORDER BY created_at DESC, id LIMIT $2 OFFSET $3",
    )
    .bind(repo)
    .bind(i64::from(limit))
    .bind(i64::from(offset))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ReleasePage {
        items,
        total: total as u64,
    })
}

pub async fn create(
    pool: &PgPool,
    repository: &str,
    input: NewRelease<'_>,
) -> Result<Option<Release>, sqlx::Error> {
    let refs = input.principal.map_or_else(
        || json!([]),
        |actor| json!([{"kind":"local_principal_id","alias":actor}]),
    );
    sqlx::query_as("INSERT INTO releases (id, repository_name, tag_name, name, description, prerelease, created_by,identity_refs) \
         VALUES ($1, $2, $3, $4, $5, $6, $7,$8) \
         ON CONFLICT (repository_name, tag_name) DO NOTHING \
         RETURNING id, repository_name, tag_name, name, description, prerelease, created_by, created_at")
        .bind(Uuid::new_v4())
        .bind(repository)
        .bind(input.tag)
        .bind(input.name)
        .bind(input.description)
        .bind(input.prerelease)
        .bind(input.principal.map(|actor| actor.to_string()))
        .bind(refs)
        .fetch_optional(pool)
        .await
}

pub async fn update(
    pool: &PgPool,
    repo: &str,
    tag: &str,
    name: &str,
    description: &str,
    prerelease: bool,
) -> Result<Option<Release>, sqlx::Error> {
    sqlx::query_as(
        "UPDATE releases SET name = $3, description = $4, prerelease = $5
         WHERE repository_name = $1 AND tag_name = $2
         RETURNING id, repository_name, tag_name, name, description, prerelease, created_by, created_at",
    )
    .bind(repo)
    .bind(tag)
    .bind(name)
    .bind(description)
    .bind(prerelease)
    .fetch_optional(pool)
    .await
}

pub async fn find(
    pool: &PgPool,
    repository: &str,
    tag: &str,
) -> Result<Option<Release>, sqlx::Error> {
    sqlx::query_as("SELECT id, repository_name, tag_name, name, description, prerelease, created_by, created_at \
         FROM releases WHERE repository_name = $1 AND tag_name = $2")
        .bind(repository)
        .bind(tag)
        .fetch_optional(pool)
        .await
}

pub async fn delete(
    pool: &PgPool,
    repository: &str,
    tag: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "DELETE FROM releases WHERE repository_name = $1 AND tag_name = $2 RETURNING id",
    )
    .bind(repository)
    .bind(tag)
    .fetch_optional(pool)
    .await
}
