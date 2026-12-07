use std::io::Read;

use cicd_app::architecture_reports::REPORT_NAME;
use cicd_infra::reports::architecture as snapshots;
use sqlx::PgPool;

use crate::config::ArtifactsConfig;

enum ReadReportError {
    Unreadable,
    InvalidContent,
}

fn read_report(
    config: &ArtifactsConfig,
    path: &str,
    sha256: &str,
) -> Result<Vec<u8>, ReadReportError> {
    let path = crate::platform::contained_artifact_path(config, path)
        .map_err(|_| ReadReportError::Unreadable)?;
    let cap = crate::body_limits::ARTIFACT_UPLOAD_BYTES;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(cap as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| ReadReportError::Unreadable)?;
    if bytes.is_empty() || bytes.len() > cap || crate::platform::sha256_bytes(&bytes) != sha256 {
        return Err(ReadReportError::InvalidContent);
    }
    Ok(bytes)
}

pub(crate) async fn publish_completed(
    pool: &PgPool,
    config: &ArtifactsConfig,
) -> Result<(), sqlx::Error> {
    for (project, scan) in snapshots::ready_to_publish(pool).await? {
        let artifacts = snapshots::artifacts(pool, scan, REPORT_NAME).await?;
        if artifacts.is_empty() || artifacts.iter().any(|entry| !entry.acknowledged) {
            continue;
        }
        let config = config.clone();
        let reports = tokio::task::spawn_blocking(move || {
            artifacts
                .into_iter()
                .map(|artifact| {
                    let path = artifact
                        .storage_path
                        .ok_or(ReadReportError::InvalidContent)?;
                    let hash = artifact.sha256.ok_or(ReadReportError::InvalidContent)?;
                    read_report(&config, &path, &hash)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .await;
        match reports {
            Ok(Ok(reports)) => match snapshots::publish(pool, project, scan, &reports).await {
                Ok(_) | Err(snapshots::Error::PublicationConflict | snapshots::Error::NotFound) => {
                }
                Err(snapshots::Error::Invalid(_)) => {
                    snapshots::publication_failed(pool, scan, "invalid_architecture_reports")
                        .await?;
                }
                Err(snapshots::Error::Database(error)) => return Err(error),
                Err(snapshots::Error::RequestConflict) => {
                    unreachable!("publication does not reserve requests")
                }
            },
            Ok(Err(ReadReportError::InvalidContent)) => {
                snapshots::publication_failed(pool, scan, "invalid_architecture_artifact").await?;
            }
            Ok(Err(ReadReportError::Unreadable)) | Err(_) => {
                tracing::warn!(%scan, "Architecture artifact read unavailable; publication will retry");
            }
        }
    }
    Ok(())
}
