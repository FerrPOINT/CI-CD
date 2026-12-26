//! PostgreSQL storage for project metadata and visibility.

pub mod memberships;

use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub repository_url: String,
    pub default_branch: String,
    /// K4.3 dispatch cap: null = unlimited.
    pub max_running_jobs: Option<i32>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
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

pub async fn lock_active_tenant(
    connection: &mut PgConnection,
    tenant: Uuid,
) -> Result<bool, sqlx::Error> {
    let tenant: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1 AND status = 'active' FOR SHARE")
            .bind(tenant)
            .fetch_optional(connection)
            .await?;
    Ok(tenant.is_some())
}

pub async fn insert(
    connection: &mut PgConnection,
    project: Uuid,
    name: &str,
    repository_url: &str,
    default_branch: &str,
    tenant: Option<Uuid>,
) -> Result<Project, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO projects (id, name, repository_url, default_branch, tenant_id) VALUES ($1, $2, $3, $4, $5) RETURNING id, name, repository_url, default_branch, max_running_jobs, created_at"
    )
    .bind(project)
    .bind(name)
    .bind(repository_url)
    .bind(default_branch)
    .bind(tenant)
    .fetch_one(connection)
    .await
}

pub async fn get(pool: &PgPool, project: Uuid) -> Result<Option<Project>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, name, repository_url, default_branch, max_running_jobs, created_at FROM projects WHERE id = $1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await
}

pub struct ProjectPatch<'a> {
    pub name: Option<&'a str>,
    pub repository_url: Option<&'a str>,
    pub default_branch: Option<&'a str>,
    pub max_running_jobs: Option<Option<i32>>,
}

pub async fn update(
    pool: &PgPool,
    project: Uuid,
    patch: ProjectPatch<'_>,
) -> Result<Option<Project>, sqlx::Error> {
    sqlx::query_as(
        "UPDATE projects SET name = COALESCE($2, name), repository_url = COALESCE($3, repository_url), default_branch = COALESCE($4, default_branch), max_running_jobs = CASE WHEN $5 THEN $6 ELSE max_running_jobs END WHERE id = $1 RETURNING id, name, repository_url, default_branch, max_running_jobs, created_at",
    )
    .bind(project)
    .bind(patch.name)
    .bind(patch.repository_url)
    .bind(patch.default_branch)
    .bind(patch.max_running_jobs.is_some())
    .bind(patch.max_running_jobs.flatten())
    .fetch_optional(pool)
    .await
}

pub async fn delete(pool: &PgPool, project: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("DELETE FROM projects WHERE id = $1 RETURNING id")
        .bind(project)
        .fetch_optional(pool)
        .await
}

pub async fn project_exists(pool: &PgPool, project: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE id = $1)")
        .bind(project)
        .fetch_one(pool)
        .await
}
