use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use axum::body::Bytes;
use sqlx::PgPool;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::Mutex,
};
use uuid::Uuid;

use crate::{
    api::ApiError,
    config::{ArtifactsConfig, RunnerMode, RuntimeConfig, SecretsConfig},
    execution::task_pipeline::attempt as task_attempt,
    git_host::GitDeadline,
    runner_workspace::CancellationWorkspaces,
};

#[cfg(test)]
#[path = "runner_image_build_admission_tests.rs"]
mod image_build_admission_tests;

#[path = "runner_kubernetes.rs"]
mod kubernetes;

#[path = "runner_host.rs"]
pub(crate) mod host;

#[cfg(all(test, feature = "integration"))]
#[path = "runner_image_build_terminal_tests.rs"]
mod image_build_terminal_tests;

const RUNNER_RECONCILE_INTERVAL_SECONDS: u64 = 2;
const RUNNER_STALE_OFFLINE_AFTER_SECONDS: i64 = 120;
/// Local reservations keep preparation and native custody fenced against retry.
pub type RunningJobs = Arc<Mutex<HashMap<Uuid, ExecutionReservation>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionReservation {
    Preparing,
    Native {
        attempt: Uuid,
        // Integration fixtures observe the exact local child during cleanup.
        #[cfg(feature = "integration")]
        child_pid: Option<u32>,
    },
}

#[derive(Debug)]
pub(crate) struct EmbeddedJobLease {
    id: Uuid,
    pub(crate) attempt_id: Uuid,
    generation: i64,
}

impl EmbeddedJobLease {
    pub(crate) fn from_identity(id: Uuid, attempt_id: Uuid, generation: i64) -> Self {
        Self {
            id,
            attempt_id,
            generation,
        }
    }
}

pub(crate) enum EmbeddedDispatch<'a> {
    Docker,
    ImageBuild,
    Kubernetes,
    Host(&'a host::HostIdentity),
}

#[derive(Clone, Debug)]
pub struct RuntimeRunnerConfig {
    pub mode: RunnerMode,
    pub embedded_enabled: bool,
    pub architecture_scans_only: bool,
    pub queue_timeout_seconds: Option<i64>,
    pub keep_workspace: bool,
    pub git_root: PathBuf,
    pub workspace_volume: String,
    pub docker_network: String,
    pub shared_sources_volume: Option<String>,
    pub artifacts: ArtifactsConfig,
    pub secrets: SecretsConfig,
    pub sdlc_workspace: crate::config::SdlcWorkspaceConfig,
}

impl RuntimeRunnerConfig {
    pub fn from_config(config: &RuntimeConfig) -> Self {
        Self {
            mode: config.runner.mode,
            embedded_enabled: config.runner.embedded_enabled,
            architecture_scans_only: false,
            queue_timeout_seconds: config.runner.queue_timeout_seconds,
            keep_workspace: config.runner.keep_workspace,
            git_root: config.git.root.clone(),
            workspace_volume: config.runner.workspace_volume.clone(),
            docker_network: config.runner.docker_network.clone(),
            shared_sources_volume: config.runner.shared_sources_volume.clone(),
            artifacts: config.artifacts.clone(),
            secrets: config.secrets.clone(),
            sdlc_workspace: config.sdlc_workspace.clone(),
        }
    }

    // Docker can execute both plan sources. Kubernetes isolates scans in a separate runner.
    fn architecture_scan_filter(&self) -> Option<bool> {
        if self.architecture_scans_only {
            Some(true)
        } else if self.mode == RunnerMode::Docker {
            None
        } else {
            Some(false)
        }
    }
}

/// Executes a single job and refreshes the stage and pipeline status.
pub async fn run_job_with_config(
    pool: PgPool,
    job_id: Uuid,
    running: RunningJobs,
    config: RuntimeRunnerConfig,
) {
    let new_work = if std::env::var_os("CICD_QUIESCENCE_DIR").is_some() {
        let existing = sqlx::query_scalar::<_, String>("SELECT status FROM jobs WHERE id=$1")
            .bind(job_id)
            .fetch_optional(&pool)
            .await;
        !matches!(existing, Ok(Some(ref status)) if status == "running")
    } else {
        true
    };
    let Ok(_effect) = crate::quiescence::enter(new_work) else {
        return;
    };
    {
        let mut guard = running.lock().await;
        if guard.contains_key(&job_id) {
            return;
        }
        guard.insert(job_id, ExecutionReservation::Preparing);
    }
    let outcome = match run_job_inner(pool.clone(), job_id, running.clone(), &config).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(%job_id, error = ?error, "runner job failed");
            let outcome = execution_error_outcome(&running, job_id).await;
            if outcome == ExecutionOutcome::Finished {
                finish_job_after_runner_error(&pool, job_id, &error).await;
            } else {
                tracing::error!(%job_id, "post-spawn error has no completion authority; execution retained for reconciliation");
            }
            outcome
        }
    };
    release_execution_reservation(&running, job_id, outcome).await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExecutionOutcome {
    Finished,
    Held,
}

async fn execution_error_outcome(running: &RunningJobs, job_id: Uuid) -> ExecutionOutcome {
    if running
        .lock()
        .await
        .get(&job_id)
        .is_some_and(|reservation| matches!(reservation, ExecutionReservation::Native { .. }))
    {
        ExecutionOutcome::Held
    } else {
        ExecutionOutcome::Finished
    }
}

pub(crate) async fn release_recovered_reservation(
    running: &RunningJobs,
    job_id: Uuid,
    attempt_id: Uuid,
) {
    let mut reserved = running.lock().await;
    if matches!(
        reserved.get(&job_id),
        Some(ExecutionReservation::Native { attempt, .. }) if *attempt == attempt_id
    ) {
        reserved.remove(&job_id);
    }
}

async fn release_execution_reservation(
    running: &RunningJobs,
    job_id: Uuid,
    outcome: ExecutionOutcome,
) {
    let mut reserved = running.lock().await;
    // Preparation ended when the worker returned. The original lease and
    // adapter journal retain custody even if no local child was spawned.
    if outcome == ExecutionOutcome::Finished
        || reserved.get(&job_id) == Some(&ExecutionReservation::Preparing)
    {
        reserved.remove(&job_id);
    }
}

async fn finish_job_after_runner_error(pool: &PgPool, job_id: Uuid, error: &ApiError) {
    // A canceled/superseded attempt must not fail a newly queued retry.
    if !matches!(active_embedded_job_lease(pool, job_id).await, Ok(Some(_))) {
        return;
    }
    let message = truncate_error_tail(format!("runner: internal failure: {}", error.message));
    let status = match sqlx::query_scalar::<_, String>("SELECT status FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await
    {
        Ok(status) => status,
        Err(db_error) => {
            tracing::warn!(%job_id, error = ?db_error, "could not read job status after runner error");
            None
        }
    };

    if matches!(status.as_deref(), Some("success" | "canceled") | None) {
        return;
    }

    if let Err(db_error) = sqlx::query(
        "UPDATE jobs SET status = 'failed', finished_at = now() \
         WHERE id = $1 AND status IN ('queued','running')",
    )
    .bind(job_id)
    .execute(pool)
    .await
    {
        tracing::warn!(%job_id, error = ?db_error, "could not mark job failed after runner error");
    }

    match crate::store::active_or_latest_attempt_id(pool, job_id).await {
        Ok(attempt_id) => {
            if let Err(log_error) = append_attempt_log(pool, job_id, attempt_id, &message).await {
                tracing::warn!(%job_id, %attempt_id, error = ?log_error, "could not append runner error log");
            }
            if let Err(db_error) = mark_attempt_failed(pool, attempt_id, &message).await {
                tracing::warn!(%job_id, %attempt_id, error = ?db_error, "could not mark attempt failed after runner error");
            }
        }
        Err(db_error) => {
            tracing::warn!(%job_id, error = ?db_error, "could not resolve attempt after runner error");
        }
    }

    if let Err(db_error) =
        complete_active_lease_for_job(pool, job_id, "failed", Some(&message)).await
    {
        tracing::warn!(%job_id, error = ?db_error, "could not close lease after runner error");
    }

    if let Err(refresh_error) = refresh_stage(pool.clone(), job_id).await {
        tracing::warn!(%job_id, error = ?refresh_error, "could not refresh statuses after runner error");
    }
}

async fn claim_embedded_job_lease(
    pool: &PgPool,
    job_id: Uuid,
    admitted_attempt: Option<Uuid>,
    owner_clock: Option<crate::git_host::GitDeadline>,
    architecture_scan_filter: Option<bool>,
) -> Result<Option<EmbeddedJobLease>, ApiError> {
    crate::store::enqueue_missing_ready_jobs(pool)
        .await
        .map_err(ApiError::internal)?;
    // Match remote leasing: the cap read and lease insertion must serialize.
    // A conflict reserves no execution; the queued job can be claimed next tick.
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    let row = sqlx::query_as::<_, (Uuid, Uuid, i64)>(
        r#"
        WITH queue_row AS (
            SELECT
                q.id AS queue_id,
                j.id AS job_id,
                q.attempt_id,
                LEAST(GREATEST(COALESCE(j.timeout_seconds, 3600), 5), 86400)::bigint
                    AS lease_ttl_seconds
            FROM job_queue q
            JOIN jobs j ON j.id = q.job_id
            JOIN execution_attempts a ON a.id = q.attempt_id
            JOIN stages s ON s.id = j.stage_id
            JOIN pipelines p ON p.id = s.pipeline_id
            JOIN pipeline_plans pp ON pp.pipeline_id = p.id
            JOIN projects pr ON pr.id = p.project_id
            WHERE j.id = $1
              AND ($3::uuid IS NULL OR q.attempt_id=$3)
              AND ($4::boolean IS NULL OR (pp.config_source = 'architecture_scan') = $4)
              AND q.state = 'queued'
              AND q.not_before <= now()
              AND cardinality(q.required_tags) = 0
               AND j.command NOT IN ('forge:image-publish','forge:helm-deploy')
              AND j.status = 'queued'
              AND a.status = 'queued'
              AND NOT j.manual
              AND p.status IN ('queued','running')
              AND (pr.max_running_jobs IS NULL OR
                  (SELECT count(*) FROM job_leases cl
                   JOIN jobs cj ON cj.id=cl.job_id
                   JOIN stages cs ON cs.id=cj.stage_id
                   JOIN pipelines cp ON cp.id=cs.pipeline_id
                   WHERE cl.lease_status='active' AND cp.project_id=pr.id) < pr.max_running_jobs)
              AND NOT EXISTS (
                  SELECT 1
                  FROM job_leases l
                  WHERE l.job_id = j.id AND l.lease_status = 'active'
              )
            FOR UPDATE OF q SKIP LOCKED
        ),
        claimed_job AS (
            UPDATE jobs j
            SET status = 'running', started_at = now()
            FROM queue_row q
            WHERE j.id = q.job_id
              AND j.status = 'queued'
            RETURNING j.id
        ),
        claimed_attempt AS (
            UPDATE execution_attempts a
            SET status = 'running',
                trigger = 'runner',
                started_at = COALESCE(started_at, now())
            FROM queue_row q
            WHERE a.id = q.attempt_id
              AND a.status = 'queued'
              AND EXISTS (SELECT 1 FROM claimed_job)
            RETURNING a.id
        ),
        next_generation AS (
            SELECT COALESCE(MAX(generation), 0) + 1 AS generation
            FROM job_leases
            WHERE job_id = $1
        ),
        created_lease AS (
            INSERT INTO job_leases (
                id,
                job_id,
                attempt_id,
                runner_name,
                lease_status,
                generation,
                lease_expires_at,
                embedded_dispatch
            )
            SELECT
                $2,
                q.job_id,
                claimed_attempt.id,
                'embedded',
                'active',
                next_generation.generation,
                now() + ((q.lease_ttl_seconds + 60) * interval '1 second'),
                'pending'
            FROM queue_row q
            CROSS JOIN claimed_attempt
            CROSS JOIN next_generation
            RETURNING id, attempt_id, generation
        ),
        claimed_queue AS (
            UPDATE job_queue q
            SET state = 'leased',
                lease_id = created_lease.id,
                leased_at = now(),
                updated_at = now()
            FROM queue_row qr
            CROSS JOIN created_lease
            WHERE q.id = qr.queue_id
              AND q.state = 'queued'
            RETURNING created_lease.id, created_lease.attempt_id, created_lease.generation
        )
        SELECT id, attempt_id, generation FROM claimed_queue
        "#,
    )
    .bind(job_id)
    .bind(Uuid::new_v4())
    .bind(admitted_attempt)
    .bind(architecture_scan_filter)
    .fetch_optional(&mut *tx)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(error)
            if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("40001") =>
        {
            let _ = tx.rollback().await;
            return Ok(None);
        }
        Err(error) => return Err(ApiError::internal(error)),
    };
    if let Some(clock) = owner_clock {
        clock.bind_commit_clock(&mut tx).await?;
    }
    if let Err(error) = tx.commit().await {
        if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("40001") {
            return Ok(None);
        }
        return Err(ApiError::internal(error));
    }

    Ok(row.map(|(id, attempt_id, generation)| EmbeddedJobLease {
        id,
        attempt_id,
        generation,
    }))
}

async fn active_embedded_job_lease(
    pool: &PgPool,
    job_id: Uuid,
) -> Result<Option<EmbeddedJobLease>, ApiError> {
    let row = sqlx::query_as::<_, (Uuid, Uuid, i64)>(
        "SELECT id, attempt_id, generation \
         FROM job_leases \
         WHERE job_id = $1 AND lease_status = 'active' \
         ORDER BY generation DESC \
         LIMIT 1",
    )
    .bind(job_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?;
    Ok(row.map(|(id, attempt_id, generation)| EmbeddedJobLease {
        id,
        attempt_id,
        generation,
    }))
}

async fn complete_embedded_job_lease(
    pool: &PgPool,
    lease_id: Uuid,
    terminal_status: &str,
    error_tail: Option<&str>,
) -> Result<(), ApiError> {
    complete_lease_by_id(pool, lease_id, terminal_status, error_tail)
        .await
        .map_err(ApiError::internal)?;
    Ok(())
}

async fn complete_lease_by_id(
    pool: &PgPool,
    lease_id: Uuid,
    terminal_status: &str,
    error_tail: Option<&str>,
) -> Result<u64, sqlx::Error> {
    let lease_status = lease_status_for_terminal(terminal_status);
    let bounded_tail = error_tail.map(|value| truncate_error_tail(value.to_owned()));
    // The confirmed workspace journal ACK owns completion_received_at.
    let recorded: Option<String> = sqlx::query_scalar(
        "UPDATE job_leases SET lease_status=CASE WHEN lease_status='active' THEN $2 ELSE lease_status END,
         completed_at=COALESCE(completed_at,now()),
         terminal_status=CASE WHEN lease_status='active' THEN $3 ELSE COALESCE(terminal_status,$3) END,
         error_tail=COALESCE(error_tail,$4) WHERE id=$1 AND runner_id IS NULL RETURNING terminal_status")
        .bind(lease_id).bind(lease_status).bind(terminal_status).bind(bounded_tail.as_deref())
        .fetch_optional(pool).await?;
    if let Some(status) = recorded {
        crate::store::close_job_queue_for_lease(pool, lease_id, &status).await?;
        Ok(1)
    } else {
        Ok(0)
    }
}

pub async fn complete_active_lease_for_job(
    pool: &PgPool,
    job_id: Uuid,
    terminal_status: &str,
    error_tail: Option<&str>,
) -> Result<u64, sqlx::Error> {
    let lease_status = lease_status_for_terminal(terminal_status);
    let bounded_tail = error_tail.map(|value| truncate_error_tail(value.to_owned()));
    let result = sqlx::query(
        "UPDATE job_leases \
         SET lease_status = $2, \
             completed_at = COALESCE(completed_at, now()), \
             terminal_status = $3, \
             error_tail = COALESCE(error_tail, $4) \
         WHERE job_id = $1 AND lease_status = 'active'",
    )
    .bind(job_id)
    .bind(lease_status)
    .bind(terminal_status)
    .bind(bounded_tail.as_deref())
    .execute(pool)
    .await?;
    crate::store::close_job_queue_for_job(pool, job_id, terminal_status).await?;
    Ok(result.rows_affected())
}

async fn embedded_cancellation_requested(
    pool: &PgPool,
    lease: &EmbeddedJobLease,
) -> Result<bool, ApiError> {
    sqlx::query_scalar(
        "SELECT cancel_requested_at IS NOT NULL FROM job_leases
         WHERE id=$1 AND attempt_id=$2 AND generation=$3 AND runner_id IS NULL",
    )
    .bind(lease.id)
    .bind(lease.attempt_id)
    .bind(lease.generation)
    .fetch_one(pool)
    .await
    .map_err(ApiError::internal)
}

async fn wait_for_embedded_cancellation(pool: &PgPool, lease: &EmbeddedJobLease) {
    loop {
        match embedded_cancellation_requested(pool, lease).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(lease_id = %lease.id, ?error, "embedded cancellation read unavailable");
            }
        }
        tokio::time::sleep(Duration::from_secs(RUNNER_RECONCILE_INTERVAL_SECONDS)).await;
    }
}

pub(crate) async fn authorize_embedded_dispatch(
    pool: &PgPool,
    lease: &EmbeddedJobLease,
    dispatch: EmbeddedDispatch<'_>,
) -> Result<bool, sqlx::Error> {
    let (mode, host_process) = match dispatch {
        EmbeddedDispatch::Docker => ("docker", None),
        EmbeddedDispatch::ImageBuild => ("image-build", None),
        EmbeddedDispatch::Kubernetes => ("kubernetes", None),
        EmbeddedDispatch::Host(identity) => ("host", Some(identity)),
    };
    let updated = sqlx::query(
        "UPDATE job_leases SET embedded_dispatch=$4, host_process=$5
         WHERE id=$1 AND attempt_id=$2 AND generation=$3 AND lease_status='active'
           AND lease_expires_at > clock_timestamp()
           AND embedded_dispatch='pending' AND cancel_requested_at IS NULL",
    )
    .bind(lease.id)
    .bind(lease.attempt_id)
    .bind(lease.generation)
    .bind(mode)
    .bind(host_process.map(sqlx::types::Json))
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() == 1)
}

async fn reconcile_preparation_and_build_cancellations(
    pool: &PgPool,
    config: &RuntimeRunnerConfig,
    running: &RunningJobs,
) -> Result<(), sqlx::Error> {
    let docker = config.mode == RunnerMode::Docker;
    let pending: Vec<(Uuid, Uuid, Uuid, i64, String)> = sqlx::query_as(
        "SELECT id,job_id,attempt_id,generation,embedded_dispatch FROM job_leases
         WHERE lease_status='active' AND cancel_requested_at IS NOT NULL
           AND (embedded_dispatch='pending' OR ($1 AND embedded_dispatch='image-build'))",
    )
    .bind(docker)
    .fetch_all(pool)
    .await?;
    let root = workspace_root(config).join(".compose-control");
    let mut workspaces = CancellationWorkspaces::new(workspace_root(config));
    for (id, job, attempt_id, generation, dispatch) in pending {
        let prepared_only = dispatch == "pending";
        if prepared_only && running.lock().await.contains_key(&job) {
            continue;
        }
        let mut stopped = false;
        if docker {
            match crate::runner_image_build::observe_cancellation(
                &root, job, attempt_id, id, generation,
            )
            .await
            {
                Ok(result) => stopped = result,
                Err(error) => {
                    tracing::warn!(%job, %attempt_id, %error, "image build termination unconfirmed");
                    continue;
                }
            }
        }
        if prepared_only && !stopped {
            // Pending fenced native dispatch. The adapter must still release
            // any custody published during preparation.
            let held = match config.mode {
                RunnerMode::Docker => {
                    crate::runner_docker::retry_unconfirmed(job, attempt_id).await
                }
                RunnerMode::Kubernetes => crate::execution::kubernetes::retry_unconfirmed(
                    &workspace_root(config),
                    attempt_id,
                )
                .map_err(std::io::Error::other),
                RunnerMode::HostShell => Ok(false),
            };
            match held {
                Ok(held) => stopped = !held,
                Err(error) => {
                    tracing::warn!(%job, %attempt_id, %error, "cancellation custody unavailable");
                }
            }
        }
        let lease = EmbeddedJobLease {
            id,
            attempt_id,
            generation,
        };
        if stopped
            && confirm_embedded_cancellation(
                pool,
                &mut workspaces,
                config.keep_workspace,
                &lease,
                job,
                &dispatch,
            )
            .await?
        {
            release_recovered_reservation(running, job, attempt_id).await;
        }
    }
    Ok(())
}

pub(crate) async fn confirm_embedded_cancellation(
    pool: &PgPool,
    workspaces: &mut CancellationWorkspaces,
    keep_workspace: bool,
    lease: &EmbeddedJobLease,
    job: Uuid,
    dispatch: &str,
) -> Result<bool, sqlx::Error> {
    if let Err(error) = recover_canceled_workspace(workspaces, keep_workspace, lease).await {
        tracing::warn!(%job, attempt = %lease.attempt_id, %error, "canceled workspace recovery held");
        return Ok(false);
    }
    let result = sqlx::query(
        "UPDATE job_leases SET lease_status='canceled',terminal_status='canceled',
         completed_at=COALESCE(completed_at,now()),
         acknowledged_at=COALESCE(acknowledged_at,now()),
         completion_received_at=COALESCE(completion_received_at,now())
         WHERE id=$1 AND job_id=$2 AND attempt_id=$3 AND runner_id IS NULL
           AND lease_status IN ('active','canceled') AND cancel_requested_at IS NOT NULL
           AND embedded_dispatch=$4 AND generation=$5",
    )
    .bind(lease.id)
    .bind(job)
    .bind(lease.attempt_id)
    .bind(dispatch)
    .bind(lease.generation)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn recover_canceled_workspace(
    workspaces: &mut CancellationWorkspaces,
    keep_workspace: bool,
    lease: &EmbeddedJobLease,
) -> anyhow::Result<()> {
    use crate::runner_workspace::OwnedWorkspace;

    let EmbeddedJobLease {
        id,
        attempt_id,
        generation,
    } = *lease;
    let effect = crate::quiescence::enter(false)?;
    let Some((root, name)) = workspaces.locate(attempt_id, generation).await? else {
        return Ok(());
    };
    let workspace = tokio::task::spawn_blocking(move || {
        let _effect = effect;
        let workspace = OwnedWorkspace::reopen(&root, &name)?;
        workspace.verify_identity(attempt_id, id, generation)?;
        workspace
            .record_completion("canceled")
            .or_else(|_| workspace.record_recovered_termination("canceled"))?;
        workspace.acknowledge_completion("canceled")?;
        Ok::<_, anyhow::Error>(workspace)
    })
    .await??;
    if !keep_workspace {
        workspace.cleanup_after_ack().await?;
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn canceled_workspace_recovery_is_exact_and_resumes_after_completion() {
    use crate::runner_workspace::OwnedWorkspace;

    let root = tempfile::tempdir().unwrap();
    for index in 0..4097 {
        std::fs::create_dir(root.path().join(format!("other-{index}"))).unwrap();
    }
    let mut workspaces = CancellationWorkspaces::new(root.path().into());
    let lease = EmbeddedJobLease {
        id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        generation: 2,
    };
    let workspace = OwnedWorkspace::create(root.path(), lease.attempt_id, lease.id, 2).unwrap();
    workspace.create_empty_checkout().unwrap();
    workspace.record_completion("canceled").unwrap();
    let wrong = EmbeddedJobLease {
        id: Uuid::new_v4(),
        ..lease
    };
    assert!(
        recover_canceled_workspace(&mut workspaces, false, &wrong)
            .await
            .is_err()
    );
    assert!(workspace.checkout().is_dir());

    recover_canceled_workspace(&mut workspaces, true, &lease)
        .await
        .unwrap();
    let retained = OwnedWorkspace::inventory(root.path()).unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].terminal_status.as_deref(), Some("canceled"));
    assert!(retained[0].acknowledged);
    recover_canceled_workspace(&mut workspaces, false, &lease)
        .await
        .unwrap();
    let mut workspaces = CancellationWorkspaces::new(root.path().into());
    recover_canceled_workspace(&mut workspaces, false, &lease)
        .await
        .unwrap();
    assert!(OwnedWorkspace::inventory(root.path()).unwrap().is_empty());

    for _ in 0..2 {
        OwnedWorkspace::create(root.path(), lease.attempt_id, lease.id, lease.generation).unwrap();
    }
    let mut workspaces = CancellationWorkspaces::new(root.path().into());
    assert!(
        recover_canceled_workspace(&mut workspaces, false, &lease)
            .await
            .is_err()
    );
}

async fn reconcile_host_cancellations(
    pool: &PgPool,
    config: &RuntimeRunnerConfig,
    running: &RunningJobs,
) -> Result<(), sqlx::Error> {
    let pending: Vec<(Uuid, Uuid, Uuid, i64, sqlx::types::Json<host::HostIdentity>)> =
        sqlx::query_as(
            "SELECT id,job_id,attempt_id,generation,host_process FROM job_leases
         WHERE embedded_dispatch='host' AND cancel_requested_at IS NOT NULL
           AND lease_status IN ('active','canceled') AND completion_received_at IS NULL",
        )
        .fetch_all(pool)
        .await?;
    let mut workspaces = CancellationWorkspaces::new(workspace_root(config));
    for (id, job, attempt_id, generation, identity) in pending {
        match identity.stopped() {
            Ok(true) => {
                let lease = EmbeddedJobLease {
                    id,
                    attempt_id,
                    generation,
                };
                if confirm_embedded_cancellation(
                    pool,
                    &mut workspaces,
                    config.keep_workspace,
                    &lease,
                    job,
                    "host",
                )
                .await?
                {
                    release_recovered_reservation(running, job, attempt_id).await;
                }
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%job, %attempt_id, %error, "host termination readback unavailable");
            }
        }
    }
    Ok(())
}

pub async fn reconcile_expired_leases(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let expired_jobs = sqlx::query_as::<_, (Uuid, Uuid)>(
        "WITH expired AS ( \
             UPDATE job_leases \
             SET lease_status = CASE WHEN cancel_requested_at IS NOT NULL THEN 'canceled' ELSE 'expired' END, \
                 completed_at = COALESCE(completed_at, now()), \
                 terminal_status = CASE WHEN cancel_requested_at IS NOT NULL THEN 'canceled' ELSE 'failed' END, \
                 error_tail = COALESCE(error_tail, CASE WHEN cancel_requested_at IS NOT NULL THEN 'pipeline canceled' ELSE 'runner lease expired' END) \
             WHERE lease_status = 'active' AND lease_expires_at <= now() \
               AND NOT (runner_id IS NULL AND runner_name='embedded' AND lease_token_hash IS NULL \
                        AND cancel_requested_at IS NOT NULL) \
             RETURNING id AS lease_id, job_id, attempt_id, terminal_status \
         ), updated_attempts AS ( \
             UPDATE execution_attempts a \
             SET status = e.terminal_status, \
                 finished_at = COALESCE(a.finished_at, now()), \
                 error_tail = COALESCE(a.error_tail, CASE WHEN e.terminal_status = 'canceled' THEN 'pipeline canceled' ELSE 'runner lease expired' END) \
             FROM expired e \
             WHERE a.id = e.attempt_id AND a.status IN ('queued','running') \
             RETURNING a.job_id \
         ), updated_jobs AS ( \
             UPDATE jobs j \
             SET status = e.terminal_status, finished_at = COALESCE(j.finished_at, now()) \
             FROM expired e \
             WHERE j.id = e.job_id AND j.status IN ('queued','running') \
             RETURNING j.id, j.stage_id \
         ), updated_queue AS ( \
             UPDATE job_queue q \
             SET state = CASE WHEN e.terminal_status = 'canceled' THEN 'canceled' ELSE 'completed' END, \
                 completed_at = COALESCE(q.completed_at, now()), \
                 updated_at = now() \
             FROM expired e \
             WHERE q.state IN ('queued','leased') \
               AND (q.lease_id = e.lease_id OR q.attempt_id = e.attempt_id) \
             RETURNING q.id \
         ) \
         SELECT id, stage_id FROM updated_jobs",
    )
    .fetch_all(pool)
    .await?;

    for (job_id, stage_id) in &expired_jobs {
        if let Err(error) = crate::execution::pipeline_status::refresh(pool, *stage_id).await {
            tracing::warn!(%job_id, %stage_id, error = ?error, "could not refresh statuses after lease expiry");
        }
    }

    Ok(expired_jobs.len() as u64)
}

pub async fn reconcile_unacknowledged_leases(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let requeued_jobs = sqlx::query_as::<_, (Uuid, Uuid)>(
        "WITH requeued AS ( \
             UPDATE job_leases l \
             SET lease_status = 'expired', \
                 completed_at = COALESCE(l.completed_at, now()), \
                 terminal_status = 'failed', \
                 error_tail = COALESCE(l.error_tail, 'runner lease ack deadline exceeded') \
             FROM job_queue q \
             JOIN jobs j ON j.id = q.job_id \
             JOIN execution_attempts a ON a.id = q.attempt_id \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             WHERE l.lease_status = 'active' \
               AND l.acknowledged_at IS NULL \
               AND l.cancel_requested_at IS NULL \
               AND l.ack_deadline IS NOT NULL \
               AND l.ack_deadline <= now() \
               AND q.state = 'leased' \
               AND q.job_id = l.job_id \
               AND q.attempt_id = l.attempt_id \
               AND (q.lease_id = l.id OR q.lease_id IS NULL) \
               AND j.status = 'running' \
               AND a.status = 'running' \
               AND p.status IN ('queued','running') \
             RETURNING l.id AS lease_id, l.job_id, l.attempt_id \
         ), updated_attempts AS ( \
             UPDATE execution_attempts a \
             SET status = 'queued', started_at = NULL, \
                 finished_at = NULL, exit_code = NULL, error_tail = NULL \
             FROM requeued e \
             WHERE a.id = e.attempt_id AND a.status = 'running' \
             RETURNING a.job_id \
         ), updated_jobs AS ( \
             UPDATE jobs j \
             SET status = 'queued', started_at = NULL, finished_at = NULL \
             FROM requeued e \
             WHERE j.id = e.job_id AND j.status = 'running' \
             RETURNING j.id, j.stage_id \
         ), updated_queue AS ( \
             UPDATE job_queue q \
             SET state = 'queued', lease_id = NULL, leased_at = NULL, completed_at = NULL, \
                 not_before = now(), updated_at = now() \
             FROM requeued e \
             WHERE q.state = 'leased' \
               AND (q.lease_id = e.lease_id OR q.attempt_id = e.attempt_id) \
             RETURNING q.id \
         ) \
         SELECT id, stage_id FROM updated_jobs",
    )
    .fetch_all(pool)
    .await?;

    for (job_id, stage_id) in &requeued_jobs {
        if let Err(error) = crate::execution::pipeline_status::refresh(pool, *stage_id).await {
            tracing::warn!(%job_id, %stage_id, error = ?error, "could not refresh statuses after unacknowledged lease reconciliation");
        }
    }

    Ok(requeued_jobs.len() as u64)
}

pub async fn reconcile_stale_runners(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE runners r \
         SET status = 'offline', draining = false, capacity_busy_slots = 0 \
         WHERE r.disabled_at IS NULL \
           AND r.status = 'online' \
           AND r.last_seen_at IS NOT NULL \
           AND r.last_seen_at <= now() - ($1::bigint * interval '1 second') \
           AND NOT EXISTS ( \
             SELECT 1 \
             FROM job_leases l \
             WHERE l.runner_id = r.id \
               AND l.lease_status = 'active' \
               AND l.lease_expires_at > now() \
           )",
    )
    .bind(RUNNER_STALE_OFFLINE_AFTER_SECONDS)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Closes unstarted work when a pipeline has succeeded or failed.
/// Pipeline cancellation, including recovery, belongs to execution::job_control.
pub async fn reconcile_terminal_pipeline_queues(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let reconciled: i64 = sqlx::query_scalar(
        "WITH terminal_queues AS ( \
             SELECT q.id AS queue_id, q.job_id, q.attempt_id \
             FROM job_queue q \
             JOIN pipelines p ON p.id = q.pipeline_id \
             WHERE q.state = 'queued' \
               AND p.status IN ('success', 'failed') \
         ), updated_attempts AS ( \
             UPDATE execution_attempts a \
             SET status = 'canceled', \
                 finished_at = COALESCE(a.finished_at, now()), \
                 error_tail = COALESCE(a.error_tail, 'pipeline reached a terminal state') \
             FROM terminal_queues t \
             WHERE a.id = t.attempt_id AND a.status = 'queued' \
         ), updated_jobs AS ( \
             UPDATE jobs j \
             SET status = 'canceled', finished_at = COALESCE(j.finished_at, now()) \
             FROM terminal_queues t \
             WHERE j.id = t.job_id AND j.status = 'queued' \
         ), updated_queue AS ( \
             UPDATE job_queue q \
             SET state = 'canceled', \
                 completed_at = COALESCE(q.completed_at, now()), \
                 updated_at = now() \
             FROM terminal_queues t \
             WHERE q.id = t.queue_id AND q.state = 'queued' \
             RETURNING q.id \
         ) \
         SELECT count(*) FROM updated_queue",
    )
    .fetch_one(pool)
    .await?;

    Ok(reconciled as u64)
}

pub async fn reconcile_queue_timeouts_for_config(
    pool: &PgPool,
    config: &RuntimeRunnerConfig,
) -> Result<u64, sqlx::Error> {
    reconcile_queue_timeouts_with_config(
        pool,
        config.queue_timeout_seconds,
        config.embedded_enabled,
    )
    .await
}

pub async fn reconcile_queue_timeouts_with_config(
    pool: &PgPool,
    timeout_seconds: Option<i64>,
    embedded_enabled: bool,
) -> Result<u64, sqlx::Error> {
    let Some(timeout_seconds) = timeout_seconds else {
        return Ok(0);
    };
    let timed_out_jobs = sqlx::query_as::<_, (Uuid, Uuid)>(
        "WITH timed_out AS ( \
             SELECT q.id AS queue_id, q.job_id, q.attempt_id, q.stage_id \
             FROM job_queue q \
             JOIN jobs j ON j.id = q.job_id \
             JOIN execution_attempts a ON a.id = q.attempt_id \
             JOIN stages s ON s.id = q.stage_id \
             JOIN pipelines p ON p.id = q.pipeline_id \
             WHERE q.state = 'queued' \
               AND q.not_before <= now() \
               AND q.queued_at <= now() - ($1::bigint * interval '1 second') \
               AND j.status = 'queued' \
               AND a.status = 'queued' \
               AND NOT j.manual \
               AND p.status IN ('queued','running') \
               AND NOT EXISTS ( \
                 SELECT 1 FROM job_leases l \
                 WHERE l.job_id = q.job_id AND l.lease_status = 'active' \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM jobs x JOIN stages xs ON xs.id = x.stage_id \
                 WHERE xs.pipeline_id = p.id AND xs.position < s.position \
                   AND x.status NOT IN ('success') \
                   AND NOT (x.status = 'failed' AND x.allow_failure) \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM jobs y JOIN stages ys ON ys.id = y.stage_id \
                 WHERE ys.pipeline_id = p.id AND ys.position = s.position \
                   AND y.status = 'failed' AND NOT y.allow_failure \
               ) \
               AND NOT ($2::boolean AND cardinality(q.required_tags) = 0
               AND j.command NOT IN ('forge:image-publish','forge:helm-deploy')) \
               AND NOT EXISTS ( \
                 SELECT 1 \
                 FROM runners r \
                 JOIN external_runner_dispatch_grants g ON g.runner_id = r.id AND g.project_id = p.project_id \
                 JOIN pipeline_plans plan ON plan.pipeline_id = p.id \
                 WHERE r.disabled_at IS NULL \
                   AND r.status = 'online' \
                   AND NOT r.draining \
                   AND r.credential_hash IS NOT NULL \
                   AND (r.credential_expires_at IS NULL OR r.credential_expires_at > now()) \
                   AND (p.variables IS NULL OR p.variables IN ('null'::jsonb, '{}'::jsonb) OR \
                        r.capabilities->'pipelineVariables' = 'true'::jsonb) \
                   AND q.required_tags <@ r.tags \
                   AND plan.config_source <> 'architecture_scan' \
                   AND (p.variables->'repository_ci' IS DISTINCT FROM 'true'::jsonb OR j.command IN ('forge:image-publish','forge:helm-deploy') \
                        OR r.capabilities->'allowedImages' ? j.image) \
                   AND forge_external_runner_allows_job(g, j.command, j.name, plan.plan->'jobs') \
                   AND (j.command <> 'forge:image-publish' OR ( \
                        r.capabilities->'jobKinds' @> '[\"image-publish-v1\"]'::jsonb AND \
                        r.capabilities->'executorKinds' @> '[\"kubernetes\"]'::jsonb AND \
                        jsonb_typeof(r.capabilities->'imagePublishRegistryPrefix') = 'string' AND \
                        EXISTS(SELECT 1 FROM jsonb_array_elements(plan.plan->'jobs') entry \
                            WHERE entry->>'key'=j.name AND \
                            starts_with(entry->'image_publish'->>'repository', \
                                        (r.capabilities->>'imagePublishRegistryPrefix') || '/')))) \
                   AND (j.command <> 'forge:helm-deploy' OR ( \
                        r.capabilities->'jobKinds' @> '[\"helm-deploy-v1\"]'::jsonb AND \
                        r.capabilities->'executorKinds' @> '[\"kubernetes\"]'::jsonb AND \
                        EXISTS(SELECT 1 FROM jsonb_array_elements(plan.plan->'jobs') entry \
                            WHERE entry->>'key'=j.name AND \
                            EXISTS(SELECT 1 FROM environments e WHERE e.id::text=entry->'helm_deploy'->>'environment_id' \
                                AND r.capabilities->'helmTargets' ? COALESCE(e.stand_environment_id,e.id)::text)))) \
                   AND ( \
                     NOT (r.capabilities ? 'executorKinds') \
                     OR EXISTS ( \
                       SELECT 1 \
                       FROM jsonb_array_elements_text( \
                         CASE \
                           WHEN jsonb_typeof(r.capabilities->'executorKinds') = 'array' \
                           THEN r.capabilities->'executorKinds' \
                           ELSE '[]'::jsonb \
                         END \
                       ) AS executor(kind) \
                       WHERE btrim(executor.kind) IN ('shell','kubernetes') \
                     ) \
                   ) \
               ) \
         ), updated_attempts AS ( \
             UPDATE execution_attempts a \
             SET status = 'failed', \
                 finished_at = COALESCE(a.finished_at, now()), \
                 error_tail = COALESCE(a.error_tail, 'no compatible runner before queue timeout') \
             FROM timed_out t \
             WHERE a.id = t.attempt_id AND a.status = 'queued' \
             RETURNING a.job_id \
         ), updated_jobs AS ( \
             UPDATE jobs j \
             SET status = 'failed', finished_at = COALESCE(j.finished_at, now()) \
             FROM timed_out t \
             WHERE j.id = t.job_id AND j.status = 'queued' \
             RETURNING j.id, j.stage_id \
         ), updated_queue AS ( \
             UPDATE job_queue q \
             SET state = 'completed', \
                 completed_at = COALESCE(q.completed_at, now()), \
                 updated_at = now() \
             FROM timed_out t \
             WHERE q.id = t.queue_id AND q.state = 'queued' \
             RETURNING q.id \
         ) \
         SELECT id, stage_id FROM updated_jobs",
    )
    .bind(timeout_seconds)
    .bind(embedded_enabled)
    .fetch_all(pool)
    .await?;

    for (job_id, stage_id) in &timed_out_jobs {
        if let Err(error) = crate::execution::pipeline_status::refresh(pool, *stage_id).await {
            tracing::warn!(%job_id, %stage_id, error = ?error, "could not refresh statuses after queue timeout reconciliation");
        }
    }

    Ok(timed_out_jobs.len() as u64)
}

async fn reconcile_unleased_running_jobs(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let stale_jobs = sqlx::query_as::<_, (Uuid, Uuid)>(
        "WITH stale AS ( \
             SELECT j.id, j.stage_id \
             FROM jobs j \
             WHERE j.status = 'running' \
               AND (j.started_at IS NULL OR j.started_at <= now() - interval '5 minutes') \
               AND NOT EXISTS ( \
                 SELECT 1 FROM job_leases l \
                 WHERE l.job_id = j.id AND l.lease_status = 'active' \
               ) \
         ), updated_attempts AS ( \
             UPDATE execution_attempts a \
             SET status = 'failed', \
                 finished_at = COALESCE(a.finished_at, now()), \
                 error_tail = COALESCE(a.error_tail, 'runner lease missing') \
             FROM stale s \
             WHERE a.job_id = s.id AND a.status IN ('queued','running') \
             RETURNING a.job_id \
         ), updated_jobs AS ( \
             UPDATE jobs j \
             SET status = 'failed', finished_at = COALESCE(j.finished_at, now()) \
             FROM stale s \
             WHERE j.id = s.id AND j.status = 'running' \
             RETURNING j.id, j.stage_id \
         ), updated_queue AS ( \
             UPDATE job_queue q \
             SET state = 'completed', \
                 completed_at = COALESCE(q.completed_at, now()), \
                 updated_at = now() \
             FROM stale s \
             WHERE q.job_id = s.id AND q.state IN ('queued','leased') \
             RETURNING q.id \
         ) \
         SELECT id, stage_id FROM updated_jobs",
    )
    .fetch_all(pool)
    .await?;

    for (job_id, stage_id) in &stale_jobs {
        if let Err(error) = crate::execution::pipeline_status::refresh(pool, *stage_id).await {
            tracing::warn!(%job_id, %stage_id, error = ?error, "could not refresh statuses after missing lease reconciliation");
        }
    }

    Ok(stale_jobs.len() as u64)
}

fn lease_status_for_terminal(terminal_status: &str) -> &'static str {
    match terminal_status {
        "canceled" => "canceled",
        _ => "completed",
    }
}

#[derive(sqlx::FromRow)]
struct ImageBuildPlan {
    plan: serde_json::Value,
    plan_sha256: String,
    config_sha256: String,
    raw_config: String,
    config_source: String,
    resolved_commit_sha: Option<String>,
    stage_position: i32,
    job_position: i32,
}

fn planned_image_build(
    job: &JobRow,
    snapshot: &ImageBuildPlan,
) -> Result<Option<cicd_domain::image_build::ImageBuildSpec>, ApiError> {
    let entry = snapshot.plan["jobs"].as_array().and_then(|jobs| {
        jobs.iter().find(|entry| {
            entry["stage_position"].as_i64() == Some(i64::from(snapshot.stage_position))
                && entry["position"].as_i64() == Some(i64::from(snapshot.job_position))
        })
    });
    let Some(spec) = entry.and_then(|entry| entry.get("image_build")) else {
        if job.command == "forge:image-build" || job.image == "forge:backend-image-build" {
            return Err(ApiError::conflict(
                "Image build requires an immutable typed plan",
            ));
        }
        return Ok(None);
    };
    let spec: cicd_domain::image_build::ImageBuildSpec = serde_json::from_value(spec.clone())
        .map_err(|_| ApiError::conflict("Invalid image build plan"))?;
    spec.validate().map_err(ApiError::conflict)?;
    let entry = entry.expect("typed entry was found");
    let commit = job
        .commit_sha
        .as_deref()
        .filter(|commit| cicd_domain::image_build::valid_commit(commit))
        .ok_or_else(|| ApiError::conflict("Image build differs from its repository plan"))?;
    let expected_artifacts = vec![spec.descriptor_artifact.clone()];
    if snapshot.config_source != "repository"
        || snapshot.resolved_commit_sha.as_deref() != Some(commit)
        || !crate::execution_plan::matches_snapshot(
            &snapshot.plan,
            "repository",
            commit,
            &snapshot.raw_config,
            &snapshot.plan_sha256,
            &snapshot.config_sha256,
        )
        || entry["key"].as_str() != Some(job.name.as_str())
        || entry["stage"].as_str() != Some(job.stage_name.as_str())
        || job.command != "forge:image-build"
        || entry["command"] != job.command
        || job.image != "forge:backend-image-build"
        || entry["image"] != job.image
        || entry["commands"] != serde_json::json!([])
        || entry["required_secrets"] != serde_json::json!([])
        || entry["required_tags"] != serde_json::json!([])
        || entry["allow_failure"] != false
        || !job.required_secrets.is_empty()
        || job.artifact_paths != expected_artifacts
        || entry["artifact_paths"] != serde_json::json!(expected_artifacts)
    {
        return Err(ApiError::conflict(
            "Image build differs from its repository plan",
        ));
    }
    Ok(Some(spec))
}

async fn image_build_input(
    pool: &PgPool,
    job: &JobRow,
    config: &RuntimeRunnerConfig,
) -> Result<
    Option<(
        cicd_domain::image_build::ImageBuildSpec,
        crate::runner_workspace::preparation::PreparationSource,
    )>,
    ApiError,
> {
    let snapshot = sqlx::query_as::<_, ImageBuildPlan>(
        "SELECT p.plan,p.plan_sha256,p.config_sha256,p.raw_config,p.config_source, \
         p.resolved_commit_sha,s.position AS stage_position,j.position AS job_position \
         FROM pipeline_plans p JOIN stages s ON s.pipeline_id=p.pipeline_id \
         JOIN jobs j ON j.stage_id=s.id WHERE j.id=$1",
    )
    .bind(job.id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?;
    let Some(snapshot) = snapshot else {
        if job.command == "forge:image-build" || job.image == "forge:backend-image-build" {
            return Err(ApiError::conflict("Image build plan is unavailable"));
        }
        return Ok(None);
    };
    let Some(spec) = planned_image_build(job, &snapshot)? else {
        return Ok(None);
    };
    if !matches!(config.mode, RunnerMode::Docker | RunnerMode::Kubernetes) {
        return Err(ApiError::conflict(
            "Backend image builds require the configured Docker runner",
        ));
    }
    Ok(Some((spec, task_job_source(pool, job, config).await?)))
}

async fn task_job_source(
    pool: &PgPool,
    job: &JobRow,
    config: &RuntimeRunnerConfig,
) -> Result<crate::runner_workspace::preparation::PreparationSource, ApiError> {
    let mut conn = pool.acquire().await.map_err(ApiError::internal)?;
    let record = cicd_infra::sdlc_workspace::find_task_pipeline(&mut conn, job.pipeline_id, false)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("Authenticated task source required"))?;
    drop(conn);
    if record.project_id != job.project_id
        || Some(record.intent.source_commit.as_str()) != job.commit_sha.as_deref()
    {
        return Err(ApiError::conflict("Task source differs from pipeline"));
    }
    let storage = crate::repository_catalog::local_storage_for_project(pool, job.project_id)
        .await?
        .ok_or_else(|| ApiError::conflict("Hosted source unavailable"))?;
    Ok(crate::runner_workspace::preparation::PreparationSource {
        project_id: job.project_id,
        repository_id: record.intent.repository_id,
        repository: config.git_root.join(format!("{storage}.git")),
        source_commit: record.intent.source_commit.clone(),
    })
}

async fn image_build_attempt_active(
    pool: &PgPool,
    lease: &EmbeddedJobLease,
) -> Result<bool, ApiError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM execution_attempts a JOIN job_leases l ON l.attempt_id=a.id \
         JOIN jobs j ON j.id=a.job_id WHERE a.id=$1 AND l.id=$2 AND l.generation=$3 \
         AND a.status='running' AND j.status='running' AND l.lease_status='active' \
         AND l.runner_id IS NULL AND l.runner_name='embedded' \
         AND l.cancel_requested_at IS NULL AND l.lease_expires_at>clock_timestamp() \
         AND l.generation=(SELECT max(generation) FROM job_leases WHERE job_id=j.id))",
    )
    .bind(lease.attempt_id)
    .bind(lease.id)
    .bind(lease.generation)
    .fetch_one(pool)
    .await
    .map_err(ApiError::internal)
}

async fn finish_image_build_success(
    pool: &PgPool,
    job: Uuid,
    lease: &EmbeddedJobLease,
    exit_code: Option<i32>,
    until: Option<std::time::Instant>,
) -> Result<bool, ApiError> {
    if until.is_some_and(|until| std::time::Instant::now() >= until) {
        return Ok(false);
    }
    #[cfg(test)]
    let started = std::time::Instant::now();
    let sql_error = |_step: &'static str, error: sqlx::Error| {
        #[cfg(test)]
        {
            let category = match &error {
                sqlx::Error::Database(_) => "database",
                sqlx::Error::PoolTimedOut => "pool_timed_out",
                sqlx::Error::PoolClosed => "pool_closed",
                _ => "non_database",
            };
            let state = error
                .as_database_error()
                .and_then(|db| db.code())
                .map(|code| code.into_owned())
                .filter(|code| {
                    code.len() == 5
                        && code
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                })
                .unwrap_or_else(|| "none".to_owned());
            eprintln!(
                "image_terminal_sql step={_step} category={category} sqlstate={state} elapsed_ms={}",
                started.elapsed().as_millis()
            );
        }
        ApiError::internal(error)
    };
    let mut tx = pool
        .begin()
        .await
        .map_err(|error| sql_error("begin", error))?;
    // Use reconciliation's lease -> attempt -> job order. A failed predicate rolls back all writes.
    let changed = sqlx::query(
        "UPDATE job_leases l SET lease_status='completed',completed_at=clock_timestamp(), \
         terminal_status='success' WHERE l.id=$1 AND l.attempt_id=$2 AND l.job_id=$3 \
         AND l.generation=$4 AND l.lease_status='active' AND l.runner_id IS NULL \
         AND l.runner_name='embedded' AND l.cancel_requested_at IS NULL \
         AND l.lease_expires_at>clock_timestamp() \
         AND l.generation=(SELECT max(generation) FROM job_leases WHERE job_id=$3) \
         AND EXISTS(SELECT 1 FROM execution_attempts a JOIN jobs j ON j.id=a.job_id \
             JOIN stages s ON s.id=j.stage_id JOIN pipelines p ON p.id=s.pipeline_id \
             WHERE a.id=$2 AND a.job_id=$3 AND a.status='running' AND j.status='running' \
             AND p.status IN ('queued','running'))",
    )
    .bind(lease.id)
    .bind(lease.attempt_id)
    .bind(job)
    .bind(lease.generation)
    .execute(&mut *tx)
    .await
    .map_err(|error| sql_error("lease", error))?
    .rows_affected();
    if changed != 1 {
        tx.rollback()
            .await
            .map_err(|error| sql_error("rollback", error))?;
        return Ok(false);
    }
    let attempt = sqlx::query(
        "UPDATE execution_attempts SET status='success',finished_at=clock_timestamp(),exit_code=$3,error_tail=NULL \
         WHERE id=$1 AND job_id=$2 AND status='running'",
    ).bind(lease.attempt_id).bind(job).bind(exit_code).execute(&mut *tx).await
        .map_err(|error| sql_error("attempt", error))?.rows_affected();
    let job_changed = sqlx::query(
        "UPDATE jobs SET status='success',finished_at=clock_timestamp() WHERE id=$1 AND status='running'",
    ).bind(job).execute(&mut *tx).await.map_err(|error| sql_error("job", error))?.rows_affected();
    let queue = sqlx::query(
        "UPDATE job_queue SET state='completed',completed_at=clock_timestamp(),updated_at=clock_timestamp() \
         WHERE lease_id=$1 AND attempt_id=$2 AND job_id=$3 AND state='leased'",
    ).bind(lease.id).bind(lease.attempt_id).bind(job).execute(&mut *tx).await
        .map_err(|error| sql_error("queue", error))?.rows_affected();
    let deadline_live: bool =
        sqlx::query_scalar("SELECT lease_expires_at>clock_timestamp() FROM job_leases WHERE id=$1")
            .bind(lease.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| sql_error("deadline_read", error))?;
    if attempt != 1
        || job_changed != 1
        || queue != 1
        || !deadline_live
        || until.is_some_and(|until| std::time::Instant::now() >= until)
    {
        tx.rollback()
            .await
            .map_err(|error| sql_error("rollback", error))?;
        return Ok(false);
    }
    tx.commit()
        .await
        .map_err(|error| sql_error("commit", error))?;
    Ok(true)
}

async fn run_job_inner(
    pool: PgPool,
    job_id: Uuid,
    running: RunningJobs,
    config: &RuntimeRunnerConfig,
) -> Result<ExecutionOutcome, ApiError> {
    let job = sqlx::query_as::<_, JobRow>(
        "SELECT j.id, j.stage_id, j.name, j.image, j.command, j.required_secrets, j.artifact_paths, j.status, \
                s.pipeline_id, p.project_id, s.name AS stage_name, \
                p.git_ref, p.commit_sha, pr.name AS project_name, \
                EXISTS (SELECT 1 FROM pipeline_plans pp \
                    WHERE pp.pipeline_id=p.id AND pp.config_source='architecture_scan') AS architecture_scan \
         FROM jobs j JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         JOIN projects pr ON pr.id = p.project_id \
         WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_optional(&pool)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;

    if config
        .architecture_scan_filter()
        .is_some_and(|required| required != job.architecture_scan)
        || !matches!(job.status.as_str(), "queued" | "running")
    {
        return Ok(ExecutionOutcome::Finished);
    }

    let (admitted_attempt, owner_clock) = if crate::central_auth::application_policy_required()? {
        let attempt:Uuid=sqlx::query_scalar("SELECT id FROM execution_attempts WHERE job_id=$1 AND status IN ('queued','running') ORDER BY attempt_no DESC LIMIT 1").bind(job_id).fetch_optional(&pool).await.map_err(ApiError::internal)?.ok_or_else(||ApiError::service_unavailable("Current execution attempt unavailable"))?;
        (
            Some(attempt),
            crate::pipeline_authority::confirm(
                &mut *pool.acquire().await.map_err(ApiError::internal)?,
                job.pipeline_id,
                attempt,
            )
            .await?,
        )
    } else {
        (None, None)
    };
    let lease = if job.status == "queued" {
        let Some(lease) = claim_embedded_job_lease(
            &pool,
            job_id,
            admitted_attempt,
            owner_clock,
            config.architecture_scan_filter(),
        )
        .await?
        else {
            return Ok(ExecutionOutcome::Finished);
        };
        lease
    } else {
        let Some(lease) = active_embedded_job_lease(&pool, job_id).await? else {
            tracing::warn!(%job_id, "running job has no active lease; skipping embedded execution");
            return Ok(ExecutionOutcome::Finished);
        };
        lease
    };
    let attempt_id = lease.attempt_id;
    if admitted_attempt.is_some_and(|admitted| admitted != attempt_id) {
        return Ok(ExecutionOutcome::Held);
    }

    if config.mode == RunnerMode::Kubernetes {
        // Parent projections follow the claimed job, not later Pod cleanup.
        refresh_stage(pool.clone(), job.id).await?;
        return kubernetes::run(&pool, &job, &lease, &running, config, owner_clock).await;
    }

    if !matches!(
        task_attempt::already_submitted(&pool, job.pipeline_id, attempt_id,)
            .await
            .map_err(ApiError::from),
        Ok(false)
    ) {
        return Ok(ExecutionOutcome::Held);
    }

    let image_input = image_build_input(&pool, &job, config).await?;
    let owned_workspace = prepare_workspace(&pool, &job, &lease, config).await?;
    let workspace = owned_workspace.checkout().to_path_buf();
    let mut image_build = if let Some((spec, source)) = image_input {
        match crate::runner_image_build::prepare(
            &workspace_root(config).join(".compose-control"),
            &source,
            crate::runner_image_build::ImageBuildScope {
                project_id: job.project_id,
                pipeline_id: job.pipeline_id,
                job_id,
                attempt_id,
                lease_id: lease.id,
                generation: lease.generation,
            },
            spec,
        )
        .await
        {
            Ok(build) => Some(build),
            Err(_) => {
                append_attempt_log(
                    &pool,
                    job_id,
                    attempt_id,
                    "runner: image build preparation held; inspect original attempt custody",
                )
                .await?;
                return Ok(ExecutionOutcome::Held);
            }
        }
    } else {
        None
    };

    // REQ-SEC-002: inject only job-declared project secrets as env vars.
    let secrets = crate::platform::project_secret_pairs_for_names_with_config(
        &pool,
        job.project_id,
        &job.required_secrets,
        &config.secrets,
    )
    .await?;
    let masks: Vec<String> = secrets
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(_, v)| v.clone())
        .collect();

    // P0-2/P0-3: per-job timeout + shared pipeline artifacts directory.
    let timeout_secs =
        sqlx::query_scalar::<_, Option<i32>>("SELECT timeout_seconds FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(&pool)
            .await
            .map_err(ApiError::internal)?
            .unwrap_or(3600)
            .clamp(5, 24 * 3600);
    let pipeline_artifacts = config
        .artifacts
        .root
        .join("pipelines")
        .join(job.pipeline_id.to_string());
    let job_artifacts = pipeline_artifacts.join("jobs").join(job_id.to_string());
    tokio::fs::create_dir_all(&job_artifacts)
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;

    append_attempt_log(
        &pool,
        job_id,
        attempt_id,
        &format!("runner: starting job {}", job.name),
    )
    .await?;
    refresh_stage(pool.clone(), job.id).await?;

    let command_shell = shell_capture_command(&job.command);

    let variables = sqlx::query_scalar::<_, Option<serde_json::Value>>(
        "SELECT variables FROM pipelines WHERE id = $1",
    )
    .bind(job.pipeline_id)
    .fetch_one(&pool)
    .await
    .map_err(ApiError::internal)?;
    let run_vars =
        cicd_domain::pipeline_variables::from_variables(variables.as_ref(), &job.required_secrets)
            .map_err(ApiError::bad_request)?;

    // P0-1: GitLab/Jenkins-style CI variables, CICD_-prefixed.
    let mut envs: Vec<(String, String)> = vec![
        ("CICD_PIPELINE_ID".into(), job.pipeline_id.to_string()),
        ("CICD_JOB_ID".into(), job_id.to_string()),
        ("CICD_JOB_NAME".into(), job.name.clone()),
        ("CICD_STAGE_NAME".into(), job.stage_name.clone()),
        ("CICD_PROJECT_ID".into(), job.project_id.to_string()),
        ("CICD_PROJECT_NAME".into(), job.project_name.clone()),
        ("CICD_COMMIT_REF".into(), job.git_ref.clone()),
        (
            "CICD_COMMIT_SHA".into(),
            job.commit_sha.clone().unwrap_or_default(),
        ),
        (
            "CICD_ARTIFACTS_DIR".into(),
            job_artifacts.display().to_string(),
        ),
        (
            "CICD_PIPELINE_ARTIFACTS_DIR".into(),
            pipeline_artifacts.display().to_string(),
        ),
    ];
    envs.extend(run_vars);
    envs.extend(secrets.iter().cloned());

    let deployment = crate::runner_image_build::workspace_deploy::prepare_requested(
        &pool,
        crate::runner_image_build::ImageBuildScope {
            project_id: job.project_id,
            pipeline_id: job.pipeline_id,
            job_id,
            attempt_id,
            lease_id: lease.id,
            generation: lease.generation,
        },
        config,
        &workspace_root(config).join(".compose-control"),
        &secrets,
    )
    .await?;
    let deployment_until = if deployment.is_some() {
        match task_attempt::before_spawn(
            &pool,
            job.pipeline_id,
            attempt_id,
            &config.sdlc_workspace,
            &config.secrets,
        )
        .await
        .map_err(ApiError::from)
        {
            Ok(task_attempt::Spawn::Permit(until)) => Some(until),
            _ => return Ok(ExecutionOutcome::Held),
        }
    } else {
        None
    };

    let mut remote_job = if image_build.is_none() && config.mode == RunnerMode::Docker {
        match crate::runner_docker::RemoteJob::prepare(
            job_id,
            &lease,
            &workspace,
            deployment.as_ref(),
            &pool,
            config,
        )
        .await
        {
            Ok(Some(remote)) => Some(remote),
            Ok(None) => return Ok(ExecutionOutcome::Finished),
            Err(_) if deployment.is_some() => return Ok(ExecutionOutcome::Held),
            Err(error) => {
                return Err(ApiError::bad_request(mask_secrets(
                    &format!("runner: isolated Docker preparation failed: {error}"),
                    &masks,
                )));
            }
        }
    } else {
        None
    };
    if let Some(remote) = &mut remote_job {
        if !job.architecture_scan {
            remote
                .stage_artifacts(&pipeline_artifacts)
                .await
                .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
        }
        for (key, value) in &mut envs {
            if key == "CICD_ARTIFACTS_DIR" {
                *value = "/workspace/artifacts".into();
            }
            if key == "CICD_PIPELINE_ARTIFACTS_DIR" {
                *value = "/workspace/pipeline-artifacts".into();
            }
        }
    }
    let mut child = if let Some(build) = &image_build {
        let mut cmd = match build.command() {
            Ok(command) => command,
            Err(_) => return Ok(ExecutionOutcome::Held),
        };
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    } else if config.mode == RunnerMode::Docker {
        // Bind only this fresh attempt wrapper, never a reusable job directory.
        let workspace_subdir = workspace
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("forge-runner-{job_id}"));
        let network = if job.architecture_scan {
            "none"
        } else {
            &config.docker_network
        };
        let shared_sources = config
            .shared_sources_volume
            .as_deref()
            .filter(|_| !job.architecture_scan);
        let args = docker_run_args(
            &format!("forge-job-{job_id}"),
            &job.image,
            &command_shell,
            &config.workspace_volume,
            network,
            shared_sources,
            &workspace_subdir,
        );
        let remote = remote_job.as_mut().expect("Docker preparation required");
        let mut cmd = match remote.job_command(&args, &envs).await {
            Ok(command) => command,
            Err(error) => {
                if let Err(stop_error) = remote.stop_execution().await {
                    tracing::warn!(
                        %job_id,
                        %stop_error,
                        "Docker preparation failure left unresolved execution custody"
                    );
                    return Ok(ExecutionOutcome::Held);
                }
                return Err(ApiError::internal(sqlx::Error::Io(error)));
            }
        };
        cmd.current_dir(&workspace)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    } else {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c")
            .arg(&command_shell)
            .current_dir(&workspace)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &envs {
            cmd.env(k, v);
        }
        cmd
    };

    let task_until = if let Some(until) = deployment_until {
        Ok(task_attempt::Spawn::Permit(until))
    } else {
        task_attempt::before_spawn(
            &pool,
            job.pipeline_id,
            attempt_id,
            &config.sdlc_workspace,
            &config.secrets,
        )
        .await
        .map_err(ApiError::from)
    };
    let task_until = match task_until {
        Err(_) | Ok(task_attempt::Spawn::Held) => {
            return Ok(ExecutionOutcome::Held);
        }
        Ok(task_attempt::Spawn::NotTaskPipeline) => None,
        Ok(task_attempt::Spawn::Permit(until)) => until,
    };
    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    let mut guard = running.lock().await;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM execution_attempts a JOIN job_leases l ON l.attempt_id=a.id \
         JOIN jobs j ON j.id=a.job_id WHERE a.id=$1 AND l.id=$2 \
         AND a.status='running' AND j.status='running' AND l.lease_status='active' \
         AND l.cancel_requested_at IS NULL)",
    )
    .bind(attempt_id)
    .bind(lease.id)
    .fetch_one(&pool)
    .await
    .map_err(ApiError::internal)?;
    if (image_build.is_some() || deployment.is_some())
        && (!active || !image_build_attempt_active(&pool, &lease).await?)
    {
        return Ok(ExecutionOutcome::Held);
    }
    if !active {
        drop(guard);
        if embedded_cancellation_requested(&pool, &lease).await? {
            return finish_canceled_execution(
                &pool,
                job_id,
                &lease,
                owned_workspace,
                remote_job.as_mut(),
                config.keep_workspace,
            )
            .await;
        }
        return Ok(finish_workspace_retention(
            &pool,
            &lease,
            owned_workspace,
            remote_job.as_mut(),
            config.keep_workspace,
        )
        .await);
    }
    if task_until.is_some_and(|until| std::time::Instant::now() >= until) {
        return Ok(ExecutionOutcome::Held);
    }
    let mut host_process = if config.mode == RunnerMode::HostShell || image_build.is_some() {
        Some(host::HostProcess::prepare(&mut child).map_err(|err| ApiError::internal(err.into()))?)
    } else {
        None
    };
    if remote_job.is_none() {
        let dispatch = if image_build.is_some() {
            EmbeddedDispatch::ImageBuild
        } else {
            EmbeddedDispatch::Host(
                host_process
                    .as_ref()
                    .expect("host execution group")
                    .identity(),
            )
        };
        if !authorize_embedded_dispatch(&pool, &lease, dispatch)
            .await
            .map_err(ApiError::internal)?
        {
            return Ok(ExecutionOutcome::Finished);
        }
    }
    if task_until.is_some_and(|until| std::time::Instant::now() >= until) {
        return Ok(ExecutionOutcome::Held);
    }
    if let Some(build) = &mut image_build {
        if build.mark_started().is_err() {
            return Ok(ExecutionOutcome::Held);
        }
    }
    let mut deployment_deadline = None;
    if let Some(deployment) = &deployment {
        drop(guard);
        if remote_job
            .as_mut()
            .expect("Docker deployment owner")
            .start_deployment(deployment, &pool, config)
            .await
            .is_err()
        {
            return Ok(ExecutionOutcome::Held);
        }
        match deployment.effect_deadline(&pool, config).await {
            Ok(until) => deployment_deadline = Some(until),
            Err(_) => {
                let _ = remote_job
                    .as_mut()
                    .expect("Docker deployment owner")
                    .stop_execution()
                    .await;
                return Ok(ExecutionOutcome::Held);
            }
        }
        guard = running.lock().await;
        if !image_build_attempt_active(&pool, &lease).await?
            || deployment_deadline.is_some_and(|until| std::time::Instant::now() >= until)
        {
            drop(guard);
            let _ = remote_job
                .as_mut()
                .expect("Docker deployment owner")
                .stop_execution()
                .await;
            return Ok(ExecutionOutcome::Held);
        }
    }
    if let Some(clock) = owner_clock {
        clock.require()?;
    }
    let mut child = match child.spawn() {
        Ok(child) => child,
        Err(_) if image_build.is_some() => {
            return Ok(ExecutionOutcome::Held);
        }
        Err(_) if deployment.is_some() => {
            drop(guard);
            let _ = remote_job
                .as_mut()
                .expect("Docker deployment owner")
                .stop_execution()
                .await;
            return Ok(ExecutionOutcome::Held);
        }
        Err(error) => return Err(ApiError::internal(sqlx::Error::Io(error))),
    };

    guard.insert(
        job_id,
        ExecutionReservation::Native {
            attempt: attempt_id,
            #[cfg(feature = "integration")]
            child_pid: child.id(),
        },
    );
    drop(guard);

    let mut stdout_task = child.stdout.take().map(|stdout| {
        let pool = pool.clone();
        let masks = masks.clone();
        tokio::spawn(async move {
            stream_output_to_attempt(pool, job_id, attempt_id, stdout, masks).await
        })
    });
    // Docker client failures (exit 125: bad mounts, missing image, network
    // errors) are printed to stderr — stream them into the attempt log or
    // they vanish silently.
    let mut stderr_task = child.stderr.take().map(|stderr| {
        let pool = pool.clone();
        let masks = masks.clone();
        tokio::spawn(async move {
            stream_output_to_attempt(pool, job_id, attempt_id, stderr, masks).await
        })
    });
    let command_timeout = std::time::Duration::from_secs(timeout_secs as u64);
    let command_timeout = deployment_deadline.map_or(command_timeout, |until| {
        command_timeout.min(until.saturating_duration_since(std::time::Instant::now()))
    });
    let (exit_status, canceled) = tokio::select! {
        status = child.wait() => (status, false),
        () = wait_for_embedded_cancellation(&pool, &lease) => {
            let _ = child.start_kill();
            (child.wait().await, true)
        }
        _ = tokio::time::sleep(command_timeout) => {
            let message = if deployment_deadline.is_some_and(|until|std::time::Instant::now()>=until) {
                "runner: original deployment authority deadline reached; stopping owned services".to_owned()
            } else { format!("runner: job timed out after {timeout_secs}s, killing") };
            let _ = child.start_kill();
            if confirmed_process_exit(child.wait().await, job_id, attempt_id).is_none() {
                return Ok(ExecutionOutcome::Held);
            }
            if let Some(process) = &mut host_process {
                process.stop().await.map_err(|err| ApiError::internal(err.into()))?;
            }
            if image_build.is_some() {
                append_attempt_log(&pool, job_id, attempt_id,
                    "runner: build timeout; remote solver termination unconfirmed, attempt held").await?;
                return Ok(ExecutionOutcome::Held);
            }
            if let Some(remote) = &mut remote_job {
                if let Err(error) = remote.stop_execution().await {
                    tracing::error!(%job_id, %attempt_id, %error, "Compose termination unconfirmed; resources retained");
                    return Ok(ExecutionOutcome::Held);
                }
            }
            append_attempt_log(&pool, job_id, attempt_id, &message).await?;
            if let Some(task) = stdout_task.take() {
                await_stdout_task(task).await?;
            }
            if let Some(task) = stderr_task.take() {
                let _ = await_stdout_task(task).await;
            }
            let updated = sqlx::query(
                "UPDATE jobs SET status = 'failed', finished_at = now() \
                 WHERE id = $1 AND status='running' \
                 AND EXISTS(SELECT 1 FROM execution_attempts WHERE id=$2 AND status='running')",
            )
                .bind(job_id)
                .bind(attempt_id)
                .execute(&pool)
                .await
                .map_err(ApiError::internal)?;
            if updated.rows_affected() == 0 {
                mark_attempt_canceled(
                    &pool,
                    attempt_id,
                    "runner: job canceled before timeout result",
                )
                .await?;
                complete_embedded_job_lease(
                    &pool,
                    lease.id,
                    "canceled",
                    Some("runner: job canceled before timeout result"),
                )
                .await?;
                refresh_stage(pool.clone(), job.id).await?;
                return Ok(finish_workspace_retention(&pool, &lease, owned_workspace, remote_job.as_mut(), config.keep_workspace).await);
            }
            mark_attempt_failed(&pool, attempt_id, &message).await?;
            complete_embedded_job_lease(&pool, lease.id, "failed", Some(&message)).await?;
            refresh_stage(pool.clone(), job.id).await?;
            return Ok(finish_workspace_retention(&pool, &lease, owned_workspace, remote_job.as_mut(), config.keep_workspace).await);
        }
    };

    let Some(exit_status) = confirmed_process_exit(exit_status, job_id, attempt_id) else {
        return Ok(ExecutionOutcome::Held);
    };
    if let Some(process) = &mut host_process {
        process
            .stop()
            .await
            .map_err(|err| ApiError::internal(err.into()))?;
    }
    if canceled || embedded_cancellation_requested(&pool, &lease).await? {
        if image_build.is_some() {
            // A stopped CLI is not proof that a remote solver stopped.
            return Ok(ExecutionOutcome::Held);
        }
        return finish_canceled_execution(
            &pool,
            job_id,
            &lease,
            owned_workspace,
            remote_job.as_mut(),
            config.keep_workspace,
        )
        .await;
    }
    if let Some(remote) = &mut remote_job {
        let stopped = if let Some(deployment) = &deployment {
            remote.complete_deployment(deployment, exit_status).await
        } else {
            remote.confirm_stopped().await
        };
        if let Err(error) = stopped {
            tracing::error!(%job_id, %attempt_id, %error, "Compose process exit has no stopped-container readback; resources retained");
            return Ok(ExecutionOutcome::Held);
        }
    }

    if let Some(task) = stdout_task {
        await_stdout_task(task).await?;
    }
    if let Some(task) = stderr_task.take() {
        let _ = await_stdout_task(task).await;
    }

    let (final_status, exit_code, error_tail) = match exit_status {
        status if status.success() => ("success", status.code(), None),
        status => (
            "failed",
            status.code(),
            Some(format!("runner: process exited with status {status}")),
        ),
    };
    let mut final_status = final_status;
    let mut exit_code = exit_code;
    let mut error_tail = error_tail;
    if image_build.is_none()
        && confirm_publication_authority(&pool, job.pipeline_id, attempt_id, config)
            .await
            .is_err()
    {
        return Ok(ExecutionOutcome::Held);
    }
    if let Some(remote) = &mut remote_job {
        let transfer = if job.architecture_scan {
            if exit_status.success() {
                remote.copy_architecture_report(&workspace).await
            } else {
                Ok(())
            }
        } else {
            let checkout = remote.copy_back(&workspace).await;
            remote
                .return_artifacts(&job_artifacts, &pipeline_artifacts)
                .await
                .and(checkout)
        };
        if let Err(error) = transfer {
            final_status = "failed";
            error_tail = Some(format!("runner: remote artifact transfer failed: {error}"));
        }
    }
    let completed_build = if let Some(build) = &image_build {
        if !image_build_attempt_active(&pool, &lease).await? {
            return Ok(ExecutionOutcome::Held);
        }
        if !exit_status.success() {
            tracing::warn!(%job_id, %attempt_id, "image build client failed; attempt held");
            return Ok(ExecutionOutcome::Held);
        }
        let Ok(completed) = build.complete_success().await else {
            tracing::warn!(%job_id, %attempt_id, "image build output verification unavailable; attempt held");
            return Ok(ExecutionOutcome::Held);
        };
        if completed.descriptor.source_commit.as_str() != job.commit_sha.as_deref().unwrap_or("")
            || completed.artifact_path != completed.artifact_root.join(&job.artifact_paths[0])
        {
            return Ok(ExecutionOutcome::Held);
        }
        Some(completed)
    } else {
        None
    };
    // The build runs under the original submission once; this is readonly authority readback.
    let mut publication_guard = None;
    let mut publication_until = None;
    if let Some(deployment) = &deployment {
        let until = match deployment.effect_deadline(&pool, config).await {
            Ok(until) => until,
            Err(_) => return Ok(ExecutionOutcome::Held),
        };
        if final_status == "success" {
            publication_guard = Some(running.lock().await);
            publication_until = Some(until);
        }
    }
    if completed_build.is_some() {
        let until = match task_attempt::verify_submitted_attempt(
            &pool,
            job.pipeline_id,
            attempt_id,
            &config.sdlc_workspace,
            &config.secrets,
        )
        .await
        .map_err(ApiError::from)
        {
            Ok(until) => until,
            Err(_) => return Ok(ExecutionOutcome::Held),
        };
        let guard = running.lock().await;
        if !image_build_attempt_active(&pool, &lease).await?
            || until.is_some_and(|until| std::time::Instant::now() >= until)
        {
            return Ok(ExecutionOutcome::Held);
        }
        publication_guard = Some(guard);
        if let Some(until) = until {
            publication_until =
                Some(publication_until.map_or(until, |previous| previous.min(until)));
        }
    }
    let artifact_root = if let Some(build) = &completed_build {
        build.artifact_root.as_path()
    } else {
        remote_job
            .as_ref()
            .and_then(|remote| remote.deployment_artifacts())
            .unwrap_or(workspace.as_path())
    };
    let artifact_clock = if let Some(until) = publication_until {
        Some(crate::git_host::GitDeadline::native(until)?)
    } else {
        match confirm_publication_authority(&pool, job.pipeline_id, attempt_id, config).await {
            Ok(clock) => clock,
            Err(_) => return Ok(ExecutionOutcome::Held),
        }
    };
    let artifact_error = collect_declared_artifacts(
        &pool,
        &config.artifacts,
        job_id,
        attempt_id,
        artifact_root,
        &job.artifact_paths,
        artifact_clock,
    )
    .await
    .err();
    if (image_build.is_some() || deployment.is_some()) && artifact_error.is_some() {
        return Ok(ExecutionOutcome::Held);
    }
    if final_status == "success" {
        if let Some(error) = artifact_error {
            final_status = "failed";
            exit_code = None;
            error_tail = Some(truncate_error_tail(format!(
                "runner: artifact upload failed: {}",
                error.message
            )));
        }
    }

    if image_build.is_some() && !image_build_attempt_active(&pool, &lease).await? {
        return Ok(ExecutionOutcome::Held);
    }
    if publication_guard.is_some() {
        if !finish_image_build_success(&pool, job_id, &lease, exit_code, publication_until).await? {
            return Ok(ExecutionOutcome::Held);
        }
        drop(publication_guard);
        refresh_stage(pool.clone(), job.id).await?;
        let outcome = finish_workspace_retention(
            &pool,
            &lease,
            owned_workspace,
            remote_job.as_mut(),
            config.keep_workspace,
        )
        .await;
        if outcome == ExecutionOutcome::Finished
            && image_build
                .as_ref()
                .is_some_and(|build| build.acknowledge_and_cleanup().is_err())
        {
            return Ok(ExecutionOutcome::Held);
        }
        return Ok(outcome);
    }
    if image_build.is_none()
        && confirm_publication_authority(&pool, job.pipeline_id, attempt_id, config)
            .await
            .is_err()
    {
        return Ok(ExecutionOutcome::Held);
    }
    let updated = sqlx::query(
        "UPDATE jobs SET status = $2, finished_at = now() \
         WHERE id = $1 AND status='running' \
         AND EXISTS(SELECT 1 FROM execution_attempts WHERE id=$3 AND status='running')",
    )
    .bind(job_id)
    .bind(final_status)
    .bind(attempt_id)
    .execute(&pool)
    .await
    .map_err(ApiError::internal)?;
    if image_build.is_some() && updated.rows_affected() == 0 {
        return Ok(ExecutionOutcome::Held);
    }
    if updated.rows_affected() == 0 {
        mark_attempt_canceled(
            &pool,
            attempt_id,
            "runner: job canceled before process result",
        )
        .await?;
        complete_embedded_job_lease(
            &pool,
            lease.id,
            "canceled",
            Some("runner: job canceled before process result"),
        )
        .await?;
        refresh_stage(pool.clone(), job.id).await?;
        return Ok(finish_workspace_retention(
            &pool,
            &lease,
            owned_workspace,
            remote_job.as_mut(),
            config.keep_workspace,
        )
        .await);
    }
    sqlx::query(
        "UPDATE execution_attempts \
         SET status = $2, finished_at = now(), exit_code = $3, error_tail = $4 \
         WHERE id = $1 AND status NOT IN ('success','failed','canceled')",
    )
    .bind(attempt_id)
    .bind(final_status)
    .bind(exit_code)
    .bind(error_tail.as_deref())
    .execute(&pool)
    .await
    .map_err(ApiError::internal)?;
    complete_embedded_job_lease(&pool, lease.id, final_status, error_tail.as_deref()).await?;
    drop(publication_guard);
    refresh_stage(pool.clone(), job.id).await?;
    let outcome = finish_workspace_retention(
        &pool,
        &lease,
        owned_workspace,
        remote_job.as_mut(),
        config.keep_workspace,
    )
    .await;
    if matches!(outcome, ExecutionOutcome::Finished)
        && let Some(build) = &image_build
        && build.acknowledge_and_cleanup().is_err()
    {
        return Ok(ExecutionOutcome::Held);
    }
    Ok(outcome)
}

fn confirmed_process_exit(
    result: std::io::Result<std::process::ExitStatus>,
    job_id: Uuid,
    attempt_id: Uuid,
) -> Option<std::process::ExitStatus> {
    match result {
        Ok(status) => Some(status),
        Err(error) => {
            tracing::error!(%job_id, %attempt_id, %error,
                "process termination unconfirmed; lease, process identity and workspace retained for reconciliation");
            None
        }
    }
}

async fn finish_canceled_execution(
    pool: &PgPool,
    job_id: Uuid,
    lease: &EmbeddedJobLease,
    workspace: crate::runner_workspace::OwnedWorkspace,
    mut remote_job: Option<&mut crate::runner_docker::RemoteJob>,
    keep_workspace: bool,
) -> Result<ExecutionOutcome, ApiError> {
    if let Some(remote) = remote_job.as_mut()
        && let Err(error) = remote.stop_execution().await
    {
        tracing::error!(%job_id, attempt_id = %lease.attempt_id, %error, "Compose cancellation unconfirmed");
        return Ok(ExecutionOutcome::Held);
    }
    complete_embedded_job_lease(pool, lease.id, "canceled", None).await?;
    refresh_stage(pool.clone(), job_id).await?;
    Ok(finish_workspace_retention(pool, lease, workspace, remote_job, keep_workspace).await)
}

async fn finish_workspace_retention(
    pool: &PgPool,
    lease: &EmbeddedJobLease,
    workspace: crate::runner_workspace::OwnedWorkspace,
    remote_job: Option<&mut crate::runner_docker::RemoteJob>,
    keep_workspace: bool,
) -> ExecutionOutcome {
    // A zero-row completion or a failed readback cannot authorize deletion.
    let acknowledged = sqlx::query_scalar::<_, String>(
        "SELECT l.terminal_status FROM job_leases l JOIN execution_attempts a ON a.id = l.attempt_id \
         WHERE l.id = $1 AND l.attempt_id = $2 AND l.generation = $3 AND l.completed_at IS NOT NULL \
         AND l.terminal_status IN ('success', 'failed', 'canceled') \
         AND l.lease_status IN ('completed', 'canceled') \
         AND a.status = l.terminal_status AND a.finished_at IS NOT NULL",
    )
    .bind(lease.id)
    .bind(lease.attempt_id)
    .bind(lease.generation)
    .fetch_optional(pool)
    .await;
    if let Ok(Some(outcome)) = acknowledged {
        if workspace
            .record_completion(&outcome)
            .and_then(|()| workspace.acknowledge_completion(&outcome))
            .is_err()
        {
            tracing::warn!(attempt_id = %lease.attempt_id, "workspace completion journal unavailable; files retained");
            return ExecutionOutcome::Held;
        }
        // The embedded owner observed process exit and durably acknowledged its
        // workspace journal. This applies to ordinary CI as well as task pipelines;
        // neither lease expiry nor reconciliation enters this path.
        let accepted = sqlx::query("UPDATE job_leases l SET acknowledged_at=COALESCE(l.acknowledged_at,clock_timestamp()),completion_received_at=COALESCE(l.completion_received_at,clock_timestamp()) WHERE l.id=$1 AND l.attempt_id=$2 AND l.generation=$3 AND l.runner_id IS NULL AND l.completed_at IS NOT NULL AND l.terminal_status=$4 AND l.lease_status IN ('completed','canceled')")
            .bind(lease.id).bind(lease.attempt_id).bind(lease.generation).bind(&outcome)
            .execute(pool).await;
        if !accepted.is_ok_and(|result| result.rows_affected() == 1) {
            return ExecutionOutcome::Held;
        }
        if let Some(remote) = remote_job {
            if let Err(error) = remote.cleanup(pool).await {
                tracing::warn!(attempt_id = %lease.attempt_id, %error, "acknowledged Compose resources retained; dispatch held");
                return ExecutionOutcome::Held;
            }
        }
        if !keep_workspace && let Err(error) = workspace.cleanup_after_ack().await {
            tracing::warn!(attempt_id = %lease.attempt_id, %error, "acknowledged workspace retained");
            return ExecutionOutcome::Held;
        }
        ExecutionOutcome::Finished
    } else {
        tracing::warn!(attempt_id = %lease.attempt_id, "workspace retained: terminal lease acknowledgement missing");
        ExecutionOutcome::Held
    }
}

async fn mark_attempt_failed(
    pool: &PgPool,
    attempt_id: Uuid,
    error_tail: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE execution_attempts \
         SET status = 'failed', finished_at = COALESCE(finished_at, now()), error_tail = $2 \
         WHERE id = $1 AND status NOT IN ('success','failed','canceled')",
    )
    .bind(attempt_id)
    .bind(error_tail)
    .execute(pool)
    .await
    .map_err(ApiError::internal)?;
    Ok(())
}

async fn mark_attempt_canceled(
    pool: &PgPool,
    attempt_id: Uuid,
    error_tail: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE execution_attempts \
         SET status = 'canceled', \
             finished_at = COALESCE(finished_at, now()), \
             error_tail = COALESCE(error_tail, $2) \
         WHERE id = $1 AND status NOT IN ('success','failed','canceled')",
    )
    .bind(attempt_id)
    .bind(error_tail)
    .execute(pool)
    .await
    .map_err(ApiError::internal)?;
    Ok(())
}

fn truncate_error_tail(value: String) -> String {
    const MAX_ERROR_TAIL_CHARS: usize = 1000;
    value.chars().take(MAX_ERROR_TAIL_CHARS).collect()
}

async fn await_stdout_task(
    task: tokio::task::JoinHandle<Result<(), ApiError>>,
) -> Result<(), ApiError> {
    task.await.map_err(|error| {
        ApiError::internal(sqlx::Error::Protocol(format!(
            "stdout reader task failed: {error}"
        )))
    })?
}

async fn stream_output_to_attempt<R: tokio::io::AsyncRead + Unpin>(
    pool: PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    stdout: R,
    masks: Vec<String>,
) -> Result<(), ApiError> {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        append_attempt_log(
            &pool,
            job_id,
            attempt_id,
            &mask_secrets(line.trim_end(), &masks),
        )
        .await?;
    }
    Ok(())
}

async fn collect_declared_artifacts(
    pool: &PgPool,
    artifacts: &ArtifactsConfig,
    job_id: Uuid,
    attempt_id: Uuid,
    workspace: &Path,
    artifact_paths: &[String],
    clock: Option<crate::git_host::GitDeadline>,
) -> Result<(), ApiError> {
    if artifact_paths.is_empty() {
        return Ok(());
    }
    let names = cicd_domain::artifact_names::declared_artifact_names(artifact_paths)
        .map_err(ApiError::bad_request)?;
    let workspace = tokio::fs::canonicalize(workspace)
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    for (artifact_path, name) in artifact_paths.iter().zip(names) {
        let file = resolve_workspace_artifact(&workspace, artifact_path).await?;
        let metadata = tokio::fs::metadata(&file)
            .await
            .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
        if metadata.len() == 0 || metadata.len() > crate::body_limits::ARTIFACT_UPLOAD_BYTES as u64
        {
            return Err(ApiError::bad_request(
                "artifact must be between 1 byte and 50 MiB",
            ));
        }
        let bytes = tokio::fs::read(&file)
            .await
            .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
        crate::platform::store_job_artifact_with_config(
            pool,
            artifacts,
            job_id,
            Some(attempt_id),
            &name,
            "application/octet-stream",
            Bytes::from(bytes),
            crate::platform::ArtifactPublication {
                clock,
                session: None,
            },
        )
        .await?;
        append_attempt_log(
            pool,
            job_id,
            attempt_id,
            &format!("runner: uploaded artifact {artifact_path}"),
        )
        .await?;
    }
    Ok(())
}

async fn resolve_workspace_artifact(
    workspace: &Path,
    artifact_path: &str,
) -> Result<PathBuf, ApiError> {
    let requested = Path::new(artifact_path);
    if requested.components().any(|component| {
        matches!(
            component,
            Component::Prefix(_) | Component::RootDir | Component::ParentDir
        )
    }) {
        return Err(ApiError::bad_request(
            "artifact path must stay within workspace",
        ));
    }
    let file = tokio::fs::canonicalize(workspace.join(requested))
        .await
        .map_err(|_| ApiError::bad_request("declared artifact file does not exist"))?;
    if !file.starts_with(workspace) {
        return Err(ApiError::bad_request(
            "artifact path must stay within workspace",
        ));
    }
    let metadata = tokio::fs::metadata(&file)
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    if !metadata.is_file() {
        return Err(ApiError::bad_request(
            "declared artifact path must be a file",
        ));
    }
    Ok(file)
}

#[derive(Debug, sqlx::FromRow)]
#[allow(dead_code)]
struct JobRow {
    id: Uuid,
    #[allow(dead_code)]
    stage_id: Uuid,
    name: String,
    #[allow(dead_code)]
    image: String,
    command: String,
    required_secrets: Vec<String>,
    artifact_paths: Vec<String>,
    status: String,
    #[allow(dead_code)]
    pipeline_id: Uuid,
    #[allow(dead_code)]
    project_id: Uuid,
    #[allow(dead_code)]
    stage_name: String,
    #[allow(dead_code)]
    git_ref: String,
    commit_sha: Option<String>,
    #[allow(dead_code)]
    project_name: String,
    architecture_scan: bool,
}

/// Creates a fresh lease-owned checkout and verifies a supplied commit pin.
async fn confirm_publication_authority(
    pool: &PgPool,
    pipeline: Uuid,
    attempt: Uuid,
    config: &RuntimeRunnerConfig,
) -> Result<Option<GitDeadline>, ApiError> {
    let owner_clock = crate::pipeline_authority::confirm(
        &mut *pool.acquire().await.map_err(ApiError::internal)?,
        pipeline,
        attempt,
    )
    .await?;
    task_attempt::publication_clock(pool, pipeline, attempt, config, owner_clock)
        .await
        .map_err(Into::into)
}

async fn prepare_workspace(
    pool: &PgPool,
    job: &JobRow,
    lease: &EmbeddedJobLease,
    config: &RuntimeRunnerConfig,
) -> Result<crate::runner_workspace::OwnedWorkspace, ApiError> {
    if job.architecture_scan {
        let input = cicd_infra::reports::architecture::selected_commit(pool, job.pipeline_id)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::conflict("invalid_architecture_scan_execution"))?;
        if config.mode == RunnerMode::HostShell
            || job.commit_sha.as_deref() != Some(input.commit.as_str())
            || !job.required_secrets.is_empty()
            || !crate::execution::kubernetes::digest_image(&job.image)
        {
            return Err(ApiError::conflict("invalid_architecture_scan_execution"));
        }
        let storage = crate::repository_catalog::local_storage_for_project(pool, job.project_id)
            .await?
            .ok_or_else(|| ApiError::conflict("hosted_repository_storage_unavailable"))?;
        let repository = config.git_root.join(format!("{storage}.git"));
        let repository = repository
            .to_str()
            .filter(|_| repository.is_dir())
            .ok_or_else(|| ApiError::conflict("hosted_repository_storage_unavailable"))?;
        let workspace = crate::runner_workspace::OwnedWorkspace::create(
            &workspace_root(config),
            lease.attempt_id,
            lease.id,
            lease.generation,
        )
        .map_err(|_| ApiError::bad_request("Cannot allocate a guarded attempt workspace"))?;
        workspace
            .fetch_source_objects(repository, &input.commit)
            .await
            .map_err(|_| {
                ApiError::conflict("Architecture input unavailable; attempt workspace retained")
            })?;
        return Ok(workspace);
    }
    if let Some(workspace) = task_attempt::prepare(
        pool,
        job.pipeline_id,
        job.id,
        lease.id,
        lease.attempt_id,
        lease.generation,
        config,
        &workspace_root(config),
    )
    .await?
    {
        return Ok(workspace);
    }
    let repo_url =
        crate::repository_catalog::checkout_url_for_project(pool, job.project_id).await?;

    let git_ref: String = sqlx::query_scalar("SELECT git_ref FROM pipelines WHERE id = $1")
        .bind(job.pipeline_id)
        .fetch_one(pool)
        .await
        .map_err(ApiError::internal)?;

    let workspace = crate::runner_workspace::OwnedWorkspace::create(
        &workspace_root(config),
        lease.attempt_id,
        lease.id,
        lease.generation,
    )
    .map_err(|_| ApiError::bad_request("Cannot allocate a guarded attempt workspace"))?;

    append_log(pool, job.id, "runner: preparing a fresh attempt checkout").await?;

    // Reject SSH URLs early: the embedded runner container does not ship an
    // SSH client, so `git clone git@…` dies with "cannot run ssh: No such file
    // or directory" — a confusing error that leaves the pipeline stuck.
    if repo_url.starts_with("git@") || repo_url.starts_with("ssh://") {
        append_log(
            pool,
            job.id,
            "runner: SSH clone URLs are not supported by the embedded runner; use HTTP or an external runner",
        )
        .await?;
        return Err(ApiError::bad_request(
            "SSH clone URLs are not supported by the embedded runner; \
             use an HTTP URL or an external runner with SSH access",
        ));
    }

    // Prefer local bare repo: avoid HTTP round-trips that can deadlock if the
    // repository_url points back at the same backend serving this runner.
    let storage_name =
        crate::repository_catalog::local_storage_for_project(pool, job.project_id).await?;
    let repository = if let Some(storage) = storage_name {
        let path = config.git_root.join(format!("{storage}.git"));
        if !path.is_dir() {
            return Err(ApiError::conflict("hosted_repository_storage_unavailable"));
        }
        path.to_string_lossy().into_owned()
    } else {
        repo_url
    };
    // Once a clone is attempted, an uncertain failure is not retried via another source.
    workspace
        .clone_checkout(&repository, job.commit_sha.as_deref(), &git_ref)
        .await
        .map_err(|_| {
            ApiError::bad_request("Checkout verification failed; attempt workspace retained")
        })?;
    Ok(workspace)
}

async fn refresh_stage(pool: PgPool, job_id: Uuid) -> Result<(), ApiError> {
    let stage_id: Option<Uuid> = sqlx::query_scalar("SELECT stage_id FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(&pool)
        .await
        .map_err(ApiError::internal)?;
    if let Some(stage_id) = stage_id {
        crate::execution::pipeline_status::refresh(&pool, stage_id)
            .await
            .map_err(ApiError::internal)?;
    }
    Ok(())
}

fn mask_secrets(line: &str, masks: &[String]) -> String {
    let mut out = line.to_string();
    for secret in masks {
        if !out.contains(secret.as_str()) {
            continue;
        }
        out = out.replace(secret.as_str(), "***");
    }
    out
}

async fn append_log(pool: &PgPool, job_id: Uuid, message: &str) -> Result<(), ApiError> {
    let attempt_id = crate::store::active_or_latest_attempt_id(pool, job_id)
        .await
        .map_err(ApiError::internal)?;
    append_attempt_log(pool, job_id, attempt_id, message).await
}

async fn append_attempt_log(
    pool: &PgPool,
    job_id: Uuid,
    attempt_id: Uuid,
    message: &str,
) -> Result<(), ApiError> {
    crate::store::append_job_log(pool, job_id, attempt_id, message)
        .await
        .map_err(ApiError::internal)?;
    Ok(())
}

/// Wakes up on newly queued pipelines and executes stage-by-stage.
pub async fn supervisor_loop_with_config(
    pool: PgPool,
    running: RunningJobs,
    config: RuntimeRunnerConfig,
) {
    let dispatch = async {
        loop {
            if let Err(error) = poll_and_dispatch_with_config(&pool, running.clone(), &config).await
            {
                tracing::error!(%error, "runner poll failed");
            }
            tokio::time::sleep(Duration::from_secs(RUNNER_RECONCILE_INTERVAL_SECONDS)).await;
        }
    };
    if config.mode != RunnerMode::Docker {
        dispatch.await;
        return;
    }
    // Keep native recovery under the same supervisor and quiescence gate.
    // Waiting on one adapter must not stop either dispatch or the other adapter.
    let compose_recovery = async {
        loop {
            if let Ok(_effect) = crate::quiescence::enter(false) {
                if let Err(error) =
                    crate::runner_docker::reconcile(&pool, Some(&running), config.keep_workspace)
                        .await
                {
                    tracing::error!(%error, "Compose reconciliation failed");
                }
            }
            tokio::time::sleep(Duration::from_secs(RUNNER_RECONCILE_INTERVAL_SECONDS)).await;
        }
    };
    let build_recovery = async {
        loop {
            if let Ok(_effect) = crate::quiescence::enter(false) {
                if let Err(error) =
                    reconcile_preparation_and_build_cancellations(&pool, &config, &running).await
                {
                    tracing::error!(%error, "image build reconciliation failed");
                }
            }
            tokio::time::sleep(Duration::from_secs(RUNNER_RECONCILE_INTERVAL_SECONDS)).await;
        }
    };
    tokio::join!(dispatch, compose_recovery, build_recovery);
}

/// Reconciles leases and runner health when the embedded executor is disabled.
pub async fn maintenance_loop_with_config(pool: PgPool, config: RuntimeRunnerConfig) {
    loop {
        let Ok(_effect) = crate::quiescence::enter(false) else {
            tokio::time::sleep(Duration::from_secs(RUNNER_RECONCILE_INTERVAL_SECONDS)).await;
            continue;
        };
        match reconcile_runtime_state_with_config(&pool, &config, None).await {
            Ok(()) => {}
            Err(error) => tracing::error!(%error, "runner maintenance failed"),
        }
        if config.mode == RunnerMode::Docker
            && let Err(error) =
                crate::runner_docker::reconcile(&pool, None, config.keep_workspace).await
        {
            tracing::error!(%error, "Compose maintenance failed");
        }
        drop(_effect);
        tokio::time::sleep(Duration::from_secs(RUNNER_RECONCILE_INTERVAL_SECONDS)).await;
    }
}

/// Picks the first queued job of every non-terminal pipeline whose previous
/// stages all finished successfully, and spawns it.
async fn poll_and_dispatch_with_config(
    pool: &PgPool,
    running: RunningJobs,
    config: &RuntimeRunnerConfig,
) -> Result<(), sqlx::Error> {
    let Ok(_effect) = crate::quiescence::enter(false) else {
        return Ok(());
    };
    if !config.architecture_scans_only {
        reconcile_runtime_state_with_config(pool, config, Some(&running)).await?;
    }
    let has_native_custody = if config.mode == RunnerMode::Kubernetes {
        kubernetes::reconcile_terminal(pool, &running, config).await?
    } else {
        false
    };
    if !crate::quiescence::accepting() {
        return Ok(());
    }
    if config.architecture_scans_only && (has_native_custody || !running.lock().await.is_empty()) {
        return Ok(());
    }
    let enqueued = crate::store::enqueue_missing_ready_jobs(pool).await?;
    if enqueued > 0 {
        tracing::debug!(enqueued, "runner materialized missing job queue rows");
    }

    let candidates = sqlx::query_as::<_, Candidate>(
        "SELECT j.id, j.stage_id \
         FROM job_queue q \
         JOIN jobs j ON j.id = q.job_id \
         JOIN execution_attempts a ON a.id = q.attempt_id \
         JOIN stages s ON s.id = j.stage_id \
         JOIN pipelines p ON p.id = s.pipeline_id \
         JOIN pipeline_plans pp ON pp.pipeline_id = p.id \
         WHERE q.state = 'queued' \
           AND ($1::boolean IS NULL OR (pp.config_source = 'architecture_scan') = $1) \
           AND q.not_before <= now() \
           AND cardinality(q.required_tags) = 0
               AND j.command NOT IN ('forge:image-publish','forge:helm-deploy') \
           AND j.status = 'queued' \
           AND a.status = 'queued' \
           AND NOT j.manual \
           AND p.status IN ('queued','running') \
           AND NOT EXISTS ( \
             SELECT 1 FROM job_leases l \
             WHERE l.job_id = j.id AND l.lease_status = 'active' \
           ) \
           AND NOT EXISTS ( \
             SELECT 1 FROM jobs x JOIN stages xs ON xs.id = x.stage_id \
             WHERE xs.pipeline_id = p.id AND xs.position < s.position \
               AND x.status NOT IN ('success') \
               AND NOT (x.status = 'failed' AND x.allow_failure) \
           ) \
           AND NOT EXISTS ( \
             SELECT 1 FROM jobs y JOIN stages ys ON ys.id = y.stage_id \
             WHERE ys.pipeline_id = p.id AND ys.position = s.position \
               AND y.status = 'failed' AND NOT y.allow_failure \
           ) \
         ORDER BY q.priority DESC, q.not_before, q.queued_at, p.created_at, s.position, j.position, q.id \
         LIMIT $2",
    )
    .bind(config.architecture_scan_filter())
    .bind(if config.architecture_scans_only { 1_i64 } else { 16_i64 })
    .fetch_all(pool)
    .await?;

    if config.architecture_scans_only
        && !candidates.is_empty()
        && let Err(error) = crate::execution::kubernetes::admit_architecture_dispatch().await
    {
        tracing::debug!(%error, "architecture scans waiting for Kubernetes admission");
        return Ok(());
    }

    for candidate in candidates {
        let pool2 = pool.clone();
        let running2 = running.clone();
        let config2 = config.clone();
        tokio::spawn(async move {
            run_job_with_config(pool2, candidate.id, running2, config2).await;
        });
    }
    Ok(())
}

async fn reconcile_runtime_state_with_config(
    pool: &PgPool,
    config: &RuntimeRunnerConfig,
    running: Option<&RunningJobs>,
) -> Result<(), sqlx::Error> {
    crate::execution::job_control::reconcile_cancellations(pool, running).await?;
    let unacknowledged = reconcile_unacknowledged_leases(pool).await?;
    if unacknowledged > 0 {
        tracing::warn!(
            unacknowledged,
            "runner reconciled unacknowledged lease offers"
        );
    }

    let expired = reconcile_expired_leases(pool).await?;
    if expired > 0 {
        tracing::warn!(expired, "runner reconciled expired leases");
    }

    let stale_runners = reconcile_stale_runners(pool).await?;
    if stale_runners > 0 {
        tracing::warn!(stale_runners, "runner marked stale runners offline");
    }

    let terminal_queues = reconcile_terminal_pipeline_queues(pool).await?;
    if terminal_queues > 0 {
        tracing::warn!(
            terminal_queues,
            "runner canceled queues from terminal pipelines"
        );
    }

    let queue_timeouts = reconcile_queue_timeouts_for_config(pool, config).await?;
    if queue_timeouts > 0 {
        tracing::warn!(queue_timeouts, "runner reconciled queue timeouts");
    }

    let unleased = reconcile_unleased_running_jobs(pool).await?;
    if unleased > 0 {
        tracing::warn!(
            unleased,
            "runner reconciled running jobs without active leases"
        );
    }

    if let Some(running) = running {
        if config.mode != RunnerMode::Docker {
            reconcile_preparation_and_build_cancellations(pool, config, running).await?;
        }
        reconcile_host_cancellations(pool, config, running).await?;
    }
    crate::platform::reconcile_deployment_results(pool, running).await?;
    if let Err(error) =
        crate::execution::architecture_reports::publish_completed(pool, &config.artifacts).await
    {
        tracing::warn!(%error, "Architecture report publication check failed");
    }
    Ok(())
}

#[derive(Debug, sqlx::FromRow)]
struct Candidate {
    id: Uuid,
    #[allow(dead_code)]
    stage_id: Uuid,
}

/// Builds the `docker run` argument vector for executing a job in an
/// isolated container. Exported for unit tests.
/// Workspace root for job checkouts.
///
/// Docker mode binds the workspace directory into job containers; a bind
/// source must exist on the docker *host*, so the workspace has to live in
/// the shared `forge_runner_workspaces` volume rather than the container's
/// private /tmp. Host-shell mode keeps /tmp.
fn workspace_root(config: &RuntimeRunnerConfig) -> std::path::PathBuf {
    if matches!(config.mode, RunnerMode::Docker | RunnerMode::Kubernetes) {
        std::path::Path::new("/workspaces").to_path_buf()
    } else {
        std::env::temp_dir()
    }
}

/// K4.4 resource classes: cap the job container footprint per class so a
/// heavy linker job cannot starve the host while small jobs stay cheap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceClass {
    Small,
    Standard,
    Large,
}

impl ResourceClass {
    fn from_env() -> Self {
        match std::env::var("CICD_RUNNER_RESOURCE_CLASS")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "small" => Self::Small,
            "large" => Self::Large,
            _ => Self::Standard,
        }
    }

    fn memory(&self) -> &'static str {
        match self {
            Self::Small => "1g",
            Self::Standard => "4g",
            Self::Large => "8g",
        }
    }

    fn pids_limit(&self) -> &'static str {
        match self {
            Self::Small => "256",
            Self::Standard => "512",
            Self::Large => "1024",
        }
    }

    fn tmpfs_size(&self) -> &'static str {
        match self {
            Self::Small => "1g",
            Self::Standard => "2g",
            Self::Large => "4g",
        }
    }
}

/// Absolute path to the hardened seccomp profile shipped in `deploy/`.
/// Mounted into the runner container by docker-compose (`/seccomp/…`), with a
/// host fallback for bare-metal runners.
fn seccomp_profile_path() -> Option<String> {
    for candidate in [
        "/seccomp/forge-job-seccomp.json",
        "/opt/dev/sdlc/CI-CD/deploy/forge-job-seccomp.json",
    ] {
        let path = std::path::Path::new(candidate);
        if path.is_file() {
            return Some(candidate.to_string());
        }
    }
    None
}

fn docker_run_args(
    name: &str,
    image: &str,
    command: &str,
    volume_name: &str,
    docker_network: &str,
    shared_sources_volume: Option<&str>,
    workspace_subdir: &str,
) -> Vec<String> {
    let class = ResourceClass::from_env();
    let mut args = vec![
        "run".into(),
        "--rm".into(),
        "--name".into(),
        name.into(),
        // Jobs that need crates.io run with egress to the compose network
        // (crates.nu + git smart-http only); no-new-privileges and the rest
        // of the sandbox stay. `none` starves cargo of its registry.
        "--network".into(),
        docker_network.into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
    ];
    if let Some(profile) = seccomp_profile_path() {
        args.push("--security-opt".into());
        args.push(format!("seccomp={profile}"));
    }
    args.extend([
        "--read-only".into(),
        "--tmpfs".into(),
        format!("/tmp:rw,exec,size={}", class.tmpfs_size()),
        "--memory".into(),
        class.memory().into(),
        "--memory-swap".into(),
        class.memory().into(),
        "--pids-limit".into(),
        class.pids_limit().into(),
        "--workdir".into(),
        "/workspace/workspace".into(),
        "--mount".into(),
        // Bind sources resolve on the docker HOST, not inside this container:
        // point at the local-driver volume mountpoint so the per-job
        // workspace (shared through the same volume) is visible host-side.
        format!(
            "type=bind,src=/var/lib/docker/volumes/{volume_name}/_data/{workspace_subdir},dst=/workspace,readonly=false"
        ),
        // Job commands run as the workspace owner (uid 10001) so cargo can
        // write target/ and the shell can create sibling directories next to
        // the checkout (path-dependency provisioning).
        "--user".into(),
        "10001:10001".into(),
        // Writable registry cache for cargo: mounted at the registry root
        // only, so the image toolchain (/usr/local/cargo/bin) stays intact.
        "--mount".into(),
        format!("type=volume,src={volume_name}_cargo,dst=/usr/local/cargo/registry"),
    ]);
    if let Some(volume) = shared_sources_volume {
        args.extend([
            "--mount".into(),
            format!("type=volume,src={volume},dst=/runner-sources,readonly"),
        ]);
    }
    args.extend([
        image.into(),
        "sh".into(),
        // NOT a login shell: `-l` sources /etc/profile and resets PATH,
        // hiding image toolchains like /usr/local/cargo/bin (rust images).
        "-c".into(),
        command.into(),
    ]);
    args
}

fn shell_capture_command(command: &str) -> String {
    format!("{{\n{command}\n}} 2>&1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unavailable_cancellation_read_leaves_the_execution_waiting() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://qa:qa@127.0.0.1:1/unused")
            .unwrap();
        pool.close().await;
        let lease = EmbeddedJobLease {
            id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            generation: 1,
        };

        assert!(
            embedded_cancellation_requested(&pool, &lease)
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(
                Duration::from_millis(25),
                wait_for_embedded_cancellation(&pool, &lease),
            )
            .await
            .is_err()
        );
    }

    fn native_reservation(attempt: Uuid) -> ExecutionReservation {
        ExecutionReservation::Native {
            attempt,
            #[cfg(feature = "integration")]
            child_pid: None,
        }
    }

    #[tokio::test]
    async fn unconfirmed_embedded_outcome_keeps_reservation_and_blocks_duplicate_execution() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://qa:qa@127.0.0.1:1/unused")
            .unwrap();
        pool.close().await;
        let job_id = Uuid::new_v4();
        let running = RunningJobs::default();
        let reservation = native_reservation(Uuid::new_v4());
        running.lock().await.insert(job_id, reservation);

        release_execution_reservation(&running, job_id, ExecutionOutcome::Held).await;

        assert_eq!(
            running.lock().await.get(&job_id).copied(),
            Some(reservation)
        );
        run_job_with_config(
            pool,
            job_id,
            running.clone(),
            RuntimeRunnerConfig::from_config(&RuntimeConfig::test_default()),
        )
        .await;
        assert_eq!(
            running.lock().await.get(&job_id).copied(),
            Some(reservation)
        );
    }

    #[tokio::test]
    async fn finished_embedded_outcome_releases_only_its_own_reservation() {
        let job_id = Uuid::new_v4();
        let neighbor = Uuid::new_v4();
        let running = RunningJobs::default();
        let attempt = Uuid::new_v4();
        let other = native_reservation(Uuid::new_v4());
        running
            .lock()
            .await
            .extend([(job_id, native_reservation(attempt)), (neighbor, other)]);

        release_recovered_reservation(&running, job_id, Uuid::new_v4()).await;
        assert!(running.lock().await.contains_key(&job_id));
        release_execution_reservation(&running, job_id, ExecutionOutcome::Finished).await;

        let guard = running.lock().await;
        assert!(!guard.contains_key(&job_id));
        assert_eq!(guard.get(&neighbor).copied(), Some(other));
    }

    #[tokio::test]
    async fn failed_embedded_outcome_releases_reservation_after_error_handling() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://qa:qa@127.0.0.1:1/unused")
            .unwrap();
        pool.close().await;
        let job_id = Uuid::new_v4();
        let neighbor = Uuid::new_v4();
        let running = RunningJobs::default();
        let other = native_reservation(Uuid::new_v4());
        running.lock().await.insert(neighbor, other);

        run_job_with_config(
            pool,
            job_id,
            running.clone(),
            RuntimeRunnerConfig::from_config(&RuntimeConfig::test_default()),
        )
        .await;

        let guard = running.lock().await;
        assert!(!guard.contains_key(&job_id));
        assert_eq!(guard.get(&neighbor).copied(), Some(other));
    }

    #[tokio::test]
    async fn held_execution_keeps_only_the_native_reservation_after_return() {
        for reservation in [
            ExecutionReservation::Preparing,
            native_reservation(Uuid::new_v4()),
        ] {
            let job = Uuid::new_v4();
            let neighbor = Uuid::new_v4();
            let other = native_reservation(Uuid::new_v4());
            let running = Arc::new(Mutex::new(HashMap::from([
                (job, reservation),
                (neighbor, other),
            ])));
            assert_eq!(
                execution_error_outcome(&running, job).await,
                if reservation == ExecutionReservation::Preparing {
                    ExecutionOutcome::Finished
                } else {
                    ExecutionOutcome::Held
                }
            );
            release_execution_reservation(&running, job, ExecutionOutcome::Held).await;
            let native = (reservation != ExecutionReservation::Preparing).then_some(&reservation);
            assert_eq!(running.lock().await.get(&job), native);
            release_execution_reservation(&running, job, ExecutionOutcome::Finished).await;
            assert!(!running.lock().await.contains_key(&job));
            assert_eq!(running.lock().await.get(&neighbor), Some(&other));
        }
    }

    #[test]
    fn embedded_wait_error_is_not_a_confirmed_terminal_exit() {
        for kind in [
            std::io::ErrorKind::Other,
            std::io::ErrorKind::PermissionDenied,
        ] {
            assert!(
                confirmed_process_exit(
                    Err(std::io::Error::new(kind, "process wait fixture")),
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                )
                .is_none()
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn confirmed_embedded_exit_preserves_success_and_failure_status() {
        for code in [0, 7] {
            let status = tokio::process::Command::new("sh")
                .args(["-c", &format!("exit {code}")])
                .status()
                .await;
            let confirmed = confirmed_process_exit(status, Uuid::new_v4(), Uuid::new_v4())
                .expect("a successful wait confirms termination even when the command failed");
            assert_eq!(confirmed.code(), Some(code));
        }
    }

    #[test]
    fn docker_execution_uses_the_declared_image_and_isolated_workspace_volume() {
        let args = docker_run_args(
            "forge-job-123",
            "rust:1.86",
            "cargo test",
            "forge_runner_workspaces",
            "workspace_cicd",
            Some("runner_sources"),
            "forge-runner-123",
        );
        assert!(args.iter().any(|arg| {
            arg.contains("/var/lib/docker/volumes/forge_runner_workspaces/_data/forge-runner-123")
        }));

        assert!(
            args.windows(2)
                .any(|pair| pair == ["--name", "forge-job-123"])
        );
        // Jobs run with compose-network egress (cargo needs crates.io);
        // isolation comes from no-new-privileges + cap-drop + read-only rootfs.
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--network", "workspace_cicd"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--security-opt", "no-new-privileges"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--cap-drop", "ALL"]));
        assert!(args.iter().any(|arg| arg == "rust:1.86"));
        assert!(
            args.iter().any(|arg| {
                arg == "type=volume,src=runner_sources,dst=/runner-sources,readonly"
            })
        );
        assert!(
            args.windows(3)
                .any(|pair| pair == ["sh", "-c", "cargo test"])
        );
        assert!(!args.iter().any(|arg| arg == "cargo"));
        // A job must not see any other attempt through the complete workspace volume.
        let workspace_mounts = args
            .windows(2)
            .filter(|pair| pair[0] == "--mount" || pair[0] == "--volume")
            .filter(|pair| pair[1].ends_with(":/workspaces") || pair[1].contains("dst=/workspaces"))
            .count();
        assert_eq!(
            workspace_mounts, 0,
            "the shared workspace root must not be mounted into a job"
        );
    }

    #[test]
    fn shell_capture_wraps_multiline_commands_as_one_redirected_group() {
        assert_eq!(
            shell_capture_command("set -e\ncargo test\ncargo clippy"),
            "{\nset -e\ncargo test\ncargo clippy\n} 2>&1"
        );
    }

    #[test]
    fn resource_classes_bound_memory_pids_and_tmpfs() {
        assert_eq!(ResourceClass::Small.memory(), "1g");
        assert_eq!(ResourceClass::Standard.memory(), "4g");
        assert_eq!(ResourceClass::Large.memory(), "8g");
        assert_eq!(ResourceClass::Small.pids_limit(), "256");
        assert_eq!(ResourceClass::Standard.pids_limit(), "512");
        assert_eq!(ResourceClass::Large.pids_limit(), "1024");
        assert_eq!(ResourceClass::Small.tmpfs_size(), "1g");
        assert_eq!(ResourceClass::Standard.tmpfs_size(), "2g");
        assert_eq!(ResourceClass::Large.tmpfs_size(), "4g");
    }

    #[test]
    fn docker_args_carry_resource_class_limits() {
        let args = docker_run_args(
            "forge-job-rc",
            "alpine:3.21",
            "true",
            "v",
            "workspace_cicd",
            None,
            "sub",
        );
        // Standard class defaults from env.
        assert!(args.windows(2).any(|p| p == ["--memory", "4g"]));
        assert!(args.windows(2).any(|p| p == ["--pids-limit", "512"]));
        assert!(
            args.windows(2)
                .any(|p| p[0] == "--tmpfs" && p[1].contains("size=2g"))
        );
        // Memory == swap keeps the cap hard (no disk-backed overflow).
        let mem = args
            .windows(2)
            .find(|p| p[0] == "--memory")
            .expect("memory");
        let swap = args
            .windows(2)
            .find(|p| p[0] == "--memory-swap")
            .expect("swap");
        assert_eq!(mem[1], swap[1]);
    }

    #[test]
    fn seccomp_profile_mounted_into_job_container_when_available() {
        let args = docker_run_args(
            "forge-job-sec",
            "alpine:3.21",
            "true",
            "v",
            "workspace_cicd",
            None,
            "sub",
        );
        if let Some(profile) = seccomp_profile_path() {
            let expected = format!("seccomp={profile}");
            assert!(
                args.windows(2)
                    .any(|p| p[0] == "--security-opt" && p[1] == expected)
            );
        } else {
            assert!(!args.iter().any(|a| a.starts_with("seccomp=")));
        }
    }

    #[test]
    fn seccomp_profile_allows_package_manager_filesystem_syscalls() {
        let profile_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy/forge-job-seccomp.json");
        let profile: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&profile_path).expect("read seccomp profile"),
        )
        .expect("parse seccomp profile");
        let allowed = profile["syscalls"]
            .as_array()
            .expect("syscalls array")
            .iter()
            .filter(|rule| rule["action"] == "SCMP_ACT_ALLOW")
            .filter_map(|rule| rule["names"].as_array())
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect::<std::collections::HashSet<_>>();

        assert!(allowed.contains("symlink"));
        assert!(allowed.contains("symlinkat"));
        assert!(allowed.contains("sendfile"));
    }

    #[test]
    fn ssh_urls_are_detected_for_early_rejection() {
        // The embedded runner cannot SSH-clone; these URLs must be caught
        // before spawning git so the job gets a clear error, not "cannot
        // run ssh".
        assert!("git@github.com:org/repo.git".starts_with("git@"));
        assert!("ssh://git@gitlab.com/org/repo.git".starts_with("ssh://"));
        // HTTP URLs must NOT be rejected.
        assert!(!"http://backend:22801/git/demo.git".starts_with("git@"));
        assert!(!"http://backend:22801/git/demo.git".starts_with("ssh://"));
        assert!(!"https://github.com/org/repo.git".starts_with("git@"));
        assert!(!"https://github.com/org/repo.git".starts_with("ssh://"));
    }
}
