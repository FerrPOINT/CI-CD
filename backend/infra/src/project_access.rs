//! PostgreSQL ownership and membership lookups for project-scoped access.

use cicd_app::Role;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectResource {
    Project(Uuid),
    Pipeline(Uuid),
    Job(Uuid),
    Artifact(Uuid),
    Secret(Uuid),
    Environment(Uuid),
    Deployment(Uuid),
    Schedule(Uuid),
    Webhook(Uuid),
    OutboxDelivery(Uuid),
    DevelopmentWorkspace(Uuid),
}

pub async fn repository_in_view(
    snapshot: &mut PgConnection,
    repository_id: Uuid,
    allowed_groups: &[Uuid],
    (view_groups, view_repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
) -> Result<bool, sqlx::Error> {
    let predicate = view_repository_predicate(3, 4);
    sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT 1 FROM repository_catalog r
            WHERE r.id=$1 AND r.group_id=ANY($2::uuid[]) AND {predicate})"
    ))
    .bind(repository_id)
    .bind(allowed_groups)
    .bind(view_groups)
    .bind(view_repositories)
    .fetch_one(snapshot)
    .await
}

pub async fn project_for_resource(
    pool: &PgPool,
    resource: ProjectResource,
) -> Result<Option<Uuid>, sqlx::Error> {
    match resource {
        ProjectResource::Project(id) => Ok(Some(id)),
        ProjectResource::Pipeline(id) => {
            sqlx::query_scalar("SELECT project_id FROM pipelines WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
        ProjectResource::Job(id) => sqlx::query_scalar(
            "SELECT p.project_id FROM jobs j \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             WHERE j.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await,
        ProjectResource::Artifact(id) => sqlx::query_scalar(
            "SELECT p.project_id FROM artifacts a \
             JOIN jobs j ON j.id = a.job_id \
             JOIN stages s ON s.id = j.stage_id \
             JOIN pipelines p ON p.id = s.pipeline_id \
             WHERE a.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await,
        ProjectResource::Secret(id) => {
            sqlx::query_scalar("SELECT project_id FROM project_secrets WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
        ProjectResource::Environment(id) => {
            sqlx::query_scalar("SELECT project_id FROM environments WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
        ProjectResource::Deployment(id) => sqlx::query_scalar(
            "SELECT e.project_id FROM deployments d \
             JOIN environments e ON e.id = d.environment_id \
             WHERE d.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await,
        ProjectResource::Schedule(id) => {
            sqlx::query_scalar("SELECT project_id FROM schedules WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
        ProjectResource::Webhook(id) => {
            sqlx::query_scalar("SELECT project_id FROM webhooks WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
        ProjectResource::DevelopmentWorkspace(id) => {
            sqlx::query_scalar("SELECT project_id FROM development_workspaces WHERE id=$1")
                .bind(id)
                .fetch_optional(pool)
                .await
        }
        ProjectResource::OutboxDelivery(id) => sqlx::query_scalar(
            "SELECT COALESCE( \
                m.project_id, \
                CASE WHEN m.payload->>'project_id' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN (m.payload->>'project_id')::uuid END, \
                CASE WHEN e.payload->>'project_id' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN (e.payload->>'project_id')::uuid END, \
                p.project_id \
            ) \
             FROM outbox_messages m \
             JOIN domain_events e ON e.id = m.event_id \
             LEFT JOIN pipelines p ON p.id = e.aggregate_id AND e.aggregate_type = 'pipeline' \
             WHERE m.id = $1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await,
    }
}

pub async fn project_repository_storage(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let storage = sqlx::query_scalar(
        "SELECT r.storage_name FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(storage.flatten())
}

pub async fn repository_linked_to_project(
    pool: &PgPool,
    repo: &str,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1 AND r.storage_name=$2)",
    )
    .bind(project_id)
    .bind(repo)
    .fetch_one(pool)
    .await
}

pub async fn project_membership_role(
    pool: &PgPool,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<Option<Role>, sqlx::Error> {
    let role = sqlx::query_scalar::<_, String>(
        "SELECT role FROM project_memberships WHERE user_id = $1 AND project_id = $2",
    )
    .bind(user_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(role.and_then(|value| Role::parse(&value)))
}

pub async fn repository_membership_allows(
    pool: &PgPool,
    storage: &str,
    user_id: Uuid,
    min_role: Role,
    token_project_id: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let roles = sqlx::query_scalar::<_, String>(
        "SELECT m.role FROM projects p JOIN project_memberships m ON m.project_id=p.id JOIN repository_catalog r ON r.id=p.repository_id WHERE r.storage_name=$1 AND m.user_id=$2 AND ($3::uuid IS NULL OR p.id=$3)",
    )
    .bind(storage)
    .bind(user_id)
    .bind(token_project_id)
    .fetch_all(pool)
    .await?;
    Ok(roles
        .iter()
        .filter_map(|role| Role::parse(role))
        .any(|role| role >= min_role))
}

/// SQL predicate with explicit parameter positions for paired group / repository
/// references. The surrounding query must expose repository_catalog as r.
pub fn view_repository_predicate(groups: usize, repositories: usize) -> String {
    format!(
        "(${groups}::uuid[] IS NULL OR EXISTS (
        SELECT 1 FROM unnest(${groups}::uuid[],${repositories}::uuid[]) AS view_repo(group_id,id)
        WHERE view_repo.group_id=r.group_id AND view_repo.id=r.id
    ))"
    )
}

pub fn candidate_space_predicate(alias: &str, registries: usize) -> String {
    let spaces = registries + 1;
    format!(
        "(${registries}::uuid[] IS NULL OR ({alias}.registry_instance_id,{alias}.space_id) IN
            (SELECT * FROM unnest(${registries}::uuid[],${spaces}::uuid[])))"
    )
}
