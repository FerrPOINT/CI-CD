//! Forge owns Git groups and its confirmed resource projection.
use crate::api::{ApiError, AppState};
use axum::{extract::Request, middleware::Next, response::Response};
use pdlc_shared::resource_context::NamespaceRef;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

pub fn registered_machine(subject: &str) -> bool {
    [
        "CICD_NAMESPACE__OWNER_SUBJECTS",
        "CICD_NAMESPACE__READER_SUBJECTS",
        "CICD_IDENTITY_DELETION_COORDINATOR_SUBJECTS",
    ]
    .iter()
    .any(|key| {
        std::env::var(key)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .any(|s| !s.is_empty() && s == subject)
    })
}
pub async fn reader_auth(req: Request, next: Next) -> Result<Response, ApiError> {
    let token = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(ApiError::unauthorized)?;
    let verified = crate::central_auth::try_verified_central(token)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    if verified.subject_kind != pdlc_auth_core::service_bridge::VerifiedSubjectKind::Service
        || crate::delegated_credentials::has_grant(&verified.context)
    {
        return Err(ApiError::forbidden());
    }
    let registered = std::env::var("CICD_NAMESPACE__READER_SUBJECTS").unwrap_or_default();
    let reader = pdlc_auth_core::service_bridge::RegisteredSpaceReader::verified_machine(
        verified,
        "ci-cd",
        &registered,
    )
    .map_err(|_| ApiError::forbidden())?;
    let response = next.run(req).await;
    if !reader.is_for("ci-cd") {
        return Err(ApiError::forbidden());
    }
    Ok(response)
}
#[derive(Debug, thiserror::Error)]
pub enum ProjectionError {
    #[error("namespace_projection_missing")]
    Missing,
    #[error("invalid_namespace_projection")]
    Invalid,
    #[error(transparent)]
    Configuration(#[from] crate::space_owner::OwnerConfigError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub async fn binding(pool: &PgPool, id: Uuid) -> Result<Option<NamespaceRef>, ProjectionError> {
    binding_on(pool, id).await
}

pub async fn binding_on<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    id: Uuid,
) -> Result<Option<NamespaceRef>, ProjectionError> {
    Ok(bindings_on(executor, &[id]).await?.remove(&id))
}

pub(crate) async fn bindings_on<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, NamespaceRef>, ProjectionError> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows = sqlx::query(
        "SELECT g.id,g.namespace_managed,c.registry_instance_id,c.space_id,
                c.command->>'participant_instance_id' AS participant_instance_id
         FROM git_groups g LEFT JOIN forge_space_catalog c ON c.group_id=g.id WHERE g.id=ANY($1)",
    )
    .bind(ids)
    .fetch_all(executor)
    .await?;
    let mut bindings = std::collections::HashMap::new();
    for row in rows {
        let registry: Option<Uuid> = row.get("registry_instance_id");
        let space: Option<Uuid> = row.get("space_id");
        let managed: bool = row.get("namespace_managed");
        match (registry, space, managed) {
            (None, None, false) => {}
            (Some(registry), Some(space), true) => {
                let owner =
                    confirm_space_owner(registry, space, row.get("participant_instance_id"))?;
                bindings.insert(row.get("id"), owner);
            }
            _ => return Err(ProjectionError::Missing),
        }
    }
    Ok(bindings)
}

/// Validate the installation and space before returning a catalog identity.
pub(crate) fn confirm_space_owner(
    registry: Uuid,
    space: Uuid,
    participant: Option<String>,
) -> Result<NamespaceRef, ProjectionError> {
    let expected_registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let instance = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")?;
    if registry != expected_registry
        || space.is_nil()
        || participant
            .as_deref()
            .and_then(|id| id.parse::<Uuid>().ok())
            != Some(instance)
    {
        return Err(ProjectionError::Invalid);
    }
    Ok(NamespaceRef {
        registry_instance_id: registry,
        namespace_id: space,
    })
}

/// Quiescence requires accepted execution receipts. Clock expiry and a terminal
/// status written by reconciliation cannot acknowledge an executed attempt.
pub async fn confirmed_group_drain_on<'e, E>(executor: E, group: Uuid) -> Result<bool, ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query_scalar(
        r#"SELECT NOT EXISTS (
          SELECT 1 FROM jobs j
          JOIN stages s ON s.id=j.stage_id
          JOIN pipelines pl ON pl.id=s.pipeline_id
          JOIN projects p ON p.id=pl.project_id
          JOIN repository_catalog r ON r.id=p.repository_id
          WHERE r.group_id=$1 AND (
            j.status='running'
            OR (j.started_at IS NOT NULL AND NOT EXISTS (
              SELECT 1 FROM job_leases l WHERE l.job_id=j.id
                AND l.completion_received_at IS NOT NULL
                AND l.terminal_status=j.status
                AND l.lease_status IN ('completed','canceled')
            ))
            OR EXISTS (
              SELECT 1 FROM execution_attempts a WHERE a.job_id=j.id AND (
                a.status='running'
                OR (a.started_at IS NOT NULL AND NOT EXISTS (
                  SELECT 1 FROM job_leases l WHERE l.attempt_id=a.id
                    AND l.completion_received_at IS NOT NULL
                    AND l.terminal_status=a.status
                    AND l.lease_status IN ('completed','canceled')
                ))
              )
            )
            OR EXISTS (
              SELECT 1 FROM job_leases l WHERE l.job_id=j.id
                AND l.completion_received_at IS NULL
                AND NOT (
                  l.lease_status='canceled' AND l.acknowledged_at IS NULL
                  AND NOT EXISTS (
                    SELECT 1 FROM execution_attempts a
                    WHERE a.id=l.attempt_id AND (a.started_at IS NOT NULL OR a.status='running')
                  )
                )
            )
          )
        )"#,
    )
    .bind(group)
    .fetch_one(executor)
    .await
    .map_err(ApiError::internal)
}
pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug.starts_with(|c: char| c.is_ascii_lowercase())
        && !slug.ends_with('-')
        && !slug.contains("--")
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}
pub fn routes() -> axum::Router<Arc<AppState>> {
    crate::space_owner::routes()
        .merge(crate::source_provision::routes())
        .merge(
            axum::Router::new()
                .route(
                    "/api/v1/namespace-repositories/{id}",
                    axum::routing::get(crate::repository_catalog::verified_repository),
                )
                .route(
                    "/api/v1/namespace-repositories/{id}/source",
                    axum::routing::get(crate::repository_catalog::verified_repository_source),
                )
                .route(
                    "/api/v2/spaces/{registry}/{space}/repositories",
                    axum::routing::get(crate::repository_catalog::verified_repositories),
                )
                .route(
                    "/api/v2/spaces/{registry}/{space}/task-evidence/{tracker}/{task}",
                    axum::routing::get(crate::task_links::evidence),
                )
                .route(
                    "/api/v2/spaces/{registry}/{space}/task-deployments/{tracker}/{task}",
                    axum::routing::get(crate::task_links::deployment_evidence),
                )
                .route_layer(axum::middleware::from_fn(reader_auth)),
        )
}
