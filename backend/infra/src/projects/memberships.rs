//! PostgreSQL operations for project memberships.

use serde::Serialize;
use sqlx::{Executor, FromRow, PgConnection, PgPool, Postgres};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct ProjectMembership {
    pub project_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub user_enabled: bool,
    pub role: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

pub async fn list(pool: &PgPool, project: Uuid) -> Result<Vec<ProjectMembership>, sqlx::Error> {
    sqlx::query_as(
        "SELECT m.project_id, m.user_id, u.username, u.enabled AS user_enabled, \
                m.role, m.created_at, m.updated_at \
         FROM project_memberships m \
         JOIN users u ON u.id = m.user_id \
         WHERE m.project_id = $1 \
         ORDER BY m.role, u.username",
    )
    .bind(project)
    .fetch_all(pool)
    .await
}

pub async fn lock_project(
    connection: &mut PgConnection,
    project: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM projects WHERE id = $1 FOR NO KEY UPDATE")
        .bind(project)
        .fetch_optional(connection)
        .await
        .map(|row| row.is_some())
}

pub async fn user_exists(connection: &mut PgConnection, user: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1)")
        .bind(user)
        .fetch_one(connection)
        .await
}

pub async fn lock_target(
    connection: &mut PgConnection,
    user: Uuid,
) -> Result<Option<(String, bool, Option<String>)>, sqlx::Error> {
    sqlx::query_as("SELECT role,enabled,central_sub FROM users WHERE id=$1 FOR SHARE")
        .bind(user)
        .fetch_optional(connection)
        .await
}

pub async fn role(
    connection: &mut PgConnection,
    project: Uuid,
    user: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT role FROM project_memberships WHERE project_id = $1 AND user_id = $2",
    )
    .bind(project)
    .bind(user)
    .fetch_optional(connection)
    .await
}

pub async fn maintainer_count(
    connection: &mut PgConnection,
    project: Uuid,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM project_memberships WHERE project_id = $1 AND role = 'maintainer'",
    )
    .bind(project)
    .fetch_one(connection)
    .await
}

pub async fn delete(
    connection: &mut PgConnection,
    project: Uuid,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM project_memberships WHERE project_id = $1 AND user_id = $2")
        .bind(project)
        .bind(user)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn upsert<'e, E>(
    db: E,
    project_id: Uuid,
    user_id: Uuid,
    role: &str,
) -> Result<ProjectMembership, sqlx::Error>
where
    E: Executor<'e, Database = Postgres>,
{
    sqlx::query_as::<_, ProjectMembership>(
        "WITH upsert AS ( \
             INSERT INTO project_memberships (project_id, user_id, role) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (project_id, user_id) DO UPDATE \
                 SET role = EXCLUDED.role, updated_at = now() \
             RETURNING project_id, user_id, role, created_at, updated_at \
         ) \
         SELECT upsert.project_id, upsert.user_id, u.username, u.enabled AS user_enabled, \
                upsert.role, upsert.created_at, upsert.updated_at \
         FROM upsert JOIN users u ON u.id = upsert.user_id",
    )
    .bind(project_id)
    .bind(user_id)
    .bind(role)
    .fetch_one(db)
    .await
}

pub async fn read_actor(
    connection: &mut PgConnection,
    actor: Uuid,
    project: Uuid,
) -> Result<Option<(bool, String, String)>, sqlx::Error> {
    sqlx::query_as("SELECT u.enabled,u.role,coalesce((SELECT m.role FROM project_memberships m WHERE m.project_id=$2 AND m.user_id=u.id FOR SHARE),'') FROM users u WHERE u.id=$1 FOR SHARE OF u").bind(actor).bind(project).fetch_optional(connection).await
}

pub async fn lock_binding(
    connection: &mut PgConnection,
    project: Uuid,
    repository: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT p.id FROM projects p JOIN repository_catalog r ON r.id=p.repository_id JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE p.id=$1 AND r.id=$2 AND r.ready AND c.state='active' FOR UPDATE OF p FOR SHARE OF r,c").bind(project).bind(repository).fetch_optional(connection).await
}

pub async fn lock_agent(
    connection: &mut PgConnection,
    subject: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM users WHERE central_sub=$1 AND role='service_account' AND enabled FOR SHARE").bind(subject.to_string()).fetch_optional(connection).await
}

pub async fn upsert_default_agent(
    connection: &mut PgConnection,
    project: Uuid,
    user: Uuid,
    role: &str,
) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query("INSERT INTO project_memberships(project_id,user_id,role) VALUES($1,$2,$3) ON CONFLICT(project_id,user_id) DO UPDATE SET role=EXCLUDED.role,updated_at=now() WHERE project_memberships.role='viewer' AND EXCLUDED.role='developer'").bind(project).bind(user).bind(role).execute(connection).await?;
    Ok(changed.rows_affected() != 0)
}
