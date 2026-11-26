//! PostgreSQL projections for projects and their list visibility.

pub mod memberships;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub repository_url: String,
    pub default_branch: String,
    /// K4.3 dispatch cap: null = unlimited.
    pub max_running_jobs: Option<i32>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectVisibility {
    All,
    Bound(Uuid),
    Member {
        user_id: Uuid,
        project_id: Option<Uuid>,
    },
}

pub async fn list_projects(
    pool: &PgPool,
    visibility: ProjectVisibility,
    limit: i64,
    offset: i64,
) -> Result<Vec<Project>, sqlx::Error> {
    match visibility {
        ProjectVisibility::Bound(project_id) => sqlx::query_as::<_, Project>(
            "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at \
                 FROM projects WHERE id = $3 ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(project_id)
        .fetch_all(pool)
        .await,
        ProjectVisibility::All => sqlx::query_as::<_, Project>(
            "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at \
                 FROM projects ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await,
        ProjectVisibility::Member { user_id, project_id: Some(project_id) } => sqlx::query_as::<_, Project>(
            "SELECT p.id, p.name, p.repository_url, p.default_branch, p.max_running_jobs, p.created_at \
                 FROM projects p \
                 LEFT JOIN project_memberships m ON m.project_id = p.id AND m.user_id = $3 \
                 WHERE p.id = $4 AND (m.user_id = $3 OR EXISTS(SELECT 1 FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE r.id=p.repository_id)) \
                 ORDER BY p.created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(user_id)
        .bind(project_id)
        .fetch_all(pool)
        .await,
        ProjectVisibility::Member { user_id, project_id: None } => sqlx::query_as::<_, Project>(
            // Tenant visibility (AUTHORIZATION target, bounded step): active
            // tenant membership implies read access to that tenant's projects
            // alongside the user's direct project memberships.
            "SELECT DISTINCT p.id, p.name, p.repository_url, p.default_branch, p.max_running_jobs, p.created_at \
                 FROM projects p \
                 LEFT JOIN project_memberships m ON m.project_id = p.id AND m.user_id = $3 \
                 LEFT JOIN tenant_memberships tm ON tm.user_id = $3 AND tm.tenant_id = p.tenant_id \
                 LEFT JOIN tenants t ON t.id = p.tenant_id \
                 WHERE m.user_id = $3 \
                    OR (p.tenant_id IS NOT NULL AND tm.user_id = $3 AND t.status = 'active') \
                    OR EXISTS(SELECT 1 FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE r.id=p.repository_id) \
                 ORDER BY p.created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(user_id)
        .fetch_all(pool)
        .await,
    }
}

pub async fn repository_id(pool: &PgPool, project_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<Uuid>>("SELECT repository_id FROM projects WHERE id=$1")
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map(Option::flatten)
}

pub async fn belongs_to_repository<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    configuration: Uuid,
    repository: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE id=$1 AND repository_id=$2)")
        .bind(configuration)
        .bind(repository)
        .fetch_one(db)
        .await
}
