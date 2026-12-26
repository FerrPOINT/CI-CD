//! Durable architecture reports, independent of temporary runner artifacts.

use cicd_app::architecture_reports::{ReportError, ScanInput, SnapshotContents, normalize_inputs};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction, types::Json};
use time::OffsetDateTime;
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

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Reservation {
    pub id: Uuid,
    pub replayed: bool,
}

#[derive(Debug, FromRow, Serialize, utoipa::ToSchema)]
pub struct SnapshotReceipt {
    pub scan_id: Uuid,
    pub content_sha256: String,
    #[serde(with = "time::serde::rfc3339")]
    pub published_at: OffsetDateTime,
}

#[derive(Debug, FromRow, Serialize, utoipa::ToSchema)]
pub struct C4Input {
    pub repository_id: Uuid,
    #[schema(value_type = Option<std::collections::BTreeMap<String, Value>>)]
    pub declaration: Option<Value>,
}

#[derive(FromRow, Serialize, utoipa::ToSchema)]
pub struct ConfigurationChoice {
    pub id: Uuid,
    pub name: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ConfigurationChoices {
    pub items: Vec<ConfigurationChoice>,
    pub total: i64,
}

pub async fn configuration_choices(
    pool: &PgPool,
    repository: Uuid,
    bound_project: Option<Uuid>,
    search: &str,
    limit: i64,
    offset: i64,
) -> Result<ConfigurationChoices, sqlx::Error> {
    let mut tx = crate::read_snapshot(pool).await?;
    let total = sqlx::query_scalar(
        "SELECT count(*) FROM projects
         WHERE repository_id=$1 AND ($2::uuid IS NULL OR id=$2)
           AND strpos(lower(name), lower($3)) > 0",
    )
    .bind(repository)
    .bind(bound_project)
    .bind(search)
    .fetch_one(&mut *tx)
    .await?;
    let items = sqlx::query_as(
        "SELECT id, name FROM projects
         WHERE repository_id=$1 AND ($2::uuid IS NULL OR id=$2)
           AND strpos(lower(name), lower($3)) > 0
         ORDER BY lower(name), id LIMIT $4 OFFSET $5",
    )
    .bind(repository)
    .bind(bound_project)
    .bind(search)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ConfigurationChoices { items, total })
}

pub struct SnapshotSelection {
    pub receipt: SnapshotReceipt,
    pub inputs: Vec<ScanInput>,
}

#[derive(Debug, FromRow, Serialize, utoipa::ToSchema)]
pub struct ScanProgress {
    pub id: Uuid,
    pub state: String,
    pub publication_error: Option<String>,
}

pub async fn progress(
    pool: &PgPool,
    project: Uuid,
    scan: Uuid,
) -> Result<Option<(ScanProgress, Vec<ScanInput>)>, sqlx::Error> {
    let mut tx = crate::read_snapshot(pool).await?;
    let row = sqlx::query_as::<_, ScanProgress>(
        "SELECT r.id,r.publication_error,CASE
             WHEN s.scan_id IS NOT NULL THEN 'published'
             WHEN r.publication_error IS NOT NULL OR EXISTS (
               SELECT 1 FROM architecture_scan_inputs i LEFT JOIN pipelines p ON p.id=i.pipeline_id
               WHERE i.scan_id=r.id AND (p.id IS NULL OR p.status IN ('failed','canceled'))
             ) THEN 'failed'
             WHEN NOT EXISTS (
               SELECT 1 FROM architecture_scan_inputs i JOIN pipelines p ON p.id=i.pipeline_id
               WHERE i.scan_id=r.id AND p.status<>'success'
             ) THEN 'publishing'
             WHEN EXISTS (
               SELECT 1 FROM architecture_scan_inputs i JOIN pipelines p ON p.id=i.pipeline_id
               WHERE i.scan_id=r.id AND p.status IN ('running','success')
             ) THEN 'running'
             ELSE 'queued'
         END AS state
         FROM architecture_scans r LEFT JOIN architecture_snapshots s ON s.scan_id=r.id
         WHERE r.id=$1 AND r.project_id=$2",
    )
    .bind(scan)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    let result = match row {
        Some(row) => Some((row, load_inputs(&mut tx, scan).await?)),
        None => None,
    };
    tx.commit().await?;
    Ok(result)
}

pub async fn bind_pipeline(
    tx: &mut Transaction<'_, Postgres>,
    scan: Uuid,
    input: &ScanInput,
    pipeline: Uuid,
) -> Result<(), Error> {
    let updated = sqlx::query(
        "UPDATE architecture_scan_inputs i SET pipeline_id=$4
         FROM pipelines p JOIN projects project ON project.id=p.project_id
         WHERE i.scan_id=$1 AND i.repository_id=$2 AND i.commit_sha=$3 AND i.pipeline_id IS NULL
           AND p.id=$4 AND p.commit_sha=i.commit_sha AND project.repository_id=i.repository_id",
    )
    .bind(scan)
    .bind(input.repository_id)
    .bind(&input.commit)
    .bind(pipeline)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(Error::RequestConflict);
    }
    Ok(())
}

pub async fn execution_repositories<'e>(
    db: impl sqlx::PgExecutor<'e>,
    scan: Uuid,
) -> Result<Option<Vec<Uuid>>, sqlx::Error> {
    let repositories = sqlx::query_as::<_, (Option<Uuid>, Vec<Uuid>)>(
        "SELECT configuration.repository_id,
                ARRAY(SELECT input.repository_id FROM architecture_scan_inputs input
                      WHERE input.scan_id=request.id ORDER BY input.repository_id)
         FROM architecture_scans request JOIN projects configuration ON configuration.id=request.project_id
         WHERE request.id=$1",
    )
    .bind(scan)
    .fetch_optional(db)
    .await?;
    Ok(repositories.and_then(|(anchor, inputs)| {
        anchor.map(|anchor| std::iter::once(anchor).chain(inputs).collect())
    }))
}

pub async fn selected_commit(
    pool: &PgPool,
    pipeline: Uuid,
) -> Result<Option<ScanInput>, sqlx::Error> {
    let row = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT repository_id,commit_sha FROM architecture_scan_inputs WHERE pipeline_id=$1",
    )
    .bind(pipeline)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(repository_id, commit)| ScanInput {
        repository_id,
        commit,
    }))
}

pub async fn ready_to_publish(pool: &PgPool) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.project_id,r.id FROM architecture_scans r
         WHERE r.publication_error IS NULL
           AND NOT EXISTS (SELECT 1 FROM architecture_snapshots s WHERE s.scan_id=r.id)
           AND EXISTS (SELECT 1 FROM architecture_scan_inputs i WHERE i.scan_id=r.id)
           AND NOT EXISTS (
               SELECT 1 FROM architecture_scan_inputs i LEFT JOIN pipelines p ON p.id=i.pipeline_id
               WHERE i.scan_id=r.id AND (
                 p.status IS DISTINCT FROM 'success' OR NOT EXISTS (
                   SELECT 1 FROM stages s JOIN jobs j ON j.stage_id=s.id
                   JOIN job_leases l ON l.job_id=j.id
                   WHERE s.pipeline_id=p.id AND j.name='architecture-scan' AND j.status='success'
                     AND l.runner_id IS NULL AND l.lease_status='completed'
                     AND l.terminal_status='success' AND l.completed_at IS NOT NULL
                     AND l.acknowledged_at IS NOT NULL AND l.completion_received_at IS NOT NULL
                     AND l.generation=(SELECT max(last.generation) FROM job_leases last WHERE last.job_id=j.id)
                 )
               )
           )
         ORDER BY r.request_order LIMIT 16",
    )
    .fetch_all(pool)
    .await
}

#[derive(FromRow)]
pub struct ReadyArtifact {
    pub storage_path: Option<String>,
    pub sha256: Option<String>,
    pub acknowledged: bool,
}

pub async fn artifacts(
    pool: &PgPool,
    scan: Uuid,
    name: &str,
) -> Result<Vec<ReadyArtifact>, sqlx::Error> {
    sqlx::query_as(
        "SELECT ar.storage_path,ar.sha256,COALESCE(
             l.runner_id IS NULL AND l.lease_status='completed' AND l.terminal_status='success'
             AND l.acknowledged_at IS NOT NULL AND l.completion_received_at IS NOT NULL,
             false
         ) AS acknowledged
         FROM architecture_scan_inputs i
         JOIN pipelines p ON p.id=i.pipeline_id AND p.status='success'
         JOIN stages s ON s.pipeline_id=p.id
         JOIN jobs j ON j.stage_id=s.id AND j.name='architecture-scan' AND j.status='success'
         LEFT JOIN LATERAL (
             SELECT lease.* FROM job_leases lease WHERE lease.job_id=j.id
             ORDER BY lease.generation DESC LIMIT 1
         ) l ON true
         LEFT JOIN artifacts ar ON ar.job_id=j.id AND ar.attempt_id=l.attempt_id
             AND ar.name=$2 AND ar.purged_at IS NULL AND ar.expires_at>now()
         WHERE i.scan_id=$1 ORDER BY i.repository_id",
    )
    .bind(scan)
    .bind(name)
    .fetch_all(pool)
    .await
}

pub async fn publication_failed(
    pool: &PgPool,
    scan: Uuid,
    reason: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE architecture_scans r SET publication_error=$2
         WHERE r.id=$1 AND r.publication_error IS NULL
           AND NOT EXISTS (SELECT 1 FROM architecture_snapshots s WHERE s.scan_id=r.id)",
    )
    .bind(scan)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn owns_job(pool: &PgPool, job: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs j JOIN stages s ON s.id=j.stage_id
         JOIN pipeline_plans p ON p.pipeline_id=s.pipeline_id
         WHERE j.id=$1 AND p.config_source='architecture_scan')",
    )
    .bind(job)
    .fetch_one(pool)
    .await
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
pub async fn select(
    pool: &PgPool,
    project: Uuid,
    scan_id: Option<Uuid>,
) -> Result<Option<SnapshotSelection>, sqlx::Error> {
    let mut tx = crate::read_snapshot(pool).await?;
    let receipt = sqlx::query_as::<_, SnapshotReceipt>(
        "SELECT s.scan_id,s.content_sha256,s.published_at
         FROM architecture_scans r JOIN architecture_snapshots s ON s.scan_id=r.id
         WHERE r.project_id=$1 AND ($2::uuid IS NULL OR r.id=$2)
         ORDER BY r.request_order DESC LIMIT 1",
    )
    .bind(project)
    .bind(scan_id)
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

pub async fn snapshot_report(
    pool: &PgPool,
    project: Uuid,
    selection: &SnapshotSelection,
    repository: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let report = sqlx::query_scalar::<_, Json<Value>>(
        "SELECT report.value
         FROM architecture_scans r JOIN architecture_snapshots s ON s.scan_id=r.id
         CROSS JOIN LATERAL jsonb_array_elements(s.reports) AS report(value)
         WHERE r.project_id=$1 AND s.scan_id=$2 AND s.content_sha256=$3
           AND report.value #>> '{input,repository_id}' = $4::uuid::text",
    )
    .bind(project)
    .bind(selection.receipt.scan_id)
    .bind(&selection.receipt.content_sha256)
    .bind(repository)
    .fetch_optional(pool)
    .await?;
    Ok(report.map(|Json(body)| body))
}

/// Return the compact declarations after the caller has authorized the entire snapshot.
pub async fn snapshot_c4(
    pool: &PgPool,
    project: Uuid,
    selection: &SnapshotSelection,
) -> Result<Vec<C4Input>, sqlx::Error> {
    sqlx::query_as(
        "SELECT (report.value #>> '{input,repository_id}')::uuid AS repository_id,
                report.value -> 'c4' AS declaration
         FROM architecture_scans r JOIN architecture_snapshots s ON s.scan_id=r.id
         CROSS JOIN LATERAL jsonb_array_elements(s.reports) AS report(value)
         WHERE r.project_id=$1 AND s.scan_id=$2 AND s.content_sha256=$3
         ORDER BY repository_id",
    )
    .bind(project)
    .bind(selection.receipt.scan_id)
    .bind(&selection.receipt.content_sha256)
    .fetch_all(pool)
    .await
}
