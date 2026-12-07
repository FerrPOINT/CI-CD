use crate::{api::ApiError, pipeline_authority::Origin};
use cicd_app::architecture_reports::{PLAN_SOURCE, REPORT_NAME, ScanInput};
use cicd_infra::reports::architecture as snapshots;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::{build_pipeline_plan_snapshot, parse_pipeline_config, store};

pub(crate) struct Source {
    pub(crate) project_id: Uuid,
    pub(crate) input: ScanInput,
}

fn recipe(image: &str, input: &ScanInput) -> String {
    json!({
        "version": 1,
        "jobs": { "architecture-scan": {
            "image": image,
            "commands": [format!(
                "pdlc-project-architecture --repository . --repository-id {} --commit \"$CICD_COMMIT_SHA\" > {REPORT_NAME}",
                input.repository_id
            )],
            "artifacts": {"paths": [REPORT_NAME]},
        } },
    })
    .to_string()
}

pub(crate) async fn enqueue(
    pool: &PgPool,
    project: Uuid,
    origin: Origin,
    key: Uuid,
    image: &str,
    sources: Vec<Source>,
) -> Result<snapshots::Reservation, ApiError> {
    if !crate::execution::kubernetes::digest_image(image) {
        return Err(ApiError::service_unavailable(
            "architecture_scanner_image_not_pinned",
        ));
    }
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    origin.bind(&mut tx).await?;
    let request = snapshots::reserve(
        &mut tx,
        project,
        origin.subject(),
        key,
        sources.iter().map(|source| source.input.clone()).collect(),
    )
    .await
    .map_err(snapshot_error)?;
    if !request.replayed {
        for source in sources {
            let raw = recipe(image, &source.input);
            let config = parse_pipeline_config(Some(&raw)).map_err(|error| {
                ApiError::conflict(format!("Invalid architecture scanner recipe: {error}"))
            })?;
            let commit = &source.input.commit;
            let plan =
                build_pipeline_plan_snapshot(commit, Some(commit), PLAN_SOURCE, raw, &config);
            let pipeline = store::insert_pipeline(
                &mut tx,
                source.project_id,
                commit,
                Some(commit),
                &json!({}),
            )
            .await
            .map_err(ApiError::internal)?;
            crate::pipeline_authority::record(&mut tx, pipeline.id, Some(origin), false).await?;
            store::insert_plan(&mut tx, pipeline.id, &plan)
                .await
                .map_err(ApiError::internal)?;
            snapshots::bind_pipeline(&mut tx, request.id, &source.input, pipeline.id)
                .await
                .map_err(snapshot_error)?;
            store::insert_initial_jobs(&mut tx, pipeline.id, &config.stages)
                .await
                .map_err(ApiError::internal)?;
        }
    }
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(request)
}

pub(crate) fn snapshot_error(error: snapshots::Error) -> ApiError {
    match error {
        snapshots::Error::Database(error) => ApiError::internal(error),
        snapshots::Error::NotFound => ApiError::not_found(),
        snapshots::Error::Invalid(error) => ApiError::bad_request(error.to_string()),
        other => ApiError::conflict(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanner_plan_runs_only_the_fixed_job_and_collects_one_report() {
        let input = ScanInput {
            repository_id: Uuid::from_u128(1),
            commit: "a".repeat(40),
        };
        let image = format!(
            "registry.example.test/base/scanner@sha256:{}",
            "b".repeat(64)
        );
        let raw = recipe(&image, &input);
        let config = parse_pipeline_config(Some(&raw)).unwrap();
        let snapshot = build_pipeline_plan_snapshot(
            &input.commit,
            Some(&input.commit),
            PLAN_SOURCE,
            raw,
            &config,
        );
        assert_eq!(snapshot.config_source, PLAN_SOURCE);
        let [stage] = config.stages.as_slice() else {
            panic!("expected one stage")
        };
        let [job] = stage.jobs.as_slice() else {
            panic!("expected one job")
        };
        assert_eq!(job.image, image);
        assert_eq!(job.artifact_paths, [REPORT_NAME]);
        assert!(job.required_secrets.is_empty() && job.required_tags.is_empty() && !job.manual);
        assert!(job.command.contains("\"$CICD_COMMIT_SHA\""));
        assert!(job.command.contains(&input.repository_id.to_string()));
    }
}
