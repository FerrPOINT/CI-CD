//! Pipeline persistence shared by the ordinary and delegated routes.

pub mod trigger;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Pipeline {
    pub id: Uuid,
    pub project_id: Uuid,
    pub git_ref: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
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
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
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
    pub created_at: DateTime<Utc>,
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
    let mut details = Vec::with_capacity(stages.len());
    for stage in stages {
        let jobs = sqlx::query_as::<_, Job>(
            "SELECT id, stage_id, name, image, command, required_tags, required_secrets, \
                    artifact_paths, position, status, started_at, finished_at \
             FROM jobs WHERE stage_id = $1 ORDER BY position",
        )
        .bind(stage.id)
        .fetch_all(&mut *connection)
        .await?;
        details.push(StageDetail { stage, jobs });
    }
    Ok(PipelineDetail {
        pipeline,
        plan,
        stages: details,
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
