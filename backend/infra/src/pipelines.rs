//! Pipeline persistence shared by the ordinary and delegated routes.

pub mod authority;
pub mod job_control;
pub mod trigger;
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use std::collections::HashMap;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Pipeline {
    pub id: Uuid,
    pub project_id: Uuid,
    pub git_ref: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}
#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Stage {
    pub id: Uuid,
    pub pipeline_id: Uuid,
    pub name: String,
    pub position: i32,
    pub status: String,
}
#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Job {
    pub id: Uuid,
    pub stage_id: Uuid,
    pub name: String,
    pub image: String,
    pub command: String,
    pub required_tags: Vec<String>,
    pub required_secrets: Vec<String>,
    pub artifact_paths: Vec<String>,
    pub position: i32,
    pub status: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}
#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct PipelinePlan {
    pub pipeline_id: Uuid,
    pub config_source: String,
    pub parser_version: String,
    pub git_ref: String,
    pub resolved_commit_sha: Option<String>,
    pub config_sha256: String,
    pub plan_sha256: String,
    pub raw_config: String,
    pub plan: serde_json::Value,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct PipelineDetail {
    pub pipeline: Pipeline,
    pub plan: Option<PipelinePlan>,
    pub stages: Vec<StageDetail>,
}
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct StageDetail {
    #[serde(flatten)]
    pub stage: Stage,
    pub jobs: Vec<Job>,
}

pub async fn fetch_detail(pool: &PgPool, pipeline_id: Uuid) -> Result<PipelineDetail, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    fetch_detail_on(&mut connection, pipeline_id).await
}

pub async fn fetch_pipeline_on(
    connection: &mut PgConnection,
    pipeline_id: Uuid,
) -> Result<Pipeline, sqlx::Error> {
    sqlx::query_as::<_, Pipeline>(
        "SELECT id, project_id, git_ref, status, created_at, started_at, finished_at \
         FROM pipelines WHERE id = $1",
    )
    .bind(pipeline_id)
    .fetch_one(&mut *connection)
    .await
}

pub async fn fetch_detail_on(
    connection: &mut PgConnection,
    pipeline_id: Uuid,
) -> Result<PipelineDetail, sqlx::Error> {
    let pipeline = fetch_pipeline_on(connection, pipeline_id).await?;
    let plan = sqlx::query_as::<_, PipelinePlan>(
        "SELECT pipeline_id, config_source, parser_version, git_ref, resolved_commit_sha, config_sha256, plan_sha256, raw_config, plan, created_at \
         FROM pipeline_plans WHERE pipeline_id = $1",
    )
    .bind(pipeline_id)
    .fetch_optional(&mut *connection)
    .await?;
    let stages = sqlx::query_as::<_, Stage>(
        "SELECT id, pipeline_id, name, position, status \
         FROM stages WHERE pipeline_id = $1 ORDER BY position",
    )
    .bind(pipeline_id)
    .fetch_all(&mut *connection)
    .await?;
    let stage_ids: Vec<_> = stages.iter().map(|stage| stage.id).collect();
    let jobs = sqlx::query_as::<_, Job>(
        "SELECT id, stage_id, name, image, command, required_tags, required_secrets, \
                artifact_paths, position, status, started_at, finished_at \
         FROM jobs WHERE stage_id = ANY($1) ORDER BY stage_id, position",
    )
    .bind(&stage_ids)
    .fetch_all(&mut *connection)
    .await?;
    let mut jobs_by_stage = HashMap::<Uuid, Vec<Job>>::new();
    for job in jobs {
        jobs_by_stage.entry(job.stage_id).or_default().push(job);
    }
    Ok(PipelineDetail {
        pipeline,
        plan,
        stages: stages
            .into_iter()
            .map(|stage| StageDetail {
                jobs: jobs_by_stage.remove(&stage.id).unwrap_or_default(),
                stage,
            })
            .collect(),
    })
}

pub async fn has_exact_source_on(
    connection: &mut PgConnection,
    pipeline: Uuid,
    project: Uuid,
    commit: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pipelines WHERE id=$1 AND project_id=$2 AND commit_sha=$3)",
    )
    .bind(pipeline)
    .bind(project)
    .bind(commit)
    .fetch_one(connection)
    .await
}

pub async fn list_for_project(
    pool: &PgPool,
    project_id: Uuid,
    limit: i64,
    offset: i64,
    groups: Option<&[Uuid]>,
    (view_groups, view_repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
) -> Result<(Vec<Pipeline>, i64), sqlx::Error> {
    let predicate = crate::project_access::view_repository_predicate(3, 4);
    let filter = format!(
        "FROM pipelines x JOIN projects p ON p.id=x.project_id
         LEFT JOIN repository_catalog r ON r.id=p.repository_id
         WHERE x.project_id=$1 AND ($2::uuid[] IS NULL OR r.group_id=ANY($2)) AND {predicate}"
    );
    let mut tx = crate::read_snapshot(pool).await?;
    let total = sqlx::query_scalar(&format!("SELECT count(*) {filter}"))
        .bind(project_id)
        .bind(groups)
        .bind(view_groups)
        .bind(view_repositories)
        .fetch_one(&mut *tx)
        .await?;
    let items = sqlx::query_as(&format!(
        "SELECT x.id,x.project_id,x.git_ref,x.status,x.created_at,x.started_at,x.finished_at
         {filter} ORDER BY x.created_at DESC,x.id DESC LIMIT $5 OFFSET $6"
    ))
    .bind(project_id)
    .bind(groups)
    .bind(view_groups)
    .bind(view_repositories)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((items, total))
}

pub async fn pipeline_status(pool: &PgPool, pipeline_id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM pipelines WHERE id = $1")
        .bind(pipeline_id)
        .fetch_one(pool)
        .await
}

pub async fn pipeline_variables(
    pool: &PgPool,
    pipeline_id: Uuid,
) -> Result<Option<Option<serde_json::Value>>, sqlx::Error> {
    sqlx::query_scalar("SELECT variables FROM pipelines WHERE id = $1")
        .bind(pipeline_id)
        .fetch_optional(pool)
        .await
}
