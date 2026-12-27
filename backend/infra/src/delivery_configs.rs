//! PostgreSQL ownership for delivery configurations and immutable push decisions.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Executor, PgConnection, PgPool, Postgres};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Serialize, Deserialize, sqlx::FromRow, utoipa::ToSchema)]
pub struct DeliveryConfig {
    pub id: Uuid,
    pub name: String,
    pub repository_id: Option<Uuid>,
    #[sqlx(default)]
    #[serde(default)]
    pub repository_name: Option<String>,
    pub repository_url: String,
    pub default_branch: String,
    pub max_running_jobs: Option<i32>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}
#[derive(Serialize, utoipa::ToSchema)]
pub struct ConfigPage {
    pub items: Vec<DeliveryConfig>,
    pub total: i64,
}
/// Retry reuses the push decision even when policy has changed.
pub async fn push_decision(
    pool: &sqlx::PgPool,
    repository: Uuid,
    key: Option<&str>,
    reference: Option<&str>,
) -> Result<Option<Uuid>, sqlx::Error> {
    if let Some(key) = key {
        sqlx::query("INSERT INTO repository_push_operations(repository_id,trigger_key,configuration_id) VALUES($1,$2,(SELECT configuration_id FROM repository_push_configs WHERE repository_id=$1 AND (cardinality(refs)=0 OR $3=ANY(refs)))) ON CONFLICT DO NOTHING")
            .bind(repository).bind(key).bind(reference).execute(pool).await?;
        return sqlx::query_scalar("SELECT configuration_id FROM repository_push_operations WHERE repository_id=$1 AND trigger_key=$2")
            .bind(repository).bind(key).fetch_one(pool).await;
    }
    sqlx::query_scalar(
        "SELECT configuration_id FROM repository_push_configs WHERE repository_id=$1 AND (cardinality(refs)=0 OR $2=ANY(refs))",
    )
    .bind(repository)
    .bind(reference)
    .fetch_optional(pool)
    .await

    .map(Option::flatten)
}
const CONFIGURATION_VISIBILITY: &str = "($2
    OR EXISTS(SELECT 1 FROM project_memberships m WHERE m.project_id=p.id AND m.user_id=$3)
    OR EXISTS(SELECT 1 FROM tenant_memberships tm JOIN tenants t ON t.id=tm.tenant_id
              WHERE tm.tenant_id=p.tenant_id AND tm.user_id=$3 AND t.status='active')
    OR EXISTS(SELECT 1 FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id
              WHERE r.id=p.repository_id))";

pub async fn configuration_visible(
    pool: &sqlx::PgPool,
    id: Uuid,
    admin: bool,
    actor: Uuid,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM projects p WHERE p.id=$1 AND {CONFIGURATION_VISIBILITY})"
    );
    sqlx::query_scalar(&sql)
        .bind(id)
        .bind(admin)
        .bind(actor)
        .fetch_one(pool)
        .await
}

pub async fn get_visible(
    pool: &PgPool,
    id: Uuid,
    admin: bool,
    actor: Uuid,
) -> Result<Option<DeliveryConfig>, sqlx::Error> {
    let sql = format!(
        "SELECT p.id,p.name,p.repository_id,p.repository_url,p.default_branch,p.max_running_jobs,p.created_at,
                COALESCE(g.slug||'/'||r.slug,r.slug) AS repository_name
         FROM projects p
         LEFT JOIN repository_catalog r ON r.id=p.repository_id
         LEFT JOIN git_groups g ON g.id=r.group_id
         WHERE p.id=$1 AND {CONFIGURATION_VISIBILITY}"
    );
    sqlx::query_as(&sql)
        .bind(id)
        .bind(admin)
        .bind(actor)
        .fetch_optional(pool)
        .await
}

pub async fn readback(
    pool: &PgPool,
    operation: Uuid,
    repository: Uuid,
    actor: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT readback FROM delivery_configuration_operations WHERE operation_id=$1 AND repository_id=$2 AND actor_id=$3").bind(operation).bind(repository).bind(actor).fetch_optional(pool).await
}

pub async fn repository_group_state(
    connection: &mut PgConnection,
    repository: Uuid,
) -> Result<Option<(Option<Uuid>, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.group_id,forge_effective_group_state(r.group_id) AS state
         FROM repository_catalog r WHERE r.id=$1",
    )
    .bind(repository)
    .fetch_optional(connection)
    .await
}

pub async fn connect_repository(
    connection: &mut PgConnection,
    configuration: Uuid,
    repository: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE projects SET repository_id=$2 WHERE id=$1
         AND (repository_id IS NULL OR repository_id=$2)",
    )
    .bind(configuration)
    .bind(repository)
    .execute(connection)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub struct ConfigFilters<'a> {
    pub repository: Option<Uuid>,
    pub unbound: bool,
    pub search: &'a str,
    pub registry: Option<Uuid>,
    pub namespace: Option<Uuid>,
    pub managed: bool,
}

pub struct ConfigVisibility<'a> {
    pub admin: bool,
    pub user: Uuid,
    pub groups: &'a [Uuid],
    pub scoped: bool,
    pub bindings: (Option<&'a [Uuid]>, Option<&'a [Uuid]>),
}

const FILTERS: &str = " FROM projects p
        LEFT JOIN repository_catalog r ON r.id=p.repository_id
        LEFT JOIN git_groups g ON g.id=r.group_id
        LEFT JOIN forge_space_catalog c ON c.group_id=g.id
        WHERE ($1::uuid IS NULL OR p.repository_id=$1)
          AND (NOT $2 OR p.repository_id IS NULL)
          AND position(lower($3) in lower(p.name))>0
          AND ($4::uuid IS NULL OR (c.registry_instance_id=$4 AND c.space_id=$5))
          AND (NOT $6 OR c.group_id IS NOT NULL)";

macro_rules! bind_filters {
    ($filters:expr, $statement:expr) => {
        $statement
            .bind($filters.repository)
            .bind($filters.unbound)
            .bind($filters.search)
            .bind($filters.registry)
            .bind($filters.namespace)
            .bind($filters.managed)
    };
}

pub async fn repository_candidates<'e>(
    db: impl Executor<'e, Database = Postgres>,
    filters: &ConfigFilters<'_>,
    (registries, spaces): (Option<&[Uuid]>, Option<&[Uuid]>),
    limit: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let space_filter = crate::project_access::candidate_space_predicate("c", 7);
    let sql =
        format!("SELECT DISTINCT r.id {FILTERS} AND r.id IS NOT NULL AND {space_filter} LIMIT $9");
    bind_filters!(filters, sqlx::query_scalar(&sql))
        .bind(registries)
        .bind(spaces)
        .bind(limit)
        .fetch_all(db)
        .await
}

pub async fn page(
    connection: &mut PgConnection,
    filters: &ConfigFilters<'_>,
    visibility: ConfigVisibility<'_>,
    limit: i64,
    offset: i64,
) -> Result<ConfigPage, sqlx::Error> {
    let filter = format!("{FILTERS}
          AND (c.group_id=ANY($9::uuid[]) OR (c.group_id IS NULL AND NOT coalesce(g.namespace_managed,false)
            AND ($7 OR EXISTS(SELECT 1 FROM project_memberships m WHERE m.project_id=p.id AND m.user_id=$8)
              OR EXISTS(SELECT 1 FROM tenant_memberships tm JOIN tenants t ON t.id=tm.tenant_id
                        WHERE tm.tenant_id=p.tenant_id AND tm.user_id=$8 AND t.status='active'))))
          AND (NOT $10 OR c.group_id=ANY($9::uuid[]))
          AND {}", crate::project_access::view_repository_predicate(11,12));
    let count_sql = format!("SELECT count(*){filter}");
    let total = bind_filters!(filters, sqlx::query_scalar(&count_sql))
        .bind(visibility.admin)
        .bind(visibility.user)
        .bind(visibility.groups)
        .bind(visibility.scoped)
        .bind(visibility.bindings.0)
        .bind(visibility.bindings.1)
        .fetch_one(&mut *connection)
        .await?;
    let sql = format!(
        "SELECT p.id,p.name,p.repository_id,p.repository_url,p.default_branch,p.max_running_jobs,p.created_at,COALESCE(g.slug||'/'||r.slug,r.slug) AS repository_name{filter} ORDER BY p.name,p.id LIMIT $13 OFFSET $14"
    );
    let items = bind_filters!(filters, sqlx::query_as(&sql))
        .bind(visibility.admin)
        .bind(visibility.user)
        .bind(visibility.groups)
        .bind(visibility.scoped)
        .bind(visibility.bindings.0)
        .bind(visibility.bindings.1)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *connection)
        .await?;
    Ok(ConfigPage { items, total })
}

#[derive(sqlx::FromRow)]
pub struct CreateOperation {
    pub repository_id: Uuid,
    pub actor_id: Uuid,
    pub payload: Value,
    pub readback: Value,
}

pub async fn lock_and_load_operation(
    connection: &mut PgConnection,
    operation: Uuid,
) -> Result<Option<CreateOperation>, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,5))")
        .bind(operation.to_string())
        .execute(&mut *connection)
        .await?;
    sqlx::query_as("SELECT repository_id,actor_id,payload,readback FROM delivery_configuration_operations WHERE operation_id=$1").bind(operation).fetch_optional(connection).await
}

#[derive(sqlx::FromRow)]
pub struct ReadyRepository {
    pub kind: String,
    pub external_url: Option<String>,
    pub slug: String,
    pub group_slug: String,
}

pub async fn ready_repository(
    connection: &mut PgConnection,
    repository: Uuid,
) -> Result<Option<ReadyRepository>, sqlx::Error> {
    sqlx::query_as("SELECT r.kind,r.external_url,r.slug,g.slug AS group_slug FROM repository_catalog r JOIN git_groups g ON g.id=r.group_id WHERE r.id=$1 AND r.ready").bind(repository).fetch_optional(connection).await
}

pub struct NewConfiguration<'a> {
    pub configuration: Uuid,
    pub repository: Uuid,
    pub actor: Uuid,
    pub name: &'a str,
    pub url: &'a str,
    pub branch: &'a str,
}

pub async fn insert_configuration(
    connection: &mut PgConnection,
    input: NewConfiguration<'_>,
) -> Result<DeliveryConfig, sqlx::Error> {
    let result = sqlx::query_as("INSERT INTO projects(id,name,repository_id,repository_url,default_branch) VALUES($1,$2,$3,$4,$5) RETURNING id,name,repository_id,repository_url,default_branch,max_running_jobs,created_at")
        .bind(input.configuration).bind(input.name).bind(input.repository).bind(input.url).bind(input.branch)
        .fetch_one(&mut *connection).await?;
    sqlx::query("INSERT INTO project_memberships(project_id,user_id,role) VALUES($1,$2,'maintainer') ON CONFLICT DO NOTHING").bind(input.configuration).bind(input.actor).execute(connection).await?;
    Ok(result)
}

pub async fn record_operation(
    connection: &mut PgConnection,
    operation: Uuid,
    repository: Uuid,
    actor: Uuid,
    payload: Value,
    configuration: Uuid,
    readback: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO delivery_configuration_operations(operation_id,repository_id,actor_id,payload,configuration_id,readback) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(operation).bind(repository).bind(actor).bind(payload).bind(configuration).bind(readback)
        .execute(connection).await?;
    Ok(())
}

pub async fn push_policy(
    pool: &PgPool,
    repository: Uuid,
) -> Result<Option<(Option<Uuid>, Vec<String>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT configuration_id,refs FROM repository_push_configs WHERE repository_id=$1",
    )
    .bind(repository)
    .fetch_optional(pool)
    .await
}

pub async fn set_push_policy(
    connection: &mut PgConnection,
    repository: Uuid,
    configuration: Option<Uuid>,
    refs: Option<&[String]>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO repository_push_configs(repository_id,configuration_id,refs) VALUES($1,$2,COALESCE($3,'{}')) ON CONFLICT(repository_id) DO UPDATE SET configuration_id=EXCLUDED.configuration_id,refs=COALESCE($3,repository_push_configs.refs)").bind(repository).bind(configuration).bind(refs).execute(connection).await?;
    Ok(())
}
