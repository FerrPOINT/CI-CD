//! Durable architecture reports, independent of temporary runner artifacts.

use chrono::{DateTime, Utc};
use cicd_app::architecture_reports::{ReportError, ScanInput, SnapshotContents, normalize_inputs};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction, types::Json};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Invalid(#[from] ReportError),
    #[error("scan is unavailable")]
    NotFound,
    #[error("the request key is already bound to another selection")]
    RequestConflict,
    #[error("the scan already has a different published snapshot")]
    PublicationConflict,
}

#[derive(Debug, Serialize)]
pub struct Reservation {
    pub id: Uuid,
    pub replayed: bool,
}

#[derive(Debug, FromRow, Serialize)]
pub struct SnapshotReceipt {
    pub scan_id: Uuid,
    pub content_sha256: String,
    pub published_at: DateTime<Utc>,
}

pub struct SnapshotSelection {
    pub receipt: SnapshotReceipt,
    pub inputs: Vec<ScanInput>,
}

async fn load_inputs(
    connection: &mut PgConnection,
    scan: Uuid,
) -> Result<Vec<ScanInput>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT repository_id,commit_sha FROM architecture_scan_inputs
         WHERE scan_id=$1 ORDER BY repository_id",
    )
    .bind(scan)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(repository_id, commit)| ScanInput {
            repository_id,
            commit,
        })
        .collect())
}

/// Uses the caller's transaction so a request and its queue work can commit together.
pub async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    requester: Uuid,
    request_key: Uuid,
    inputs: Vec<ScanInput>,
) -> Result<Reservation, Error> {
    let inputs = normalize_inputs(inputs)?;
    let proposed = Uuid::now_v7();
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO architecture_scans(id,project_id,requester_id,request_key)
         VALUES($1,$2,$3,$4)
         ON CONFLICT(project_id,requester_id,request_key) DO NOTHING
         RETURNING id",
    )
    .bind(proposed)
    .bind(project)
    .bind(requester)
    .bind(request_key)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some(id) = inserted {
        let repositories = inputs
            .iter()
            .map(|entry| entry.repository_id)
            .collect::<Vec<_>>();
        let commits = inputs
            .iter()
            .map(|entry| entry.commit.as_str())
            .collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO architecture_scan_inputs(scan_id,repository_id,commit_sha)
             SELECT $1,repository_id,commit_sha
             FROM unnest($2::uuid[],$3::text[]) AS input(repository_id,commit_sha)",
        )
        .bind(id)
        .bind(repositories)
        .bind(commits)
        .execute(&mut **tx)
        .await?;
        return Ok(Reservation {
            id,
            replayed: false,
        });
    }

    let id = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM architecture_scans WHERE project_id=$1 AND requester_id=$2 AND request_key=$3",
    )
    .bind(project)
    .bind(requester)
    .bind(request_key)
    .fetch_one(&mut **tx)
    .await?;
    if load_inputs(tx, id).await? != inputs {
        return Err(Error::RequestConflict);
    }
    Ok(Reservation { id, replayed: true })
}

/// Caller binds artifacts to successful attempts before invoking publication.
pub async fn publish(
    pool: &PgPool,
    project: Uuid,
    scan: Uuid,
    artifacts: &[Vec<u8>],
) -> Result<SnapshotReceipt, Error> {
    let mut tx = pool.begin().await?;
    let available = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM architecture_scans WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(scan)
    .fetch_optional(&mut *tx)
    .await?;
    if available.is_none() {
        return Err(Error::NotFound);
    }
    let contents = SnapshotContents::from_artifacts(&load_inputs(&mut tx, scan).await?, artifacts)?;
    let inserted = sqlx::query_as::<_, SnapshotReceipt>(
        "INSERT INTO architecture_snapshots(scan_id,content_sha256,reports)
         VALUES($1,$2,$3) ON CONFLICT(scan_id) DO NOTHING
         RETURNING scan_id,content_sha256,published_at",
    )
    .bind(scan)
    .bind(contents.sha256())
    .bind(Json(contents.reports()))
    .fetch_optional(&mut *tx)
    .await?;

    let receipt = match inserted {
        Some(receipt) => receipt,
        None => sqlx::query_as(
            "SELECT scan_id,content_sha256,published_at FROM architecture_snapshots WHERE scan_id=$1",
        )
        .bind(scan)
        .fetch_one(&mut *tx)
        .await?,
    };
    if receipt.content_sha256 != contents.sha256() {
        return Err(Error::PublicationConflict);
    }
    tx.commit().await?;
    Ok(receipt)
}

/// Metadata is for the access check; the body is loaded after checking every input repository.
pub async fn latest(
    pool: &PgPool,
    project: Uuid,
) -> Result<Option<SnapshotSelection>, sqlx::Error> {
    let mut tx = crate::read_snapshot(pool).await?;
    let receipt = sqlx::query_as::<_, SnapshotReceipt>(
        "SELECT s.scan_id,s.content_sha256,s.published_at
         FROM architecture_scans r JOIN architecture_snapshots s ON s.scan_id=r.id
         WHERE r.project_id=$1 ORDER BY r.request_order DESC LIMIT 1",
    )
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    let selection = match receipt {
        Some(receipt) => Some(SnapshotSelection {
            inputs: load_inputs(&mut tx, receipt.scan_id).await?,
            receipt,
        }),
        None => None,
    };
    tx.commit().await?;
    Ok(selection)
}

pub async fn snapshot_body(
    pool: &PgPool,
    project: Uuid,
    selection: &SnapshotSelection,
) -> Result<Option<Vec<Value>>, sqlx::Error> {
    let reports = sqlx::query_scalar::<_, Json<Vec<Value>>>(
        "SELECT s.reports
         FROM architecture_scans r JOIN architecture_snapshots s ON s.scan_id=r.id
         WHERE r.project_id=$1 AND s.scan_id=$2 AND s.content_sha256=$3",
    )
    .bind(project)
    .bind(selection.receipt.scan_id)
    .bind(&selection.receipt.content_sha256)
    .fetch_optional(pool)
    .await?;
    Ok(reports.map(|Json(body)| body))
}
