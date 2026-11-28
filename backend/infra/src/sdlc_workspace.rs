use chrono::{DateTime, Utc};
use cicd_domain::sdlc_workspace::{
    TaskWorkspaceIntent, WorkspaceOperationReceipt, WorkspaceOperationRequest,
};
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

pub async fn begin_candidate_snapshot(
    pool: &PgPool,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn lock_operation_project(
    conn: &mut PgConnection,
    project: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM projects WHERE id=$1 FOR UPDATE")
        .bind(project)
        .fetch_optional(conn)
        .await
}

pub async fn operation_key_taken(
    conn: &mut PgConnection,
    project: Uuid,
    key: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sdlc_workspace_operations WHERE project_id=$1 AND operation_key=$2)")
        .bind(project)
        .bind(key)
        .fetch_one(conn)
        .await
}

pub async fn lock_repository_name(
    conn: &mut PgConnection,
    repository: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM repositories WHERE id=$1 FOR SHARE")
        .bind(repository)
        .fetch_optional(conn)
        .await
}

pub async fn lock_machine_token(
    conn: &mut PgConnection,
    token: Option<Uuid>,
    subject: Uuid,
    project: Uuid,
    scope: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT t.id FROM api_tokens t JOIN service_accounts sa ON sa.id=t.service_account_id WHERE t.id=$1 AND sa.id=$2 AND t.project_id=$3 AND t.principal_type='service_account' AND sa.enabled AND t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at>clock_timestamp()) AND $4=ANY(t.scopes) FOR SHARE OF t,sa")
        .bind(token)
        .bind(subject)
        .bind(project)
        .bind(scope)
        .fetch_optional(conn)
        .await
}

pub async fn matching_repository_on(
    conn: &mut PgConnection,
    project: Uuid,
    repository: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT repository_id FROM projects WHERE id=$1 AND repository_id=$2 FOR SHARE")
        .bind(project)
        .bind(repository)
        .fetch_optional(conn)
        .await
}

pub async fn embedded_lease_matches(
    conn: &mut PgConnection,
    project: Uuid,
    job: Uuid,
    request: &WorkspaceOperationRequest,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM job_leases l JOIN execution_attempts a ON a.id=l.attempt_id AND a.job_id=l.job_id JOIN jobs j ON j.id=a.job_id JOIN stages s ON s.id=j.stage_id JOIN pipelines p ON p.id=s.pipeline_id WHERE l.id=$1 AND a.id=$2 AND l.generation=$3 AND j.id=$4 AND p.project_id=$5 AND p.commit_sha=$6 AND l.runner_id IS NULL AND l.runner_name='embedded' AND l.lease_status='active' AND l.lease_expires_at>clock_timestamp() AND l.cancel_requested_at IS NULL AND a.status='running' AND j.status='running' AND l.generation=(SELECT max(generation) FROM job_leases WHERE job_id=j.id))")
        .bind(request.lease_id)
        .bind(request.attempt_id)
        .bind(request.workspace_generation)
        .bind(job)
        .bind(project)
        .bind(&request.source_commit)
        .fetch_one(conn)
        .await
}

pub async fn acknowledge_embedded_preparation(
    conn: &mut PgConnection,
    lease: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE job_leases SET acknowledged_at=COALESCE(acknowledged_at,clock_timestamp()) WHERE id=$1 AND runner_id IS NULL")
        .bind(lease)
        .execute(conn)
        .await?;
    Ok(())
}

pub mod credentials;

#[derive(sqlx::FromRow)]
pub struct TaskPipelineJournal {
    pub pipeline_id: Uuid,
    pub project_id: Uuid,
    pub service_account_id: Option<Uuid>,
    pub api_token_id: Option<Uuid>,
    pub delegated_credential: Option<sqlx::types::Json<serde_json::Value>>,
    pub preparation_job_id: Uuid,
    pub intent: sqlx::types::Json<TaskWorkspaceIntent>,
    pub preparation_request: Option<sqlx::types::Json<WorkspaceOperationRequest>>,
}

pub async fn find_task_pipeline(
    conn: &mut PgConnection,
    pipeline: Uuid,
    lock: bool,
) -> Result<Option<TaskPipelineJournal>, sqlx::Error> {
    let mut sql = "SELECT pipeline_id,project_id,service_account_id,api_token_id,delegated_credential,preparation_job_id,intent,preparation_request FROM task_pipeline_intents WHERE pipeline_id=$1".to_string();
    if lock {
        sql.push_str(" FOR UPDATE");
    }
    sqlx::query_as(&sql)
        .bind(pipeline)
        .fetch_optional(conn)
        .await
}

pub async fn append_task_pipeline(
    conn: &mut PgConnection,
    pipeline: Uuid,
    project: Uuid,
    subject: Uuid,
    token: Uuid,
    job: Uuid,
    intent: &TaskWorkspaceIntent,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO task_pipeline_intents(pipeline_id,project_id,service_account_id,api_token_id,preparation_job_id,operation_key,intent) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(pipeline).bind(project).bind(subject).bind(token).bind(job)
        .bind(&intent.operation_key).bind(sqlx::types::Json(intent)).execute(conn).await?;
    Ok(())
}

pub async fn append_delegated_task_pipeline(
    conn: &mut PgConnection,
    pipeline: Uuid,
    project: Uuid,
    credential: &serde_json::Value,
    job: Uuid,
    intent: &TaskWorkspaceIntent,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO task_pipeline_intents(pipeline_id,project_id,delegated_credential,preparation_job_id,operation_key,intent) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(pipeline).bind(project).bind(sqlx::types::Json(credential)).bind(job)
        .bind(&intent.operation_key).bind(sqlx::types::Json(intent)).execute(conn).await?;
    Ok(())
}

/// One-way custody before Git IO; an uncertain attempt is never reset.
pub async fn claim_task_preparation(
    conn: &mut PgConnection,
    pipeline: Uuid,
    request: &WorkspaceOperationRequest,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("UPDATE task_pipeline_intents SET preparation_request=$2 WHERE pipeline_id=$1 AND preparation_request IS NULL")
        .bind(pipeline).bind(sqlx::types::Json(request)).execute(conn).await?.rows_affected() == 1)
}

pub async fn task_attempt_submitted(
    conn: &mut PgConnection,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM task_pipeline_intents WHERE pipeline_id=$1 AND $2=ANY(submitted_attempts))")
        .bind(pipeline).bind(attempt).fetch_one(conn).await
}

pub async fn claim_task_submission(
    conn: &mut PgConnection,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("UPDATE task_pipeline_intents SET submitted_attempts=array_append(submitted_attempts,$2) WHERE pipeline_id=$1 AND NOT($2=ANY(submitted_attempts))")
        .bind(pipeline).bind(attempt).execute(conn).await?.rows_affected()==1)
}

pub async fn find_receipt(
    conn: &mut PgConnection,
    project: Uuid,
    subject: Uuid,
    key: &str,
) -> Result<Option<WorkspaceOperationReceipt>, sqlx::Error> {
    sqlx::query_scalar::<_, sqlx::types::Json<WorkspaceOperationReceipt>>(
        "SELECT receipt FROM sdlc_workspace_operations WHERE project_id=$1 AND service_account_id=$2 AND operation_key=$3")
        .bind(project).bind(subject).bind(key).fetch_optional(conn).await.map(|r| r.map(|r| r.0))
}

pub async fn append_receipt(
    conn: &mut PgConnection,
    subject: Uuid,
    receipt: &WorkspaceOperationReceipt,
) -> Result<(), sqlx::Error> {
    append_owned_receipt(conn, Some(subject), None, None, receipt).await
}

pub async fn find_delegated_receipt(
    conn: &mut PgConnection,
    project: Uuid,
    subject: Uuid,
    context_hash: &str,
    key: &str,
) -> Result<Option<WorkspaceOperationReceipt>, sqlx::Error> {
    sqlx::query_scalar::<_, sqlx::types::Json<WorkspaceOperationReceipt>>(
        "SELECT receipt FROM sdlc_workspace_operations WHERE project_id=$1 AND delegated_subject=$2 AND delegated_context_hash=$3 AND operation_key=$4 AND service_account_id IS NULL")
        .bind(project).bind(subject).bind(context_hash).bind(key).fetch_optional(conn).await.map(|r| r.map(|r| r.0))
}

pub async fn append_delegated_receipt(
    conn: &mut PgConnection,
    subject: Uuid,
    context_hash: &str,
    receipt: &WorkspaceOperationReceipt,
) -> Result<(), sqlx::Error> {
    append_owned_receipt(conn, None, Some(subject), Some(context_hash), receipt).await
}

async fn append_owned_receipt(
    conn: &mut PgConnection,
    subject: Option<Uuid>,
    delegated_subject: Option<Uuid>,
    delegated_context_hash: Option<&str>,
    receipt: &WorkspaceOperationReceipt,
) -> Result<(), sqlx::Error> {
    let r = &receipt.request;
    let b = &r.binding;
    sqlx::query("INSERT INTO sdlc_workspace_operations (id,project_id,service_account_id,operation_key,request_hash,task_id,root_task_id,assignment_id,execution_id,fencing_token,lease_id,attempt_id,workspace_generation,repository_id,source_commit,receipt,recorded_at,delegated_subject,delegated_context_hash) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)")
        .bind(receipt.operation_id).bind(receipt.project_id).bind(subject).bind(&r.operation_key)
        .bind(&receipt.request_hash).bind(b.task_id).bind(b.root_task_id).bind(b.assignment_id)
        .bind(b.execution_id).bind(b.fencing_token).bind(r.lease_id).bind(r.attempt_id)
        .bind(r.workspace_generation).bind(r.repository_id).bind(&r.source_commit)
        .bind(sqlx::types::Json(receipt)).bind(receipt.recorded_at)
        .bind(delegated_subject).bind(delegated_context_hash).execute(conn).await?;
    Ok(())
}

pub struct LeaseObservation {
    pub attempt_id: Uuid,
    pub generation: i64,
    pub current_generation: i64,
    pub status: String,
    pub expires_at: DateTime<Utc>,
    pub expired: bool,
    pub acknowledged: bool,
    pub completion_received: bool,
    pub source_commit: Option<String>,
}

pub async fn lease_observation(
    conn: &mut PgConnection,
    project: Uuid,
    lease: Uuid,
    lock: bool,
) -> Result<Option<LeaseObservation>, sqlx::Error> {
    let mut query = "SELECT l.attempt_id,l.generation,l.lease_status,l.lease_expires_at,
        l.lease_expires_at <= clock_timestamp() AS expired,l.acknowledged_at IS NOT NULL AS acknowledged,
        l.completion_received_at IS NOT NULL AS completion_received,p.commit_sha,
        (SELECT max(generation) FROM job_leases WHERE job_id=l.job_id) AS current_generation
        FROM job_leases l JOIN execution_attempts a ON a.id=l.attempt_id AND a.job_id=l.job_id
        JOIN jobs j ON j.id=l.job_id JOIN stages s ON s.id=j.stage_id
        JOIN pipelines p ON p.id=s.pipeline_id WHERE p.project_id=$1 AND l.id=$2".to_string();
    if lock {
        query.push_str(" FOR UPDATE OF l,j FOR SHARE OF a,s,p");
    }
    sqlx::query(&query)
        .bind(project)
        .bind(lease)
        .fetch_optional(conn)
        .await?
        .map(|r| {
            Ok(LeaseObservation {
                attempt_id: r.try_get("attempt_id")?,
                generation: r.try_get("generation")?,
                current_generation: r.try_get("current_generation")?,
                status: r.try_get("lease_status")?,
                expires_at: r.try_get("lease_expires_at")?,
                expired: r.try_get("expired")?,
                acknowledged: r.try_get("acknowledged")?,
                completion_received: r.try_get("completion_received")?,
                source_commit: r.try_get("commit_sha")?,
            })
        })
        .transpose()
}

#[derive(sqlx::FromRow)]
pub struct CandidatePipelineObservation {
    pub pipeline_id: Uuid,
    pub repository_name: String,
    pub status: String,
    pub finished_at: Option<DateTime<Utc>>,
    pub commit_sha: Option<String>,
    pub config_source: Option<String>,
    pub resolved_commit_sha: Option<String>,
    pub config_sha256: Option<String>,
    pub plan_sha256: Option<String>,
    pub raw_config: Option<String>,
    pub plan: Option<serde_json::Value>,
}

pub async fn candidate_pipeline(
    conn: &mut PgConnection,
    receipt: &WorkspaceOperationReceipt,
) -> Result<Option<CandidatePipelineObservation>, sqlx::Error> {
    sqlx::query_as("SELECT p.id AS pipeline_id,r.name AS repository_name,p.status,p.finished_at,p.commit_sha,pp.config_source,pp.resolved_commit_sha,pp.config_sha256,pp.plan_sha256,pp.raw_config,pp.plan
        FROM job_leases l JOIN jobs j ON j.id=l.job_id JOIN stages s ON s.id=j.stage_id
        JOIN pipelines p ON p.id=s.pipeline_id JOIN repositories r ON r.id=$3
        LEFT JOIN pipeline_plans pp ON pp.pipeline_id=p.id WHERE l.id=$1 AND p.project_id=$2")
        .bind(receipt.request.lease_id).bind(receipt.project_id).bind(receipt.request.repository_id)
        .fetch_optional(conn).await
}

#[derive(sqlx::FromRow)]
pub struct CandidateJobObservation {
    pub job_id: Uuid,
    pub attempt_id: Option<Uuid>,
    pub terminal_acknowledged: bool,
    pub artifacts_complete: bool,
}

#[derive(sqlx::FromRow)]
struct CandidateJobArtifactRow {
    job_id: Uuid,
    attempt_id: Option<Uuid>,
    terminal_acknowledged: bool,
    declared_artifacts: Vec<String>,
    observed_artifacts: Vec<String>,
    artifacts_retained: bool,
}

pub async fn candidate_jobs(
    conn: &mut PgConnection,
    pipeline: Uuid,
) -> Result<Vec<CandidateJobObservation>, sqlx::Error> {
    let rows: Vec<CandidateJobArtifactRow> = sqlx::query_as("SELECT j.id AS job_id,a.id AS attempt_id,
        COALESCE(j.status='success' AND s.status='success' AND j.finished_at IS NOT NULL
          AND a.status='success' AND a.finished_at IS NOT NULL AND l.lease_status='completed'
          AND l.terminal_status='success' AND l.completed_at IS NOT NULL
          AND l.acknowledged_at IS NOT NULL AND l.completion_received_at IS NOT NULL,false) AS terminal_acknowledged,
        j.artifact_paths AS declared_artifacts,
        ARRAY(SELECT ar.name FROM artifacts ar WHERE ar.job_id=j.id AND ar.attempt_id=a.id ORDER BY ar.id LIMIT 33) AS observed_artifacts,
        NOT EXISTS(SELECT 1 FROM artifacts ar WHERE ar.job_id=j.id AND ar.attempt_id=a.id
          AND NOT COALESCE(ar.sha256 IS NOT NULL AND ar.purged_at IS NULL
            AND ar.expires_at>clock_timestamp() AND ar.size_bytes>0,false)) AS artifacts_retained
        FROM jobs j JOIN stages s ON s.id=j.stage_id
        LEFT JOIN LATERAL (SELECT id,status,finished_at FROM execution_attempts WHERE job_id=j.id ORDER BY attempt_no DESC LIMIT 1) a ON true
        LEFT JOIN LATERAL (SELECT attempt_id,lease_status,terminal_status,completed_at,acknowledged_at,completion_received_at
          FROM job_leases WHERE job_id=j.id ORDER BY generation DESC LIMIT 1) l ON l.attempt_id=a.id
        WHERE s.pipeline_id=$1 ORDER BY j.id LIMIT 1001")
        .bind(pipeline).fetch_all(conn).await?;
    Ok(rows
        .into_iter()
        .map(|row| CandidateJobObservation {
            job_id: row.job_id,
            attempt_id: row.attempt_id,
            terminal_acknowledged: row.terminal_acknowledged,
            artifacts_complete: row.artifacts_retained
                && row.observed_artifacts.len() <= 32
                && cicd_domain::artifact_names::declared_artifacts_complete(
                    &row.declared_artifacts,
                    &row.observed_artifacts,
                ),
        })
        .collect())
}

#[cfg(test)]
#[path = "sdlc_workspace_artifact_tests.rs"]
mod artifact_tests;

#[derive(sqlx::FromRow)]
pub struct CandidateArtifactObservation {
    pub artifact_id: Uuid,
    pub job_id: Uuid,
    pub attempt_id: Option<Uuid>,
    pub sha256: Option<String>,
    pub size_bytes: i64,
    pub storage_path: String,
    pub retained: bool,
}

pub async fn candidate_artifacts(
    conn: &mut PgConnection,
    pipeline: Uuid,
) -> Result<Vec<CandidateArtifactObservation>, sqlx::Error> {
    sqlx::query_as("SELECT ar.id AS artifact_id,ar.job_id,ar.attempt_id,ar.sha256,ar.size_bytes,ar.storage_path,
        ar.purged_at IS NULL AND ar.expires_at>clock_timestamp() AS retained
        FROM artifacts ar JOIN jobs j ON j.id=ar.job_id JOIN stages s ON s.id=j.stage_id
        WHERE s.pipeline_id=$1 AND ar.attempt_id=(SELECT id FROM execution_attempts WHERE job_id=j.id ORDER BY attempt_no DESC LIMIT 1)
        ORDER BY ar.id LIMIT 33")
        .bind(pipeline).fetch_all(conn).await
}
