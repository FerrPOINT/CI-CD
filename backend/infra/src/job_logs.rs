//! SQL projections for attempt history, log pages and live log tails.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct JobAttempt {
    id: Uuid,
    job_id: Uuid,
    attempt_no: i32,
    status: String,
    trigger: String,
    exit_code: Option<i32>,
    error_tail: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct JobLog {
    pub id: i64,
    pub job_id: Uuid,
    pub attempt_id: Uuid,
    pub sequence: i32,
    pub message: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct JobLogPage {
    items: Vec<JobLog>,
    next_after: Option<i32>,
    /// Total matching rows for the current filter (K4.2 windowing).
    total: i64,
    /// True when a `before` window has older rows beyond this page.
    has_more_before: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cursor {
    Before(i32),
    After(i32),
}

pub async fn list_attempts(pool: &PgPool, job_id: Uuid) -> Result<Vec<JobAttempt>, sqlx::Error> {
    let job_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM jobs WHERE id = $1)")
        .bind(job_id)
        .fetch_one(pool)
        .await?;
    if !job_exists {
        return Err(sqlx::Error::RowNotFound);
    }
    crate::active_or_latest_attempt_id(pool, job_id).await?;
    sqlx::query_as(
        "SELECT id, job_id, attempt_no, status, trigger, exit_code, error_tail, created_at, started_at, finished_at
         FROM execution_attempts WHERE job_id = $1 ORDER BY attempt_no DESC",
    )
    .bind(job_id)
    .fetch_all(pool)
    .await
}

pub async fn attempt_status(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM execution_attempts WHERE id = $1 AND job_id = $2")
        .bind(attempt_id)
        .bind(job_id)
        .fetch_one(pool)
        .await
}

pub async fn list(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
) -> Result<Vec<JobLog>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, job_id, attempt_id, sequence, message, created_at
         FROM job_logs WHERE job_id = $1 AND attempt_id = $2 ORDER BY sequence",
    )
    .bind(job_id)
    .bind(attempt_id)
    .fetch_all(pool)
    .await
}

pub async fn tail(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    after: i32,
) -> Result<Vec<(i32, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT sequence, message FROM job_logs
         WHERE job_id = $1 AND attempt_id = $2 AND sequence > $3 ORDER BY sequence LIMIT 200",
    )
    .bind(job_id)
    .bind(attempt_id)
    .bind(after)
    .fetch_all(pool)
    .await
}

pub async fn page(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    cursor: Cursor,
    limit: i64,
    search: Option<&str>,
) -> Result<JobLogPage, sqlx::Error> {
    let (operator, order, bound) = match cursor {
        Cursor::Before(before) => ("<", "DESC", before),
        Cursor::After(after) => (">", "ASC", after),
    };
    let predicate = format!(
        "WHERE job_id = $1 AND attempt_id = $2 AND sequence {operator} $3
           AND ($4::TEXT IS NULL OR message ILIKE $4 ESCAPE '\\')",
    );
    let search_pattern = search.map(like_contains_pattern);
    let mut items: Vec<JobLog> = sqlx::query_as(&format!(
        "SELECT id, job_id, attempt_id, sequence, message, created_at FROM job_logs
         {predicate} ORDER BY sequence {order} LIMIT $5",
    ))
    .bind(job_id)
    .bind(attempt_id)
    .bind(bound)
    .bind(search_pattern.as_deref())
    .bind(limit + 1)
    .fetch_all(pool)
    .await?;
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM job_logs {predicate}"))
        .bind(job_id)
        .bind(attempt_id)
        .bind(bound)
        .bind(search_pattern.as_deref())
        .fetch_one(pool)
        .await?;

    let before = matches!(cursor, Cursor::Before(_));
    let has_more_before = before && items.len() as i64 > limit;
    items.truncate(limit as usize);
    if before {
        items.reverse();
    }
    let next_after = if has_more_before {
        items.first().map(|log| log.sequence)
    } else {
        items
            .last()
            .map(|log| log.sequence)
            .filter(|_| total > items.len() as i64)
    };
    Ok(JobLogPage {
        items,
        next_after,
        total,
        has_more_before,
    })
}

fn like_contains_pattern(value: &str) -> String {
    let mut pattern = String::with_capacity(value.len() + 2);
    pattern.push('%');
    for ch in value.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_treats_wildcards_and_backslashes_as_literal_text() {
        assert_eq!(like_contains_pattern(r"100%_ok\done"), r"%100\%\_ok\\done%");
    }
}
