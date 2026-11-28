//! PostgreSQL projections for project summaries and JUnit outcomes.

use chrono::{DateTime, Utc};
use cicd_app::test_reports::JunitSuite;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct Report {
    pub total_pipelines: i64,
    pub successful_pipelines: i64,
    pub failed_pipelines: i64,
    pub success_rate: f64,
    pub average_duration_seconds: f64,
}

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct TestReport {
    pub id: Uuid,
    pub job_id: Uuid,
    pub suite_name: String,
    pub tests_total: i32,
    pub tests_passed: i32,
    pub tests_failed: i32,
    pub tests_skipped: i32,
    pub duration_ms: Option<i32>,
    pub created_at: DateTime<Utc>,
}

pub async fn project_summary(pool: &PgPool, project_id: Uuid) -> Result<Report, sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*)::bigint AS total_pipelines,
                count(*) FILTER (WHERE status = 'success')::bigint AS successful_pipelines,
                count(*) FILTER (WHERE status = 'failed')::bigint AS failed_pipelines,
                COALESCE(count(*) FILTER (WHERE status = 'success')::float8 /
                         NULLIF(count(*) FILTER (WHERE status IN ('success', 'failed', 'canceled')), 0), 0)::float8 AS success_rate,
                COALESCE(avg(EXTRACT(EPOCH FROM (finished_at - started_at)))
                         FILTER (WHERE finished_at IS NOT NULL AND started_at IS NOT NULL), 0)::float8 AS average_duration_seconds
         FROM pipelines WHERE project_id = $1",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

pub async fn job_reports(pool: &PgPool, job_id: Uuid) -> Result<Vec<TestReport>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, job_id, suite_name, tests_total, tests_passed, tests_failed, tests_skipped, duration_ms, created_at
         FROM test_reports WHERE job_id = $1 ORDER BY suite_name",
    )
    .bind(job_id)
    .fetch_all(pool)
    .await
}

pub async fn replace_job_reports(
    pool: &PgPool,
    job_id: Uuid,
    suites: Vec<JunitSuite>,
) -> Result<Vec<TestReport>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Serialize complete replacements, including an upload to an empty report.
    sqlx::query("SELECT id FROM jobs WHERE id = $1 FOR NO KEY UPDATE")
        .bind(job_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM test_reports WHERE job_id = $1")
        .bind(job_id)
        .execute(&mut *tx)
        .await?;
    let mut reports = Vec::with_capacity(suites.len());
    for suite in suites {
        let row = sqlx::query_as(
            "INSERT INTO test_reports (id, job_id, suite_name, tests_total, tests_passed, tests_failed, tests_skipped, duration_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             RETURNING id, job_id, suite_name, tests_total, tests_passed, tests_failed, tests_skipped, duration_ms, created_at",
        )
        .bind(Uuid::new_v4())
        .bind(job_id)
        .bind(suite.name)
        .bind(suite.total)
        .bind(suite.passed)
        .bind(suite.failed)
        .bind(suite.skipped)
        .bind(suite.duration_ms)
        .fetch_one(&mut *tx)
        .await?;
        reports.push(row);
    }
    tx.commit().await?;
    Ok(reports)
}
