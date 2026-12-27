//! PostgreSQL projections for project summaries and JUnit outcomes.

pub mod architecture;

use cicd_app::test_reports::JunitSuite;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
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
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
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

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TestReportSummary {
    tests_total: i64,
    tests_passed: i64,
    tests_failed: i64,
    tests_skipped: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TestReportPage {
    items: Vec<TestReport>,
    total: i64,
    summary: TestReportSummary,
}

pub async fn job_reports(
    pool: &PgPool,
    job_id: Uuid,
    limit: i64,
    offset: i64,
    search: &str,
) -> Result<TestReportPage, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let scope = "FROM test_reports WHERE job_id=$1 AND strpos(lower(suite_name),lower($2))>0";
    let (total, tests_total, tests_passed, tests_failed, tests_skipped) =
        sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(&format!(
            "SELECT count(*),coalesce(sum(tests_total),0),coalesce(sum(tests_passed),0),\
         coalesce(sum(tests_failed),0),coalesce(sum(tests_skipped),0) {scope}",
        ))
        .bind(job_id)
        .bind(search)
        .fetch_one(&mut *tx)
        .await?;
    let items = sqlx::query_as::<_, TestReport>(&format!(
        "SELECT id,job_id,suite_name,tests_total,tests_passed,tests_failed,tests_skipped,duration_ms,created_at \
         {scope} ORDER BY suite_name,id LIMIT $3 OFFSET $4",
    ))
    .bind(job_id)
    .bind(search)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(TestReportPage {
        items,
        total,
        summary: TestReportSummary {
            tests_total,
            tests_passed,
            tests_failed,
            tests_skipped,
        },
    })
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
