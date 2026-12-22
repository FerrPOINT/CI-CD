//! PostgreSQL access for the runner inventory.

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Runner {
    pub id: Uuid,
    pub name: String,
    pub tags: Vec<String>,
    pub status: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_seen_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Deserialize, Serialize, FromRow, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DispatchGrant {
    pub project_id: Uuid,
    #[serde(default)]
    pub allow_commands: bool,
    #[serde(default)]
    pub publish_repositories: Vec<String>,
    #[serde(default)]
    pub helm_environments: Vec<Uuid>,
}

pub async fn dispatch_grant(
    db: &PgPool,
    runner: Uuid,
    project: Uuid,
) -> Result<Option<DispatchGrant>, sqlx::Error> {
    sqlx::query_as(
        "SELECT project_id, allow_commands, publish_repositories, helm_environments
         FROM external_runner_dispatch_grants WHERE runner_id = $1 AND project_id = $2",
    )
    .bind(runner)
    .bind(project)
    .fetch_optional(db)
    .await
}

pub async fn save_dispatch_grant(
    db: &mut PgConnection,
    runner: Uuid,
    grant: &DispatchGrant,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "INSERT INTO external_runner_dispatch_grants AS current
            (runner_id, project_id, allow_commands, publish_repositories, helm_environments)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (runner_id, project_id) DO UPDATE SET
            allow_commands = excluded.allow_commands,
            publish_repositories = excluded.publish_repositories,
            helm_environments = excluded.helm_environments
         WHERE (current.allow_commands, current.publish_repositories,
                current.helm_environments) IS DISTINCT FROM
               (excluded.allow_commands, excluded.publish_repositories,
                excluded.helm_environments)",
    )
    .bind(runner)
    .bind(grant.project_id)
    .bind(grant.allow_commands)
    .bind(&grant.publish_repositories)
    .bind(&grant.helm_environments)
    .execute(db)
    .await?;
    Ok(updated.rows_affected() != 0)
}

pub async fn revoke_dispatch_grant(
    db: &mut PgConnection,
    runner: Uuid,
    project: Uuid,
) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query(
        "DELETE FROM external_runner_dispatch_grants WHERE runner_id = $1 AND project_id = $2",
    )
    .bind(runner)
    .bind(project)
    .execute(db)
    .await?;
    Ok(removed.rows_affected() != 0)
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
        .execute(&mut *tx)
        .await?;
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
