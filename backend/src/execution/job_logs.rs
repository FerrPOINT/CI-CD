//! Attempt selection and bounded reads for the Forge job journal.

use cicd_infra::job_logs::{self as store, Cursor, JobAttempt, JobLog, JobLogPage};
use cicd_infra::{active_or_latest_attempt_id, append_job_log};
use futures_util::Stream;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum LogError {
    #[error("job or attempt not found")]
    AttemptNotFound,
    #[error("{0}")]
    InvalidQuery(&'static str),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

fn attempt_error(error: sqlx::Error) -> LogError {
    match error {
        sqlx::Error::RowNotFound => LogError::AttemptNotFound,
        other => LogError::Storage(other),
    }
}

async fn select_attempt(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Option<Uuid>,
) -> Result<Uuid, LogError> {
    match attempt_id {
        Some(id) => store::attempt_status(pool, job_id, id).await.map(|_| id),
        None => active_or_latest_attempt_id(pool, job_id).await,
    }
    .map_err(attempt_error)
}

pub(crate) async fn list_attempts(
    pool: &PgPool,
    job_id: Uuid,
) -> Result<Vec<JobAttempt>, LogError> {
    store::list_attempts(pool, job_id)
        .await
        .map_err(attempt_error)
}

pub(crate) async fn list(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Option<Uuid>,
) -> Result<Vec<JobLog>, LogError> {
    let id = select_attempt(pool, job_id, attempt_id).await?;
    Ok(store::list(pool, job_id, id).await?)
}

#[derive(Default)]
pub(crate) struct PageOptions {
    pub(crate) after: Option<i32>,
    pub(crate) before: Option<i32>,
    pub(crate) limit: Option<i64>,
    pub(crate) q: Option<String>,
}

impl PageOptions {
    fn validate(&self) -> Result<(Cursor, i64, Option<&str>), LogError> {
        let limit = self.limit.unwrap_or(200);
        if !(1..=200).contains(&limit) {
            return Err(LogError::InvalidQuery("limit must be between 1 and 200"));
        }
        let search = self.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
        if search.is_some_and(|q| q.chars().count() > 128) {
            return Err(LogError::InvalidQuery("q must be at most 128 characters"));
        }
        let cursor = match self.before {
            Some(before) if before > 0 => Cursor::Before(before),
            Some(_) => return Err(LogError::InvalidQuery("before must be greater than 0")),
            None => {
                let after = self.after.unwrap_or(0);
                if after < 0 {
                    return Err(LogError::InvalidQuery(
                        "after must be greater than or equal to 0",
                    ));
                }
                Cursor::After(after)
            }
        };
        Ok((cursor, limit, search))
    }
}

pub(crate) async fn page(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Option<Uuid>,
    options: PageOptions,
) -> Result<JobLogPage, LogError> {
    let id = select_attempt(pool, job_id, attempt_id).await?;
    let (cursor, limit, search) = options.validate()?;
    Ok(store::page(pool, job_id, id, cursor, limit, search).await?)
}

pub(crate) async fn append(pool: &PgPool, job_id: Uuid, message: &str) -> Result<JobLog, LogError> {
    let attempt_id = select_attempt(pool, job_id, None).await?;
    Ok(append_job_log(pool, job_id, attempt_id, message).await?)
}

pub(crate) enum LogEvent {
    Line { sequence: i32, message: String },
    Done(String),
}

pub(crate) async fn stream(
    pool: PgPool,
    job_id: Uuid,
    after: i32,
) -> Result<impl Stream<Item = Result<LogEvent, sqlx::Error>>, LogError> {
    let attempt_id = select_attempt(&pool, job_id, None).await?;
    Ok(log_events(pool, job_id, attempt_id, after))
}

// The response owns this state: dropping a disconnected or canceled response
// drops its query/sleep too. At most one bounded page is retained for slow readers.
fn log_events(
    pool: PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    after: i32,
) -> impl Stream<Item = Result<LogEvent, sqlx::Error>> {
    struct Cursor {
        pool: PgPool,
        job: Uuid,
        attempt: Uuid,
        after: i32,
        rows: std::collections::VecDeque<(i32, String)>,
        terminal: Option<String>,
        finished: bool,
    }
    let state = Cursor {
        pool,
        job: job_id,
        attempt: attempt_id,
        after,
        rows: Default::default(),
        terminal: None,
        finished: false,
    };
    futures_util::stream::try_unfold(state, |mut cursor| async move {
        loop {
            if cursor.finished {
                return Ok(None);
            }
            if let Some((sequence, message)) = cursor.rows.pop_front() {
                cursor.after = sequence;
                return Ok(Some((LogEvent::Line { sequence, message }, cursor)));
            }
            cursor.rows = store::tail(&cursor.pool, cursor.job, cursor.attempt, cursor.after)
                .await?
                .into();
            if !cursor.rows.is_empty() {
                continue;
            }
            if let Some(status) = cursor.terminal.take() {
                cursor.finished = true;
                return Ok(Some((LogEvent::Done(status), cursor)));
            }
            let status = store::attempt_status(&cursor.pool, cursor.job, cursor.attempt).await?;
            if matches!(status.as_str(), "success" | "failed" | "canceled") {
                // Observe the terminal commit before a final read: the tail may
                // have committed between the empty page and the status query.
                cursor.terminal = Some(status);
                continue;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_page_options_keep_cursor_precedence_and_literal_search() {
        let options = PageOptions {
            after: Some(-1),
            before: Some(201),
            q: Some(r"  100%_ok\done  ".into()),
            ..Default::default()
        };
        assert_eq!(
            options.validate().unwrap(),
            (Cursor::Before(201), 200, Some(r"100%_ok\done"))
        );
        let options = PageOptions {
            q: Some("  ".into()),
            ..Default::default()
        };
        assert_eq!(options.validate().unwrap(), (Cursor::After(0), 200, None));
    }

    #[test]
    fn log_page_options_reject_out_of_range_input() {
        for (options, message) in [
            (
                PageOptions {
                    limit: Some(201),
                    ..Default::default()
                },
                "limit must be between 1 and 200",
            ),
            (
                PageOptions {
                    q: Some("я".repeat(129)),
                    ..Default::default()
                },
                "q must be at most 128 characters",
            ),
            (
                PageOptions {
                    before: Some(0),
                    ..Default::default()
                },
                "before must be greater than 0",
            ),
            (
                PageOptions {
                    after: Some(-1),
                    ..Default::default()
                },
                "after must be greater than or equal to 0",
            ),
        ] {
            assert_eq!(options.validate().unwrap_err().to_string(), message);
        }
    }
}
