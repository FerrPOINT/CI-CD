//! PostgreSQL read projections for Forge spaces.

use serde::Serialize;
use sqlx::PgExecutor;
use uuid::Uuid;

use crate::project_access::{candidate_space_predicate, view_repository_predicate};

pub mod executions;

const LISTED_SPACE_STATE: &str = "c.state<>'archived'";

#[derive(Debug, Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub struct WorkspaceSpace {
    pub registry_instance_id: Uuid,
    pub space_id: Uuid,
    pub slug: String,
    pub name: String,
    pub state: String,
    pub group_id: Option<Uuid>,
    pub group_slug: Option<String>,
    pub repositories: Option<i64>,
    pub latest_status: Option<String>,
}
#[derive(Serialize, utoipa::ToSchema)]
pub struct WorkspaceSpacePage {
    pub items: Vec<WorkspaceSpace>,
    pub total: i64,
}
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

const SPACE_COLUMNS: &str = "c.registry_instance_id,c.space_id,c.group_id,c.state,
    c.command#>>'{metadata,name}' AS name,c.command#>>'{metadata,slug}' AS slug,g.slug AS group_slug";
const SPACE_ROWS: &str = "FROM forge_space_catalog c LEFT JOIN git_groups g ON g.id=c.group_id";

fn space_metrics(scope: &str) -> String {
    format!("(SELECT count(*) FROM repository_catalog r WHERE r.group_id=c.group_id {scope}) AS repositories,
    (SELECT pl.status FROM pipelines pl JOIN projects p ON p.id=pl.project_id
     JOIN repository_catalog r ON r.id=p.repository_id WHERE r.group_id=c.group_id {scope}
     ORDER BY pl.created_at DESC,pl.id DESC LIMIT 1) AS latest_status")
}

pub struct SpacePage<'a> {
    pub registry: Uuid,
    pub spaces: &'a [Uuid],
    pub search: &'a str,
    pub limit: i64,
    pub offset: i64,
}

impl SpacePage<'_> {
    fn filter() -> String {
        format!(" WHERE c.registry_instance_id=$1 AND c.space_id=ANY($2::uuid[]) AND {LISTED_SPACE_STATE}
        AND position($3 in lower((c.command#>>'{{metadata,name}}') || ' ' || (c.command#>>'{{metadata,slug}}')))>0")
    }

    pub async fn items<'e>(
        &self,
        db: impl PgExecutor<'e>,
    ) -> Result<Vec<WorkspaceSpace>, sqlx::Error> {
        let filter = Self::filter();
        let sql = format!(
            "SELECT {SPACE_COLUMNS}, NULL::bigint AS repositories, NULL::text AS latest_status
             {SPACE_ROWS}{filter} ORDER BY name,c.space_id LIMIT $4 OFFSET $5",
        );
        sqlx::query_as(&sql)
            .bind(self.registry)
            .bind(self.spaces)
            .bind(self.search)
            .bind(self.limit)
            .bind(self.offset)
            .fetch_all(db)
            .await
    }

    pub async fn total<'e>(&self, db: impl PgExecutor<'e>) -> Result<i64, sqlx::Error> {
        let filter = Self::filter();
        sqlx::query_scalar(&format!("SELECT count(*) FROM forge_space_catalog c{filter}"))
            .bind(self.registry)
            .bind(self.spaces)
            .bind(self.search)
            .fetch_one(db)
            .await
    }
}

pub async fn repository_candidates<'e>(
    db: impl PgExecutor<'e>,
    registry: Uuid,
    spaces: &[Uuid],
    limit: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT r.id FROM repository_catalog r JOIN forge_space_catalog c USING(group_id)
         WHERE c.registry_instance_id=$1 AND c.space_id=ANY($2) LIMIT $3",
    )
    .bind(registry)
    .bind(spaces)
    .bind(limit)
    .fetch_all(db)
    .await
}

pub async fn scoped_repository_candidates<'e>(
    db: impl PgExecutor<'e>,
    registry: Uuid,
    space: Uuid,
    (registries, spaces): (Option<&[Uuid]>, Option<&[Uuid]>),
    limit: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let space_filter = candidate_space_predicate("c", 3);
    let sql = format!(
        "SELECT r.id FROM repository_catalog r JOIN forge_space_catalog c USING(group_id)
         WHERE c.registry_instance_id=$1 AND c.space_id=$2 AND {space_filter} LIMIT $5"
    );
    sqlx::query_scalar(&sql)
        .bind(registry)
        .bind(space)
        .bind(registries)
        .bind(spaces)
        .bind(limit)
        .fetch_all(db)
        .await
}

pub async fn fill_metrics<'e>(
    db: impl PgExecutor<'e>,
    registry: Uuid,
    spaces: &[Uuid],
    (groups, repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
    items: &mut [WorkspaceSpace],
) -> Result<(), sqlx::Error> {
    let fields = space_metrics(&format!("AND {}", view_repository_predicate(3, 4)));
    let rows: Vec<(Uuid, i64, Option<String>)> = sqlx::query_as(&format!(
        "SELECT c.space_id,{fields} FROM forge_space_catalog c
         WHERE c.registry_instance_id=$1 AND c.space_id=ANY($2::uuid[])",
    ))
    .bind(registry)
    .bind(spaces)
    .bind(groups)
    .bind(repositories)
    .fetch_all(db)
    .await?;
    let mut metrics: std::collections::HashMap<_, _> = rows
        .into_iter()
        .map(|(id, repositories, status)| (id, (repositories, status)))
        .collect();
    for item in items {
        if let Some((repositories, status)) = metrics.remove(&item.space_id) {
            item.repositories = Some(repositories);
            item.latest_status = status;
        }
    }
    Ok(())
}

pub async fn get<'e>(
    db: impl PgExecutor<'e>,
    registry: Uuid,
    space: Uuid,
) -> Result<Option<WorkspaceSpace>, sqlx::Error> {
    let fields = space_metrics("");
    sqlx::query_as(&format!(
        "SELECT {SPACE_COLUMNS},{fields} {SPACE_ROWS} WHERE c.registry_instance_id=$1 AND c.space_id=$2"
    ))
    .bind(registry)
    .bind(space)
    .fetch_optional(db)
    .await
}
