//! PostgreSQL read projections for Forge spaces.

use serde::Serialize;
use sqlx::PgExecutor;
use time::OffsetDateTime;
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

pub const CONFIRMED_DEPLOYMENT: &str = "d.status='success' AND d.runtime_receipt->>'phase'='deployed' AND d.runtime_receipt->'receipt' <> 'null'::jsonb";

#[derive(Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub struct WorkspaceStand {
    pub id: Uuid,
    pub target_id: Uuid,
    pub repository_count: i64,
    pub name: String,
    pub url: Option<String>,
    pub configuration_id: Uuid,
    pub configuration_name: String,
    pub repository_name: String,
    pub latest_status: Option<String>,
    pub latest_repository_name: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub latest_at: Option<OffsetDateTime>,
    pub latest_ref: Option<String>,
    pub confirmed_commit: Option<String>,
    pub confirmed_repository_name: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub confirmed_at: Option<OffsetDateTime>,
}

#[derive(Default, Serialize, utoipa::ToSchema)]
pub struct WorkspaceStandPage {
    pub items: Vec<WorkspaceStand>,
    pub total: i64,
}

pub async fn stands(
    db: &mut sqlx::PgConnection,
    group: Uuid,
    (view_groups, view_repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
    repository: Option<Uuid>,
    (limit, offset): (i64, i64),
) -> Result<WorkspaceStandPage, sqlx::Error> {
    let predicate = view_repository_predicate(2, 3);
    let visible_targets = format!(
        "WITH visible_targets AS (
            SELECT e.id,COALESCE(e.stand_environment_id,e.id) AS stand_id,
                   p.id AS configuration_id,p.name AS configuration_name,g.slug||'/'||r.slug AS repository_name
            FROM environments e JOIN projects p ON p.id=e.project_id
            JOIN repository_catalog r ON r.id=p.repository_id JOIN git_groups g ON g.id=r.group_id
            WHERE r.group_id=$1 AND {predicate} AND ($4::uuid IS NULL OR r.id=$4)
              AND e.purpose IN ('stand','stand_component')
        )"
    );
    let total = sqlx::query_scalar(&format!(
        "{visible_targets} SELECT count(DISTINCT stand_id) FROM visible_targets"
    ))
    .bind(group)
    .bind(view_groups)
    .bind(view_repositories)
    .bind(repository)
    .fetch_one(&mut *db)
    .await?;
    let items = sqlx::query_as(&format!(
        "{visible_targets}
         SELECT e.id,e.name,e.url, chosen.id AS target_id,chosen.configuration_id,chosen.configuration_name,chosen.repository_name,
                e.repository_count, latest.status AS latest_status, latest.created_at AS latest_at,
                latest.git_ref AS latest_ref, latest.repository_name AS latest_repository_name,
                confirmed.commit AS confirmed_commit, confirmed.created_at AS confirmed_at,
                confirmed.repository_name AS confirmed_repository_name
         FROM (
             SELECT stand.id,stand.name,stand.url,count(DISTINCT v.configuration_id) AS repository_count
             FROM environments stand JOIN visible_targets v ON v.stand_id=stand.id
             WHERE stand.purpose='stand' GROUP BY stand.id
             ORDER BY lower(stand.name),stand.id LIMIT $5 OFFSET $6
         ) e
         JOIN LATERAL (
             SELECT v.* FROM visible_targets v WHERE v.stand_id=e.id
             ORDER BY (v.id=e.id) DESC,lower(v.repository_name),v.id LIMIT 1
         ) chosen ON true
         LEFT JOIN LATERAL (
             SELECT d.status,d.created_at,d.git_ref,v.repository_name FROM deployments d
             JOIN visible_targets v ON v.id=d.environment_id WHERE v.stand_id=e.id
             ORDER BY d.created_at DESC,d.id DESC LIMIT 1
         ) latest ON true
         LEFT JOIN LATERAL (
             SELECT d.runtime_receipt#>>'{{receipt,sourceCommit}}' AS commit,d.created_at,v.repository_name
             FROM deployments d JOIN visible_targets v ON v.id=d.environment_id
             WHERE v.stand_id=e.id AND {CONFIRMED_DEPLOYMENT}
             ORDER BY d.created_at DESC,d.id DESC LIMIT 1
         ) confirmed ON true
         ORDER BY lower(e.name),e.id"
    ))
    .bind(group)
    .bind(view_groups)
    .bind(view_repositories)
    .bind(repository)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await?;
    Ok(WorkspaceStandPage { items, total })
}

#[derive(Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub struct WorkspaceDevelopmentRow {
    pub id: Uuid,
    pub name: String,
    pub configuration_id: Uuid,
    pub repository_name: String,
    pub runtime: String,
    pub preparation: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub retired_at: Option<OffsetDateTime>,
    pub occupied: bool,
}

#[derive(Default, Serialize, utoipa::ToSchema)]
pub struct WorkspaceDevelopmentPage {
    pub items: Vec<WorkspaceDevelopmentRow>,
    pub total: i64,
}

pub async fn development_workspaces(
    db: &mut sqlx::PgConnection,
    group: Uuid,
    (view_groups, view_repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
    projects: Option<(&[Uuid], &[Uuid])>,
    repository: Option<Uuid>,
    workspace: Option<Uuid>,
    (limit, offset): (i64, i64),
) -> Result<WorkspaceDevelopmentPage, sqlx::Error> {
    let predicate = view_repository_predicate(2, 3);
    let (trackers, projects) = projects.unzip();
    let rows = format!(
        "FROM development_workspaces w JOIN projects p ON p.id=w.project_id AND p.repository_id=w.repository_id
         JOIN repository_catalog r ON r.id=w.repository_id JOIN git_groups g ON g.id=r.group_id
         WHERE r.group_id=$1 AND {predicate} AND ($4::uuid IS NULL OR r.id=$4)
           AND ($5::uuid IS NULL OR w.id=$5)
           AND ($6::uuid[] IS NULL OR (w.tracker_instance_id,w.tracker_project_id)
                IN (SELECT * FROM unnest($6::uuid[],$7::uuid[])))"
    );
    let total = sqlx::query_scalar(&format!("SELECT count(*) {rows}"))
        .bind(group)
        .bind(view_groups)
        .bind(view_repositories)
        .bind(repository)
        .bind(workspace)
        .bind(trackers)
        .bind(projects)
        .fetch_one(&mut *db)
        .await?;
    let items = sqlx::query_as(&format!(
        "SELECT w.id,w.name,w.project_id AS configuration_id,g.slug||'/'||r.slug AS repository_name,
                w.runtime,w.preparation,w.retired_at,EXISTS (
                    SELECT 1 FROM development_workspace_sessions s
                    WHERE s.workspace_id=w.id AND s.ended_at IS NULL
                ) AS occupied
         {rows} ORDER BY (w.retired_at IS NOT NULL),lower(w.name),w.id LIMIT $8 OFFSET $9"
    ))
    .bind(group)
    .bind(view_groups)
    .bind(view_repositories)
    .bind(repository)
    .bind(workspace)
    .bind(trackers)
    .bind(projects)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await?;
    Ok(WorkspaceDevelopmentPage { items, total })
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
        sqlx::query_scalar(&format!(
            "SELECT count(*) FROM forge_space_catalog c{filter}"
        ))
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
