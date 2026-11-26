//! Repository release metadata in PostgreSQL.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::{FromRow, PgPool};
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
    pub created_at: DateTime<Utc>,
}

pub struct NewRelease<'a> {
    pub tag: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub prerelease: bool,
    pub principal: Option<Uuid>,
}

pub async fn list(pool: &PgPool, repository: &str) -> Result<Vec<Release>, sqlx::Error> {
    sqlx::query_as("SELECT id, repository_name, tag_name, name, description, prerelease, created_by, created_at \
         FROM releases WHERE repository_name = $1 ORDER BY created_at DESC")
        .bind(repository)
        .fetch_all(pool)
        .await
}

pub async fn upsert(
    pool: &PgPool,
    repository: &str,
    input: NewRelease<'_>,
) -> Result<Release, sqlx::Error> {
    let refs = input.principal.map_or_else(
        || json!([]),
        |actor| json!([{"kind":"local_principal_id","alias":actor}]),
    );
    sqlx::query_as("INSERT INTO releases (id, repository_name, tag_name, name, description, prerelease, created_by,identity_refs) \
         VALUES ($1, $2, $3, $4, $5, $6, $7,$8) \
         ON CONFLICT (repository_name, tag_name) DO UPDATE SET \
           name = EXCLUDED.name, description = EXCLUDED.description, prerelease = EXCLUDED.prerelease \
         RETURNING id, repository_name, tag_name, name, description, prerelease, created_by, created_at")
        .bind(Uuid::new_v4())
        .bind(repository)
        .bind(input.tag)
        .bind(input.name)
        .bind(input.description)
        .bind(input.prerelease)
        .bind(input.principal.map(|actor| actor.to_string()))
        .bind(refs)
        .fetch_one(pool)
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
