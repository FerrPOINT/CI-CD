//! PostgreSQL read projections for Forge spaces.

use serde::Serialize;
use sqlx::PgExecutor;
use uuid::Uuid;

use crate::project_access::view_repository_predicate;

pub mod executions;

pub const LISTED_SPACE_STATE: &str = "c.state<>'archived'";

#[derive(Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub struct WorkspaceSummary {
    pub spaces: i64,
    pub repositories: i64,
    pub configurations: i64,
    pub queued: i64,
    pub running: i64,
    pub failed: i64,
}

pub async fn summarize<'e>(
    db: impl PgExecutor<'e>,
    groups: &[Uuid],
    group: Option<Uuid>,
    (view_groups, view_repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
    registry: Option<Uuid>,
    spaces: Option<&[Uuid]>,
) -> Result<WorkspaceSummary, sqlx::Error> {
    let predicate = view_repository_predicate(3, 4);
    let sql = format!("WITH scoped_repositories AS (
        SELECT r.id FROM repository_catalog r
        WHERE r.group_id=ANY($1::uuid[]) AND ($2::uuid IS NULL OR r.group_id=$2)
          AND {predicate}
    ),
        scoped_configurations AS (SELECT id FROM projects WHERE repository_id IN (SELECT id FROM scoped_repositories))
        SELECT CASE WHEN $5::uuid IS NULL THEN 1 ELSE (
                   SELECT count(*) FROM forge_space_catalog c
                   WHERE c.registry_instance_id=$5 AND c.space_id=ANY($6::uuid[]) AND {LISTED_SPACE_STATE}
               ) END AS spaces,
               (SELECT count(*) FROM scoped_repositories) AS repositories,
               (SELECT count(*) FROM scoped_configurations) AS configurations,
               count(*) FILTER(WHERE status='queued') AS queued,
               count(*) FILTER(WHERE status='running') AS running,
               count(*) FILTER(WHERE status='failed') AS failed
        FROM pipelines WHERE project_id IN (SELECT id FROM scoped_configurations)");
    sqlx::query_as(&sql)
        .bind(groups)
        .bind(group)
        .bind(view_groups)
        .bind(view_repositories)
        .bind(registry)
        .bind(spaces)
        .fetch_one(db)
        .await
}

pub async fn space_group<'e>(
    db: impl PgExecutor<'e>,
    registry: Uuid,
    space: Uuid,
) -> Result<Option<Option<Uuid>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT group_id FROM forge_space_catalog WHERE registry_instance_id=$1 AND space_id=$2",
    )
    .bind(registry)
    .bind(space)
    .fetch_optional(db)
    .await
}
