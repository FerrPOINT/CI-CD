//! Bounded owner-local artifact observation. Never admission or deployment authority.
use crate::{api::ApiError, store::sdlc_workspace as ledger};
use anyhow::{Context, ensure};
use chrono::Utc;
use cicd_domain::sdlc_workspace::{
    CandidateArtifactEvidence, CandidateEvidenceReadback, WorkspaceOperationReceipt,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::Path,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

pub async fn verify_artifact(
    root: &Path,
    path: &Path,
    digest: &str,
    size: i64,
) -> anyhow::Result<()> {
    static WORKERS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let permit = WORKERS
        .get_or_init(|| Arc::new(Semaphore::new(2)))
        .clone()
        .try_acquire_owned()
        .context("artifact observation capacity unavailable")?;
    let root = root.to_owned();
    let path = path.to_owned();
    let digest = digest.to_owned();
    let deadline = Instant::now() + Duration::from_secs(3);
    let worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        ensure!(
            (0..=32 * 1024 * 1024).contains(&size),
            "artifact exceeds observation bound"
        );
        ensure!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid artifact digest"
        );
        for target in [&root, &path] {
            for ancestor in target.ancestors() {
                let meta = fs::symlink_metadata(ancestor)?;
                ensure!(
                    !meta.file_type().is_symlink(),
                    "artifact path contains link"
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(
                        meta.file_attributes() & 0x400 == 0,
                        "artifact path contains reparse point"
                    );
                }
            }
        }
        let root = root.canonicalize()?;
        let path = path.canonicalize()?;
        ensure!(
            path.starts_with(&root) && path != root,
            "artifact path escapes owner root"
        );
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() == size as u64,
            "artifact size/type mismatch"
        );
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        let mut count = 0u64;
        loop {
            ensure!(
                Instant::now() < deadline,
                "artifact observation deadline exceeded"
            );
            let length = file.read(&mut buffer)?;
            if length == 0 {
                break;
            }
            count += length as u64;
            ensure!(count <= size as u64, "artifact changed during observation");
            hash.update(&buffer[..length]);
        }
        ensure!(
            count == size as u64 && format!("{:x}", hash.finalize()) == digest,
            "artifact digest mismatch"
        );
        Ok(())
    });
    tokio::time::timeout(Duration::from_secs(3), worker)
        .await
        .context("artifact observation timed out")??
}


/// The caller authorizes the exact retained receipt before observing its candidate.
pub(crate) async fn observe(
    git_root: &Path,
    artifact_root: &Path,
    tx: &mut sqlx::PgConnection,
    receipt: WorkspaceOperationReceipt,
) -> Result<CandidateEvidenceReadback, ApiError> {
    let project = receipt.project_id;
    let pipeline = ledger::candidate_pipeline(tx, &receipt)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("original pipeline identity unavailable"))?;
    let lease = ledger::lease_observation(tx, project, receipt.request.lease_id, false)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("original lease identity unavailable"))?;
    if lease.attempt_id != receipt.request.attempt_id
        || lease.generation != receipt.request.workspace_generation
        || lease.current_generation != lease.generation
        || pipeline.commit_sha.as_deref() != Some(&receipt.request.source_commit)
    {
        return Err(ApiError::conflict(
            "original candidate attempt, generation or SHA superseded",
        ));
    }
    let mut blockers = vec![
        "tracker_admission_unavailable".into(),
        "tracker_workspace_binding_unavailable".into(),
        "candidate_write_authority_unavailable".into(),
        "served_deployment_identity_unavailable".into(),
        "health_evidence_unavailable".into(),
        "acceptance_evidence_unavailable".into(),
        "confirmed_rollback_version_unavailable".into(),
    ];
    let mut candidate_observed = true;
    let observed_at = Utc::now();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let repository = crate::git_host::validate_repo_name(&pipeline.repository_name)
        .map_err(ApiError::bad_request)?;
    let repository = git_root.join(format!("{repository}.git"));
    let config = tokio::time::timeout(
        Duration::from_secs(3),
        crate::runner_workspace::preparation::repository_pipeline_config(
            &repository,
            &receipt.request.source_commit,
        ),
    )
    .await;
    let config_valid = pipeline.config_source.as_deref() == Some("repository")
        && pipeline.resolved_commit_sha.as_deref() == Some(&receipt.request.source_commit)
        && config.as_ref().is_ok_and(|result| {
            result.as_ref().is_ok_and(|bytes| {
                pipeline
                    .raw_config
                    .as_ref()
                    .is_some_and(|raw| bytes == raw.as_bytes())
                    && pipeline
                        .config_sha256
                        .as_ref()
                        .is_some_and(|hash| *hash == format!("{:x}", Sha256::digest(bytes)))
            })
        })
        && pipeline
            .plan
            .as_ref()
            .and_then(|plan| serde_json::to_vec(plan).ok())
            .is_some_and(|bytes| {
                pipeline
                    .plan_sha256
                    .as_ref()
                    .is_some_and(|hash| *hash == format!("{:x}", Sha256::digest(bytes)))
            });
    if !config_valid {
        candidate_observed = false;
        blockers.push("exact_repository_pipeline_config_unverified".into());
    }
    let jobs = ledger::candidate_jobs(tx, pipeline.pipeline_id)
        .await
        .map_err(ApiError::internal)?;
    if pipeline.status != "success"
        || pipeline.finished_at.is_none()
        || jobs.is_empty()
        || jobs.len() > 1000
        || jobs
            .iter()
            .any(|j| !j.terminal_acknowledged || !j.artifacts_complete)
    {
        candidate_observed = false;
        blockers.push("pipeline_gates_or_completion_ack_unverified".into());
    }
    let rows = ledger::candidate_artifacts(tx, pipeline.pipeline_id)
        .await
        .map_err(ApiError::internal)?;
    let mut artifacts = Vec::new();
    let mut artifacts_valid = !rows.is_empty() && rows.len() <= 32;
    let mut total = 0i64;
    for row in rows.iter().take(32) {
        let Some(attempt) = row.attempt_id else {
            artifacts_valid = false;
            continue;
        };
        let Some(hash) = &row.sha256 else {
            artifacts_valid = false;
            continue;
        };
        total = total.saturating_add(row.size_bytes.max(0));
        if !row.retained
            || std::time::Instant::now() >= deadline
            || total > 128 * 1024 * 1024
            || !jobs.iter().any(|job| {
                job.job_id == row.job_id
                    && job.attempt_id == Some(attempt)
                    && job.terminal_acknowledged
            })
            || !tokio::time::timeout(
                deadline.saturating_duration_since(std::time::Instant::now()),
                verify_artifact(
                    artifact_root,
                    std::path::Path::new(&row.storage_path),
                    hash,
                    row.size_bytes,
                ),
            )
            .await
            .is_ok_and(|result| result.is_ok())
        {
            artifacts_valid = false;
            continue;
        }
        artifacts.push(CandidateArtifactEvidence {
            artifact_id: row.artifact_id,
            job_id: row.job_id,
            attempt_id: attempt,
            sha256: hash.clone(),
            size_bytes: row.size_bytes,
        });
    }
    if !artifacts_valid {
        candidate_observed = false;
        blockers.push("attempt_artifact_bytes_unverified".into());
    }
    let result = CandidateEvidenceReadback {
        schema: "forge/candidate-evidence-readback/v1".into(),
        source_commit: receipt.request.source_commit.clone(),
        operation_receipt: receipt,
        pipeline_id: pipeline.pipeline_id,
        observed_at,
        config_sha256: pipeline.config_sha256,
        plan_sha256: pipeline.plan_sha256,
        candidate_observed,
        artifacts,
        blockers,
        dispatch_allowed: false,
        deployment_verified: false,
        acceptance_verified: false,
    };
    Ok(result)
}
