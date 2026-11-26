//! CI configurations retain legacy project IDs; repository identity owns checkout.
use crate::api::{ApiError, AppState, authz_mw::VerifiedRequestIdentity};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::sync::Arc;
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
    pub created_at: DateTime<Utc>,
}
#[derive(Serialize, utoipa::ToSchema)]
pub struct ConfigPage {
    pub items: Vec<DeliveryConfig>,
    pub total: i64,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateConfig {
    pub operation_id: Uuid,
    pub name: String,
    pub default_branch: String,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PushConfig {
    pub configuration_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs: Option<Vec<String>>,
}
#[derive(Default, Deserialize, utoipa::IntoParams)]
pub struct ConfigQuery {
    pub view_spaces: Option<String>,
    pub view_projects: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub unbound: Option<bool>,
    pub managed: Option<bool>,
    pub registry_instance_id: Option<Uuid>,
    pub namespace_id: Option<Uuid>,
}
/// Capture the push decision before execution; retry keeps that choice even after a policy edit.
pub async fn push_decision(
    pool: &sqlx::PgPool,
    repository: Uuid,
    key: Option<&str>,
) -> Result<Option<Uuid>, ApiError> {
    push_decision_for_ref(pool, repository, key, None).await
}

pub async fn push_decision_for_ref(
    pool: &sqlx::PgPool,
    repository: Uuid,
    key: Option<&str>,
    reference: Option<&str>,
) -> Result<Option<Uuid>, ApiError> {
    if let Some(key) = key {
        sqlx::query("INSERT INTO repository_push_operations(repository_id,trigger_key,configuration_id) VALUES($1,$2,(SELECT configuration_id FROM repository_push_configs WHERE repository_id=$1 AND (cardinality(refs)=0 OR $3=ANY(refs)))) ON CONFLICT DO NOTHING")
            .bind(repository).bind(key).bind(reference).execute(pool).await.map_err(ApiError::internal)?;
        return sqlx::query_scalar("SELECT configuration_id FROM repository_push_operations WHERE repository_id=$1 AND trigger_key=$2")
            .bind(repository).bind(key).fetch_one(pool).await.map_err(ApiError::internal);
    }
    sqlx::query_scalar(
        "SELECT configuration_id FROM repository_push_configs WHERE repository_id=$1 AND (cardinality(refs)=0 OR $2=ANY(refs))",
    )
    .bind(repository)
    .bind(reference)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)
    .map(Option::flatten)
}
pub async fn configuration_visible(
    pool: &sqlx::PgPool,
    id: Uuid,
    claims: &cicd_app::auth::AccessClaims,
) -> Result<bool, ApiError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects p WHERE p.id=$1 AND ($2 OR EXISTS(SELECT 1 FROM project_memberships m WHERE m.project_id=p.id AND m.user_id=$3) OR EXISTS(SELECT 1 FROM tenant_memberships tm JOIN tenants t ON t.id=tm.tenant_id WHERE tm.tenant_id=p.tenant_id AND tm.user_id=$3 AND t.status='active') OR EXISTS(SELECT 1 FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE r.id=p.repository_id)))").bind(id).bind(claims.role=="admin").bind(claims.sub).fetch_one(pool).await.map_err(ApiError::internal)
}
#[utoipa::path(get,operation_id="forge_delivery_get",path="/api/v1/delivery-configurations/{id}",tag="delivery-configurations",params(("id"=Uuid,Path)),responses((status=200,body=DeliveryConfig)))]
pub async fn get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    if !configuration_visible(pool, id, &claims).await? {
        return Err(ApiError::not_found());
    }
    sqlx::query_as("SELECT p.id,p.name,p.repository_id,p.repository_url,p.default_branch,p.max_running_jobs,p.created_at,COALESCE(g.slug||'/'||r.slug,r.slug) AS repository_name FROM projects p LEFT JOIN repository_catalog r ON r.id=p.repository_id LEFT JOIN git_groups g ON g.id=r.group_id WHERE p.id=$1")
        .bind(id).fetch_optional(pool).await.map_err(ApiError::internal)?.map(Json).ok_or_else(ApiError::not_found)
}
#[utoipa::path(get,operation_id="forge_delivery_readback",path="/api/v1/catalog/repositories/{id}/delivery-config-operations/{operation}",tag="delivery-configurations",params(("id"=Uuid,Path),("operation"=Uuid,Path)),responses((status=200,body=DeliveryConfig),(status=404,description="Original operation not found")))]
pub async fn readback(
    State(state): State<Arc<AppState>>,
    Path((id, operation)): Path<(Uuid, Uuid)>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    let value:serde_json::Value=sqlx::query_scalar("SELECT readback FROM delivery_configuration_operations WHERE operation_id=$1 AND repository_id=$2 AND actor_id=$3").bind(operation).bind(id).bind(claims.sub).fetch_optional(state.pool.as_ref().ok_or_else(ApiError::unavailable)?).await.map_err(ApiError::internal)?.ok_or_else(ApiError::not_found)?;
    Ok(Json(serde_json::from_value(value).map_err(|_| {
        ApiError::service_unavailable("invalid_delivery_readback")
    })?))
}
async fn read_configs(
    pool: &sqlx::PgPool,
    repo: Option<Uuid>,
    query: ConfigQuery,
    identity: &VerifiedRequestIdentity,
) -> Result<Response, ApiError> {
    if query.registry_instance_id.is_some() != query.namespace_id.is_some() {
        return Err(ApiError::bad_request("invalid_namespace_ref"));
    }
    identity.require_scope("ci-cd:read")?;
    let user = identity.claims.sub;
    let admin = identity.claims.role == "admin";
    let unbound = query.unbound.unwrap_or(false);
    let selection = crate::workspace_spaces::parse_view_selection(query.view_spaces, query.view_projects)?;
    let scoped = selection.spaces.is_some() || selection.projects.is_some();
    let search = query.search.unwrap_or_default();
    let managed = query.managed.unwrap_or(false);
    let filters = " FROM projects p
        LEFT JOIN repository_catalog r ON r.id=p.repository_id
        LEFT JOIN git_groups g ON g.id=r.group_id
        LEFT JOIN forge_space_catalog c ON c.group_id=g.id
        WHERE ($1::uuid IS NULL OR p.repository_id=$1)
          AND (NOT $2 OR p.repository_id IS NULL)
          AND position(lower($3) in lower(p.name))>0
          AND ($4::uuid IS NULL OR (c.registry_instance_id=$4 AND c.space_id=$5))
          AND (NOT $6 OR c.group_id IS NOT NULL)";
    macro_rules! bind_filters {
        ($statement:expr) => {
            $statement.bind(repo).bind(unbound).bind(&search)
                .bind(query.registry_instance_id).bind(query.namespace_id).bind(managed)
        };
    }
    let (registries, spaces) = crate::space_admission::space_ref_columns(selection.spaces.as_deref());
    let space_filter = crate::space_admission::candidate_space_predicate("c", 7);
    let probe_sql = format!("SELECT DISTINCT r.id {filters} AND r.id IS NOT NULL AND {space_filter} LIMIT $9");
    let probe = || bind_filters!(sqlx::query_scalar(&probe_sql))
        .bind(registries.as_deref()).bind(spaces.as_deref())
        .bind(crate::workspace_spaces::REPOSITORY_CANDIDATE_PROBE);
    let repository_ids = if selection.projects.as_ref().is_some_and(|projects| !projects.is_empty())
        && (repo.is_some() || unbound || !search.is_empty() || query.namespace_id.is_some() || managed)
    {
        let ids = probe().fetch_all(pool).await.map_err(ApiError::internal)?;
        crate::workspace_spaces::bounded_repository_candidates(ids)
    } else { None };
    let catalog = if unbound && !scoped { None } else {
        Some(crate::workspace_spaces::view_catalog(pool, identity, selection, repository_ids.clone()).await?)
    };
    let mut tx = crate::workspace_spaces::view_snapshot(pool).await?;
    if let Some(expected) = repository_ids.as_deref() {
        crate::workspace_spaces::check_repository_candidates(
            expected, &probe().fetch_all(&mut *tx).await.map_err(ApiError::internal)?,
        )?;
    }
    let groups = catalog.as_ref().map_or(&[][..], |scope| scope.groups.as_slice());
    let (view_groups, view_repositories) = catalog.as_ref().map_or((None, None), |scope| scope.view_bindings());
    let filter = format!("{filters}
          AND (c.group_id=ANY($9::uuid[]) OR (c.group_id IS NULL AND NOT coalesce(g.namespace_managed,false)
            AND ($7 OR EXISTS(SELECT 1 FROM project_memberships m WHERE m.project_id=p.id AND m.user_id=$8)
              OR EXISTS(SELECT 1 FROM tenant_memberships tm JOIN tenants t ON t.id=tm.tenant_id
                        WHERE tm.tenant_id=p.tenant_id AND tm.user_id=$8 AND t.status='active'))))
          AND (NOT $10 OR c.group_id=ANY($9::uuid[]))
          AND {}", cicd_infra::project_access::view_repository_predicate(11,12));
    let count_sql = format!("SELECT count(*){filter}");
    let total = bind_filters!(sqlx::query_scalar(&count_sql))
        .bind(admin).bind(user).bind(groups).bind(scoped)
        .bind(view_groups).bind(view_repositories)
        .fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    let sql = format!(
        "SELECT p.id,p.name,p.repository_id,p.repository_url,p.default_branch,p.max_running_jobs,p.created_at,COALESCE(g.slug||'/'||r.slug,r.slug) AS repository_name{filter} ORDER BY p.name,p.id LIMIT $13 OFFSET $14"
    );
    let items = bind_filters!(sqlx::query_as(&sql))
        .bind(admin).bind(user).bind(groups).bind(scoped)
        .bind(view_groups).bind(view_repositories)
        .bind(query.limit.unwrap_or(50).clamp(1, 100))
        .bind(query.offset.unwrap_or(0).max(0))
        .fetch_all(&mut *tx).await.map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    let response = Json(ConfigPage { items, total }).into_response();
    match catalog {
        Some(scope) => scope.response(response),
        None => Ok(response),
    }
}
#[utoipa::path(get,operation_id="forge_delivery_unbound",path="/api/v1/delivery-configurations",tag="delivery-configurations",params(ConfigQuery),responses((status=200,body=ConfigPage)))]
pub(crate) async fn unbound(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ConfigQuery>,
) -> Result<Response, ApiError> {
    read_configs(
        state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
        None,
        query,
        &identity,
    )
    .await
}
#[utoipa::path(get,operation_id="forge_delivery_list",path="/api/v1/catalog/repositories/{id}/delivery-configs",tag="delivery-configurations",params(("id"=Uuid,Path),ConfigQuery),responses((status=200,body=ConfigPage)))]
pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ConfigQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    read_configs(pool, Some(id), query, &identity).await
}
#[utoipa::path(post,operation_id="forge_delivery_create",path="/api/v1/catalog/repositories/{id}/delivery-configs",tag="delivery-configurations",params(("id"=Uuid,Path)),request_body=CreateConfig,responses((status=200,body=DeliveryConfig),(status=409,description="Original operation conflict")))]
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Extension(claims): Extension<cicd_app::auth::AccessClaims>,
    identity: Option<Extension<crate::api::authz_mw::VerifiedRequestIdentity>>,
    Json(input): Json<CreateConfig>,
) -> Result<Json<DeliveryConfig>, ApiError> {
    if input.operation_id.is_nil()
        || input.name.trim().is_empty()
        || input.name.len() > 255
        || input.default_branch.trim().is_empty()
        || input.default_branch.len() > 255
    {
        return Err(ApiError::bad_request("invalid_delivery_configuration"));
    }
    let payload = serde_json::to_value(&input)
        .map_err(|_| ApiError::bad_request("invalid_delivery_configuration"))?;
    let pool = state.namespace_admission_pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,5))")
        .bind(input.operation_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    if let Some(row) = sqlx::query(
        "SELECT repository_id,actor_id,payload,readback FROM delivery_configuration_operations WHERE operation_id=$1",
    )
    .bind(input.operation_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?
    {
        if row.get::<Uuid, _>("repository_id") != id
            || row.get::<Uuid, _>("actor_id") != claims.sub
            || row.get::<serde_json::Value, _>("payload") != payload
        {
            return Err(ApiError::conflict("delivery_operation_payload_conflict"));
        }
        let readback = serde_json::from_value(row.get("readback"))
            .map_err(|_| ApiError::service_unavailable("invalid_delivery_readback"))?;
        tx.commit().await.map_err(ApiError::internal)?;
        return Ok(Json(readback));
    }
    crate::repository_catalog::lock_catalog_write(&mut tx, id).await?;
    let row=sqlx::query("SELECT r.kind,r.external_url,r.slug,g.slug AS group_slug FROM repository_catalog r JOIN git_groups g ON g.id=r.group_id WHERE r.id=$1 AND r.ready").bind(id).fetch_optional(&mut *tx).await.map_err(ApiError::internal)?.ok_or_else(||ApiError::conflict("repository_not_ready_or_attached"))?;
    let url = if row.get::<String, _>("kind") == "external" {
        row.get::<String, _>("external_url")
    } else {
        crate::repository_catalog::public_git_url(
            &row.get::<String, _>("group_slug"),
            &row.get::<String, _>("slug"),
        )?
    };
    let configuration = Uuid::new_v4();
    let result:DeliveryConfig=sqlx::query_as("INSERT INTO projects(id,name,repository_id,repository_url,default_branch) VALUES($1,$2,$3,$4,$5) RETURNING id,name,repository_id,repository_url,default_branch,max_running_jobs,created_at").bind(configuration).bind(input.name.trim()).bind(id).bind(url).bind(input.default_branch.trim()).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    sqlx::query("INSERT INTO project_memberships(project_id,user_id,role) VALUES($1,$2,'maintainer') ON CONFLICT DO NOTHING").bind(configuration).bind(claims.sub).execute(&mut *tx).await.map_err(ApiError::internal)?;
    crate::api::projects_routes::enroll_default_agents(
        &state,
        &mut tx,
        configuration,
        id,
        identity.as_ref().map(|value| &value.0),
    )
    .await?;
    sqlx::query("INSERT INTO delivery_configuration_operations(operation_id,repository_id,actor_id,payload,configuration_id,readback) VALUES($1,$2,$3,$4,$5,$6)").bind(input.operation_id).bind(id).bind(claims.sub).bind(payload).bind(configuration).bind(serde_json::to_value(&result).map_err(|_|ApiError::bad_request("invalid_delivery_configuration"))?).execute(&mut *tx).await.map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(result))
}
#[utoipa::path(get,operation_id="forge_delivery_push_get",path="/api/v1/catalog/repositories/{id}/push-config",tag="delivery-configurations",params(("id"=Uuid,Path)),responses((status=200,body=PushConfig)))]
pub async fn push_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> Result<Json<PushConfig>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let result: Option<(Option<Uuid>, Vec<String>)> = sqlx::query_as(
        "SELECT configuration_id,refs FROM repository_push_configs WHERE repository_id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?;
    let (configuration_id, refs) = result.unwrap_or_default();
    Ok(Json(PushConfig {
        configuration_id,
        refs: if refs.is_empty() { None } else { Some(refs) },
    }))
}
#[utoipa::path(put,operation_id="forge_delivery_push_put",path="/api/v1/catalog/repositories/{id}/push-config",tag="delivery-configurations",params(("id"=Uuid,Path)),request_body=PushConfig,responses((status=200,body=PushConfig)))]
pub async fn push_put(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<PushConfig>,
) -> Result<Json<PushConfig>, ApiError> {
    if let Some(refs) = &input.refs {
        if refs.len() > 32
            || refs.iter().collect::<std::collections::BTreeSet<_>>().len() != refs.len()
        {
            return Err(ApiError::bad_request(
                "At most 32 distinct full Git refs are supported",
            ));
        }
        for reference in refs {
            if !reference.starts_with("refs/heads/") && !reference.starts_with("refs/tags/") {
                return Err(ApiError::bad_request(
                    "Push filters require full branch or tag refs",
                ));
            }
            if reference.len() > 255
                || !tokio::process::Command::new("git")
                    .args(["check-ref-format", reference])
                    .output()
                    .await
                    .map_err(|_| ApiError::bad_request("Git ref validation unavailable"))?
                    .status
                    .success()
            {
                return Err(ApiError::bad_request("Invalid push ref filter"));
            }
        }
    }
    let mut tx = crate::repository_catalog::catalog_write_lease(&state, id).await?;
    if let Some(config) = input.configuration_id {
        let matches: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id=$1 AND repository_id=$2)",
        )
        .bind(config)
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
        if !matches {
            return Err(ApiError::conflict("push_configuration_repository_mismatch"));
        }
    }
    sqlx::query("INSERT INTO repository_push_configs(repository_id,configuration_id,refs) VALUES($1,$2,COALESCE($3,'{}')) ON CONFLICT(repository_id) DO UPDATE SET configuration_id=EXCLUDED.configuration_id,refs=COALESCE($3,repository_push_configs.refs)").bind(id).bind(input.configuration_id).bind(input.refs.as_deref()).execute(&mut *tx).await.map_err(ApiError::internal)?;
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(Json(input))
}
