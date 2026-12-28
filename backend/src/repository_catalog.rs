//! One current public name resolves to the immutable catalog/storage identity.
use crate::api::{ApiError, AppState};
use crate::platform::ResourcePage;
use crate::pulls::{PullRequest, PullRequestListParams};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use cicd_infra::project_access::{repository_linked_to_project, repository_membership_allows};
use pdlc_shared::{
    resource_context::{SpaceRepositoryItem, SpaceRepositoryPage},
    space_access::SpaceRef,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

pub(crate) fn catalog_database_error(error: sqlx::Error) -> ApiError {
    match error
        .as_database_error()
        .and_then(|value| value.code())
        .as_deref()
    {
        Some("23505") => ApiError::conflict("repository_identity_or_slug_conflict"),
        Some("42501") => ApiError::conflict("namespace_resource_read_only"),
        _ => ApiError::internal(error),
    }
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateRepository {
    pub id: Uuid,
    pub slug: String,
    pub kind: String,
    pub visibility: String,
    pub external_url: Option<String>,
    #[serde(default)]
    pub provider_refs: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_source: Option<HostedImportSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_document: Option<InitialProjectDocument>,
}

#[derive(Clone, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InitialProjectDocument {
    pub markdown: String,
    pub approved_unix_seconds: i64,
}

#[derive(Clone, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostedImportSource {
    pub repository: pdlc_shared::resource_context::RepositoryRef,
    pub source_space: SpaceRef,
    pub git_ref: String,
    pub commit: String,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct CatalogRepository {
    pub id: Uuid,
    pub group_id: Option<Uuid>,
    pub slug: String,
    pub kind: String,
    pub ready: bool,
    pub external_url: Option<String>,
    pub provider_refs: serde_json::Value,
    pub public_name: String,
    pub visibility: String,
    pub storage_name: Option<String>,
    pub namespace: Option<pdlc_shared::resource_context::NamespaceRef>,
    pub forge_instance_id: Option<Uuid>,
    pub state: Option<String>,
    pub clone_url: Option<String>,
    pub availability: Option<String>,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct CatalogPage {
    pub items: Vec<CatalogRepository>,
    pub total: i64,
}
#[utoipa::path(get,operation_id="forge_repository_catalog_all",path="/api/v1/catalog/repositories",tag="namespaces",params(Page),responses((status=200,body=CatalogPage)))]
pub async fn all(
    State(state): State<Arc<AppState>>,
    Query(page): Query<Page>,
    request: axum::extract::Request,
) -> Result<axum::response::Response, ApiError> {
    read_page(state, page, request, None).await
}

async fn read_page(
    state: Arc<AppState>,
    mut page: Page,
    request: axum::extract::Request,
    exact_group: Option<Uuid>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if let Some(group) = exact_group {
        if page.group_id.is_some_and(|supplied| supplied != group) {
            return Err(ApiError::bad_request("repository_group_mismatch"));
        }
        page.group_id = Some(group);
    }
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let identity = request
        .extensions()
        .get::<crate::request_identity::VerifiedRequestIdentity>()
        .cloned();
    drop(request);
    let view = crate::workspace_spaces::parse_view_selection(page.view_spaces, page.view_projects)?;
    let search = page.search.as_deref().unwrap_or("");
    let managed = page.managed.unwrap_or(false);
    let sync_available = page.sync_available.unwrap_or(false);
    let filters = "FROM repository_catalog r JOIN repositories s ON s.id=r.id
        LEFT JOIN git_groups g ON g.id=r.group_id LEFT JOIN forge_space_catalog c ON c.group_id=g.id
        WHERE ($1::uuid IS NULL OR r.group_id=$1)
          AND strpos(lower(COALESCE(g.slug||'/'||r.slug,r.slug)),lower($2))>0
          AND (NOT $3 OR c.space_id IS NOT NULL)
          AND (NOT $4 OR (r.kind='hosted' AND r.ready AND COALESCE(c.state,'active')='active'))";
    let scoped = view.spaces.is_some() || view.projects.is_some();
    let unfiltered = if scoped {
        None
    } else {
        crate::space_admission::catalog_read(pool, identity.clone()).await?
    };
    let (registries, spaces) = crate::space_admission::space_ref_columns(view.spaces.as_deref());
    let space_filter = cicd_infra::project_access::candidate_space_predicate("c", 5);
    let probe_sql = format!("SELECT r.id {filters} AND {space_filter} LIMIT $7");
    let probe = || {
        sqlx::query_scalar(&probe_sql)
            .bind(page.group_id)
            .bind(search)
            .bind(managed)
            .bind(sync_available)
            .bind(registries.as_deref())
            .bind(spaces.as_deref())
            .bind(crate::space_admission::REPOSITORY_CANDIDATE_PROBE)
    };
    let repository_ids = if view
        .projects
        .as_ref()
        .is_some_and(|projects| !projects.is_empty())
        && (page.group_id.is_some() || !search.is_empty() || managed || sync_available)
    {
        let ids = probe()
            .fetch_all(pool)
            .await
            .map_err(catalog_database_error)?;
        crate::space_admission::bounded_repository_candidates(ids)
    } else {
        None
    };
    let admission = if scoped {
        let identity = identity.as_ref().ok_or_else(ApiError::forbidden)?;
        Some(
            crate::space_admission::view_catalog(pool, identity, view, repository_ids.clone())
                .await?,
        )
    } else {
        unfiltered
    };
    if let Some(group) = exact_group {
        if let Some(scope) = &admission {
            if !scope.groups.contains(&group) {
                return admission.unwrap().response(
                    Json(CatalogPage {
                        items: Vec::new(),
                        total: 0,
                    })
                    .into_response(),
                );
            }
        }
    }
    let mut tx = cicd_infra::read_snapshot(pool)
        .await
        .map_err(ApiError::internal)?;
    if let Some(expected) = repository_ids.as_deref() {
        crate::space_admission::check_repository_candidates(
            expected,
            &probe()
                .fetch_all(&mut *tx)
                .await
                .map_err(catalog_database_error)?,
        )?;
    }
    let groups = admission.as_ref().map(|scope| scope.groups.as_slice());
    let (view_groups, view_repositories) = admission
        .as_ref()
        .map_or((None, None), |scope| scope.view_bindings());
    let scope = format!(
        "{filters} AND ($5::uuid[] IS NULL OR r.group_id=ANY($5)) AND {}",
        cicd_infra::project_access::view_repository_predicate(6, 7),
    );
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) {scope}"))
        .bind(page.group_id)
        .bind(search)
        .bind(managed)
        .bind(sync_available)
        .bind(groups)
        .bind(view_groups)
        .bind(view_repositories)
        .fetch_one(&mut *tx)
        .await
        .map_err(catalog_database_error)?;
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(&format!(
        "SELECT jsonb_build_object('id',r.id,'group_id',r.group_id,'slug',r.slug,'kind',r.kind,'ready',r.ready,'external_url',r.external_url,'provider_refs',r.provider_refs,'public_name',COALESCE(g.slug||'/'||r.slug,r.slug),'storage_name',r.storage_name,'visibility',s.visibility,'namespace',CASE WHEN c.space_id IS NOT NULL THEN jsonb_build_object('registry_instance_id',c.registry_instance_id,'namespace_id',c.space_id) ELSE NULL END,'state',c.state) {scope}
         ORDER BY g.slug NULLS LAST,r.slug,r.id LIMIT $8 OFFSET $9"
    ))
        .bind(page.group_id).bind(search).bind(managed).bind(sync_available).bind(groups)
        .bind(view_groups).bind(view_repositories)
        .bind(page.limit.unwrap_or(50).clamp(1,100)).bind(page.offset.unwrap_or(0).max(0))
        .fetch_all(&mut *tx).await.map_err(catalog_database_error)?;
    let mut items: Vec<CatalogRepository> = rows
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|_| ApiError::service_unavailable("invalid_repository_catalog"))?;
    let mut group_ids: Vec<_> = items.iter().filter_map(|repo| repo.group_id).collect();
    group_ids.extend(exact_group);
    group_ids.sort_unstable();
    group_ids.dedup();
    let bindings = crate::namespace::bindings_on(&mut *tx, &group_ids).await?;
    tx.commit().await.map_err(catalog_database_error)?;
    for repo in &mut items {
        let binding = repo.group_id.as_ref().and_then(|group| bindings.get(group));
        confirm_repository_identity(repo, binding)?;
        check_availability(&state.git.root, repo).await;
    }
    let response = Json(CatalogPage { items, total }).into_response();
    match admission {
        Some(scope) => scope.response(response),
        None => Ok(response),
    }
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachRepository {
    pub operation_id: Uuid,
    pub group_id: Uuid,
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_source: Option<AttachSource>,
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachSource {
    pub git_ref: String,
    pub commit: String,
    pub visibility: String,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct AttachReadback {
    pub operation_id: Uuid,
    pub repository_id: Uuid,
    pub group_id: Uuid,
    pub slug: String,
}
#[derive(Deserialize, utoipa::IntoParams)]
pub struct Page {
    pub view_spaces: Option<String>,
    pub view_projects: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub group_id: Option<Uuid>,
    pub managed: Option<bool>,
    pub sync_available: Option<bool>,
}
#[derive(Deserialize, utoipa::IntoParams)]
pub struct NamespaceQuery {
    pub registry_instance_id: Uuid,
    pub namespace_id: Uuid,
    pub offset: Option<u32>,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct VerifiedRepository {
    pub namespace: pdlc_shared::resource_context::NamespaceRef,
    pub forge_instance_id: Uuid,
    pub repository_id: Uuid,
    pub public_name: String,
    pub kind: String,
}
#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub struct RegisteredReaderPage {
    pub offset: Option<u32>,
    #[param(minimum = 1, maximum = 50)]
    pub limit: Option<u32>,
}

impl RegisteredReaderPage {
    pub(crate) fn limit(&self, default: u32) -> Result<i64, ApiError> {
        let limit = self.limit.unwrap_or(default);
        if !(1..=50).contains(&limit) {
            return Err(ApiError::bad_request("invalid_limit"));
        }
        Ok(i64::from(limit))
    }
}

#[utoipa::path(get,operation_id="forge_space_repository_catalog",path="/api/v2/spaces/{registry}/{space}/repositories",tag="spaces-v2",
    params(("registry"=Uuid,Path),("space"=Uuid,Path),RegisteredReaderPage),
    responses((status=200,body=SpaceRepositoryPage),(status=403,description="Space unavailable to the registered reader")))]
pub async fn verified_repositories(
    State(state): State<Arc<AppState>>,
    Path((registry_instance_id, space_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<RegisteredReaderPage>,
) -> Result<Json<SpaceRepositoryPage>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let forge_instance_id = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")?;
    let rows = sqlx::query(
        "SELECT c.state,c.command->>'participant_instance_id' AS participant_instance_id,
                r.id,r.kind,r.public_name
         FROM forge_space_catalog c
         LEFT JOIN LATERAL (
             SELECT r.id,r.kind,r.slug,g.slug||'/'||r.slug AS public_name
             FROM repository_catalog r JOIN git_groups g ON g.id=r.group_id
             WHERE r.group_id=c.group_id AND r.ready
             ORDER BY r.slug,r.id LIMIT $3 OFFSET $4
         ) r ON true
         WHERE c.registry_instance_id=$1 AND c.space_id=$2
         ORDER BY r.slug,r.id",
    )
    .bind(registry_instance_id)
    .bind(space_id)
    .bind(query.limit(50)?)
    .bind(i64::from(query.offset.unwrap_or(0)))
    .fetch_all(pool)
    .await
    .map_err(catalog_database_error)?;
    let owner = rows.first().ok_or_else(ApiError::forbidden)?;
    crate::namespace::confirm_space_owner(
        registry_instance_id,
        space_id,
        owner.get("participant_instance_id"),
    )?;
    if owner.get::<String, _>("state") != "active" {
        return Err(ApiError::forbidden());
    }
    let repositories = rows
        .into_iter()
        .filter_map(|row| {
            row.get::<Option<Uuid>, _>("id")
                .map(|repository_id| SpaceRepositoryItem {
                    forge_instance_id,
                    repository_id,
                    public_name: row.get("public_name"),
                    kind: row.get("kind"),
                })
        })
        .collect();

    Ok(Json(SpaceRepositoryPage {
        space: SpaceRef {
            registry_instance_id,
            space_id,
        },
        repositories,
    }))
}

#[utoipa::path(get,operation_id="forge_verify_repository_ref",path="/api/v1/namespace-repositories/{id}",tag="namespaces",params(("id"=Uuid,Path),NamespaceQuery),responses((status=200,body=VerifiedRepository),(status=403,description="Foreign namespace")))]
pub async fn verified_repository(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<NamespaceQuery>,
) -> Result<Json<VerifiedRepository>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let row = sqlx::query(
        "SELECT r.kind,g.slug||'/'||r.slug AS public_name,c.state,c.registry_instance_id,c.space_id,
                c.command->>'participant_instance_id' AS participant_instance_id
         FROM repository_catalog r JOIN git_groups g ON g.id=r.group_id
         JOIN forge_space_catalog c ON c.group_id=g.id WHERE r.id=$1 AND r.ready",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(catalog_database_error)?
    .ok_or_else(ApiError::not_found)?;
    let namespace = crate::namespace::confirm_space_owner(
        row.get("registry_instance_id"),
        row.get("space_id"),
        row.get("participant_instance_id"),
    )?;
    if row.get::<String, _>("state") != "active"
        || namespace.registry_instance_id != query.registry_instance_id
        || namespace.namespace_id != query.namespace_id
    {
        return Err(ApiError::forbidden());
    }
    Ok(Json(VerifiedRepository {
        namespace,
        forge_instance_id: crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID")?,
        repository_id: id,
        public_name: row.get("public_name"),
        kind: row.get("kind"),
    }))
}

#[utoipa::path(get,operation_id="forge_namespace_repository_source",path="/api/v1/namespace-repositories/{id}/source",tag="namespaces",
    params(("id"=Uuid,Path),crate::registered_source::RepositoryQuery),
    responses((status=200,body=crate::registered_source::VerifiedSource),(status=400),(status=401),(status=403),(status=404),(status=409),(status=503)))]
pub async fn verified_repository_source(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<crate::registered_source::RepositoryQuery>,
) -> Result<
    (
        axum::http::HeaderMap,
        Json<crate::registered_source::VerifiedSource>,
    ),
    ApiError,
> {
    let observed = crate::registered_source::observe(
        &state,
        id,
        query.namespace(),
        query.source()?,
        query.delivery_configuration_name.as_deref(),
    )
    .await?;
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok((headers, Json(observed)))
}

pub(crate) struct HostedRepository {
    pub id: Uuid,
    pub storage: String,
}

pub(crate) async fn resolve_hosted(pool: &PgPool, raw: &str) -> Result<HostedRepository, ApiError> {
    let name = raw.strip_suffix(".git").unwrap_or(raw);
    if name.contains('/') {
        let parts: Vec<_> = name.split('/').collect();
        if parts.len() != 2
            || !crate::namespace::valid_slug(parts[0])
            || crate::git_host::validate_repo_name(parts[1]).is_err()
        {
            return Err(ApiError::bad_request("invalid_repository_path"));
        }
    } else {
        crate::git_host::validate_repo_name(name).map_err(ApiError::bad_request)?;
    }
    let row = sqlx::query("SELECT id,storage_name,kind,ready FROM repository_catalog WHERE id=forge_repository_public_id($1)")
        .bind(name).fetch_optional(pool).await.map_err(catalog_database_error)?.ok_or_else(ApiError::not_found)?;
    decode_hosted(row)
}

pub(crate) async fn resolve_hosted_id(
    pool: &PgPool,
    id: Uuid,
) -> Result<HostedRepository, ApiError> {
    let row = sqlx::query("SELECT id,storage_name,kind,ready FROM repository_catalog WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(catalog_database_error)?
        .ok_or_else(ApiError::not_found)?;
    decode_hosted(row)
}

fn decode_hosted(row: sqlx::postgres::PgRow) -> Result<HostedRepository, ApiError> {
    if row.get::<String, _>("kind") != "hosted" {
        return Err(ApiError::bad_request(
            "external_repository_has_no_local_git_storage",
        ));
    }
    if !row.get::<bool, _>("ready") {
        return Err(ApiError::service_unavailable(
            "repository_initialization_pending",
        ));
    }
    Ok(HostedRepository {
        id: row.try_get("id").map_err(ApiError::internal)?,
        storage: row.try_get("storage_name").map_err(ApiError::internal)?,
    })
}

pub(crate) async fn repository_scope_allows(
    pool: &PgPool,
    storage: &str,
    user_id: Uuid,
    global_role: cicd_app::Role,
    min_role: cicd_app::Role,
    token_project_id: Option<Uuid>,
) -> Result<bool, ApiError> {
    if global_role >= min_role && shared_human_repository(pool, storage, token_project_id).await? {
        return Ok(true);
    }
    if global_role == cicd_app::Role::Admin {
        return match token_project_id {
            Some(project_id) => repository_linked_to_project(pool, storage, project_id)
                .await
                .map_err(ApiError::internal),
            None => Ok(true),
        };
    }
    repository_membership_allows(pool, storage, user_id, min_role, token_project_id)
        .await
        .map_err(ApiError::internal)
}

/// Namespace membership is context, not a human ACL. Callers must already have
/// checked human identity, service scopes and the required global role.
pub async fn shared_human_repository(
    pool: &PgPool,
    storage: &str,
    project_token: Option<Uuid>,
) -> Result<bool, ApiError> {
    let group: Option<Uuid> =
        sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE storage_name=$1")
            .bind(storage)
            .fetch_optional(pool)
            .await
            .map_err(catalog_database_error)?
            .flatten();
    let Some(group) = group else { return Ok(false) };
    if crate::namespace::binding(pool, group).await?.is_none() {
        return Ok(false);
    }
    if let Some(project) = project_token {
        return repository_linked_to_project(pool, storage, project)
            .await
            .map_err(catalog_database_error);
    }
    Ok(true)
}

/// Held for the complete Git/merge operation. Archive takes the exclusive group lock.
pub async fn write_lease<'a>(
    state: &'a AppState,
    storage: &str,
) -> Result<sqlx::Transaction<'a, sqlx::Postgres>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repository: Uuid =
        sqlx::query_scalar("SELECT id FROM repository_catalog WHERE storage_name=$1")
            .bind(storage)
            .fetch_optional(pool)
            .await
            .map_err(catalog_database_error)?
            .ok_or_else(ApiError::not_found)?;
    catalog_write_lease(state, repository).await
}

pub async fn catalog_write_lease<'a>(
    state: &'a AppState,
    repository: Uuid,
) -> Result<sqlx::Transaction<'a, sqlx::Postgres>, ApiError> {
    let pool = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?;
    Ok(catalog_write_lease_on_pool(pool, repository).await?)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum RepositoryAccessError {
    #[error("repository not found")]
    NotFound,
    #[error("namespace_resource_read_only")]
    ReadOnly,
    #[error("repository_initialization_pending")]
    InitializationPending,
    #[error("{0}")]
    InvalidStorageName(String),
    #[error("invalid_repository_catalog")]
    InvalidMetadata,
    #[error(transparent)]
    Origin(#[from] GitOriginError),
    #[error(transparent)]
    Projection(#[from] crate::namespace::ProjectionError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(crate) async fn catalog_write_lease_on_pool(
    pool: &PgPool,
    repository: Uuid,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, RepositoryAccessError> {
    let mut tx = pool.begin().await?;
    lock_catalog_write(&mut tx, repository).await?;
    Ok(tx)
}

pub(crate) async fn lock_catalog_write(
    connection: &mut sqlx::PgConnection,
    repository: Uuid,
) -> Result<(), RepositoryAccessError> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,3))")
        .bind(repository.to_string())
        .execute(&mut *connection)
        .await?;
    let group: Option<Uuid> =
        sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE id=$1")
            .bind(repository)
            .fetch_optional(&mut *connection)
            .await?
            .ok_or(RepositoryAccessError::NotFound)?;
    if let Some(group) = group {
        sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
            .bind(group.to_string())
            .execute(&mut *connection)
            .await?;
        crate::namespace::binding_on(&mut *connection, group)
            .await?
            .ok_or(crate::namespace::ProjectionError::Missing)?;
        let state: Option<String> = sqlx::query_scalar("SELECT forge_effective_group_state($1)")
            .bind(group)
            .fetch_one(&mut *connection)
            .await?;
        if state.as_deref() != Some("active") {
            return Err(RepositoryAccessError::ReadOnly);
        }
    }
    Ok(())
}
pub(crate) async fn require_project_writable(
    pool: &PgPool,
    project: Uuid,
) -> Result<(), RepositoryAccessError> {
    let mut connection = pool.acquire().await?;
    require_project_writable_on(&mut connection, project).await
}

/// Reuse the caller's transaction instead of waiting for a second pool slot.
pub(crate) async fn require_project_writable_on(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<(), RepositoryAccessError> {
    let group = sqlx::query_scalar(
        "SELECT r.group_id FROM projects p
         LEFT JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1",
    )
    .bind(project)
    .fetch_optional(&mut *connection)
    .await?
    .flatten();
    require_namespace_writable(connection, group).await
}

pub(crate) async fn require_storage_writable(
    pool: &PgPool,
    storage: &str,
) -> Result<(), RepositoryAccessError> {
    let mut connection = pool.acquire().await?;
    let group = sqlx::query_scalar("SELECT group_id FROM repository_catalog WHERE storage_name=$1")
        .bind(storage)
        .fetch_optional(&mut *connection)
        .await?
        .flatten();
    require_namespace_writable(&mut connection, group).await
}

async fn require_namespace_writable(
    connection: &mut sqlx::PgConnection,
    group: Option<Uuid>,
) -> Result<(), RepositoryAccessError> {
    if let Some(group) = group {
        crate::namespace::binding_on(&mut *connection, group).await?;
    }
    let lifecycle: Option<String> = sqlx::query_scalar("SELECT forge_effective_group_state($1)")
        .bind(group)
        .fetch_one(connection)
        .await?;
    if lifecycle.is_some_and(|state| state != "active") {
        return Err(RepositoryAccessError::ReadOnly);
    }
    Ok(())
}
/// Resolve and validate the hosted storage name from an explicit delivery mapping.
pub(crate) async fn local_storage_for_project(
    pool: &PgPool,
    project: Uuid,
) -> Result<Option<String>, RepositoryAccessError> {
    let row = sqlx::query(
        "SELECT r.kind,r.ready,r.storage_name FROM projects p
         LEFT JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?
    .ok_or(RepositoryAccessError::NotFound)?;
    if row.get::<Option<String>, _>("kind").as_deref() != Some("hosted") {
        return Ok(None);
    }
    if row.get::<Option<bool>, _>("ready") != Some(true) {
        return Err(RepositoryAccessError::InitializationPending);
    }
    let name: String = row.try_get("storage_name")?;
    crate::git_host::validate_repo_name(&name)
        .map(Some)
        .map_err(RepositoryAccessError::InvalidStorageName)
}
#[derive(Debug, thiserror::Error)]
pub enum GitOriginError {
    #[error("public_git_origin_not_configured")]
    Missing,
    #[error("invalid_public_git_origin")]
    Invalid,
}

pub(crate) fn public_git_origin() -> Result<reqwest::Url, GitOriginError> {
    let raw =
        std::env::var("CICD_NAMESPACE__PUBLIC_GIT_ORIGIN").map_err(|_| GitOriginError::Missing)?;
    let origin = reqwest::Url::parse(&raw).map_err(|_| GitOriginError::Invalid)?;
    if !matches!(origin.scheme(), "http" | "https")
        || origin.host_str().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err(GitOriginError::Invalid);
    }
    Ok(origin)
}

pub fn public_git_url(group: &str, slug: &str) -> Result<String, GitOriginError> {
    public_git_origin()?
        .join(&format!("git/{group}/{slug}.git"))
        .map(|url| url.to_string())
        .map_err(|_| GitOriginError::Invalid)
}
pub async fn checkout_url_for_project(pool: &PgPool, project: Uuid) -> Result<String, ApiError> {
    let row=sqlx::query("SELECT p.repository_url,r.kind,r.external_url,r.slug,g.slug AS group_slug FROM projects p LEFT JOIN repository_catalog r ON r.id=p.repository_id LEFT JOIN git_groups g ON g.id=r.group_id WHERE p.id=$1").bind(project).fetch_optional(pool).await.map_err(catalog_database_error)?.ok_or_else(ApiError::not_found)?;
    match row.get::<Option<String>, _>("kind").as_deref() {
        Some("external") => row.try_get("external_url").map_err(ApiError::internal),
        Some("hosted") if row.get::<Option<String>, _>("group_slug").is_some() => {
            Ok(public_git_url(
                &row.get::<String, _>("group_slug"),
                &row.get::<String, _>("slug"),
            )?)
        }
        _ => row.try_get("repository_url").map_err(ApiError::internal),
    }
}

#[utoipa::path(get,operation_id="forge_repository_catalog_list",path="/api/v1/git-groups/{id}/repositories",tag="namespaces",params(("id"=Uuid,Path),Page),responses((status=200,body=CatalogPage)))]
pub async fn list(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
    request: axum::extract::Request,
) -> Result<axum::response::Response, ApiError> {
    read_page(state, page, request, Some(id)).await
}

#[utoipa::path(get,operation_id="forge_unbound_repository_catalog",path="/api/v1/catalog/available-repositories",tag="namespaces",params(Page),responses((status=200,body=CatalogPage)))]
pub async fn available(
    State(state): State<Arc<AppState>>,
    Query(page): Query<Page>,
) -> Result<Json<CatalogPage>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let search = page.search.as_deref().unwrap_or("");
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM repository_catalog r JOIN repositories s ON s.id=r.id WHERE r.group_id IS NULL AND position(lower($1) in lower(r.slug))>0").bind(search).fetch_one(pool).await.map_err(catalog_database_error)?;
    let values: Vec<serde_json::Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',r.id,'group_id',r.group_id,'slug',r.slug,'kind',r.kind,'ready',r.ready,'external_url',r.external_url,'provider_refs',r.provider_refs,'public_name',r.slug,'storage_name',r.storage_name,'visibility',s.visibility) FROM repository_catalog r JOIN repositories s ON s.id=r.id WHERE r.group_id IS NULL AND position(lower($3) in lower(r.slug))>0 ORDER BY r.slug,r.id LIMIT $1 OFFSET $2").bind(page.limit.unwrap_or(50).clamp(1,100)).bind(page.offset.unwrap_or(0).max(0)).bind(search).fetch_all(pool).await.map_err(catalog_database_error)?;
    Ok(Json(CatalogPage {
        total,
        items: values
            .into_iter()
            .map(|value| {
                serde_json::from_value(value)
                    .map_err(|_| ApiError::service_unavailable("invalid_repository_catalog"))
            })
            .collect::<Result<Vec<_>, _>>()?,
    }))
}

#[utoipa::path(put,operation_id="forge_attach_repository",path="/api/v1/catalog/repositories/{id}/group",tag="namespaces",params(("id"=Uuid,Path)),request_body=AttachRepository,responses((status=200,body=AttachReadback),(status=409,description="Already attached or conflicting original operation")))]
pub(crate) async fn attach(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    axum::Extension(actor): axum::Extension<cicd_app::auth::AccessClaims>,
    identity: Option<axum::Extension<crate::request_identity::VerifiedRequestIdentity>>,
    Json(input): Json<AttachRepository>,
) -> Result<Json<AttachReadback>, ApiError> {
    if id.is_nil()
        || input.operation_id.is_nil()
        || input.group_id.is_nil()
        || crate::git_host::validate_repo_name(&input.slug).as_deref() != Ok(input.slug.as_str())
    {
        return Err(ApiError::bad_request("invalid_repository_attach"));
    }
    let payload = serde_json::to_value(&input)
        .map_err(|_| ApiError::bad_request("invalid_repository_attach"))?;
    let mut tx = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?
        .begin()
        .await
        .map_err(catalog_database_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,2))")
        .bind(input.operation_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(catalog_database_error)?;
    if let Some(old)=sqlx::query("SELECT repository_id,actor_id,command,readback FROM repository_attach_operations WHERE operation_id=$1").bind(input.operation_id).fetch_optional(&mut *tx).await.map_err(catalog_database_error)? {
        if old.get::<Uuid,_>("repository_id")!=id || old.get::<Uuid,_>("actor_id")!=actor.sub || old.get::<serde_json::Value,_>("command")!=payload {return Err(ApiError::conflict("repository_attach_payload_conflict"));}
        let readback=serde_json::from_value(old.get("readback")).map_err(|_| ApiError::service_unavailable("invalid_repository_attach_readback"))?;
        return Ok(Json(readback));
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,3))")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(catalog_database_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
        .bind(input.group_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(catalog_database_error)?;
    crate::namespace::binding_on(&mut *tx, input.group_id)
        .await?
        .ok_or_else(|| ApiError::conflict("managed_git_group_required"))?;
    if sqlx::query_scalar::<_, Option<String>>("SELECT forge_effective_group_state($1)")
        .bind(input.group_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(catalog_database_error)?
        .as_deref()
        != Some("active")
    {
        return Err(ApiError::conflict("namespace_resource_read_only"));
    }
    let repo = sqlx::query(
        "SELECT r.group_id,r.kind,r.storage_name,r.ready,s.visibility FROM repository_catalog r JOIN repositories s ON s.id=r.id WHERE r.id=$1 FOR UPDATE OF r,s",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(catalog_database_error)?
    .ok_or_else(ApiError::not_found)?;
    if repo.get::<Option<Uuid>, _>("group_id").is_some() {
        return Err(ApiError::conflict("repository_already_attached"));
    }
    if !repo.get::<bool, _>("ready") {
        return Err(ApiError::conflict("repository_initialization_pending"));
    }
    if repo.get::<String, _>("kind") == "hosted" {
        let storage: String = repo
            .try_get("storage_name")
            .map_err(catalog_database_error)?;
        crate::git_host::validate_repo_name(&storage).map_err(ApiError::bad_request)?;
        if !tokio::fs::try_exists(state.git.root.join(format!("{storage}.git/HEAD")))
            .await
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?
        {
            return Err(ApiError::conflict("historical_repository_storage_missing"));
        }
    }
    if let Some(expected) = &input.expected_source {
        let identity = identity
            .as_ref()
            .map(|value| &value.0)
            .ok_or_else(ApiError::forbidden)?;
        if !identity
            .central
            .as_ref()
            .is_some_and(|actor| actor.is_human())
            || actor.role != "admin"
            || repo.get::<String, _>("kind") != "hosted"
            || repo.get::<String, _>("visibility") != expected.visibility
            || !crate::registered_source::full_branch(&expected.git_ref)
            || !cicd_domain::image_build::valid_commit(&expected.commit)
        {
            return Err(ApiError::forbidden());
        }
        identity.require_scope("ci-cd:write")?;
        let target:(Uuid,Uuid,i64)=sqlx::query_as("SELECT registry_instance_id,space_id,revision FROM forge_space_catalog WHERE group_id=$1 AND state='active'").bind(input.group_id).fetch_one(&mut *tx).await.map_err(catalog_database_error)?;
        let space = SpaceRef {
            registry_instance_id: target.0,
            space_id: target.1,
        };
        let proof = identity
            .confirm_spaces(
                crate::space_admission::client().await?,
                std::slice::from_ref(&space),
            )
            .await?;
        crate::space_admission::validate_repository_proof(
            &proof,
            &identity.space_identity()?,
            identity.claims.exp,
            &space,
            target.2,
            "active",
            true,
        )?;
        let clock = crate::git_host::GitDeadline::admission(&proof);
        let storage: String = repo
            .try_get("storage_name")
            .map_err(catalog_database_error)?;
        crate::git_host::verify_owned_reference(
            &state.git,
            &storage,
            &expected.git_ref,
            &expected.commit,
            clock,
        )
        .await?;
        clock.bind_commit_clock(&mut tx).await?;
    }
    let occupied: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM repository_catalog WHERE group_id=$1 AND slug=$2)",
    )
    .bind(input.group_id)
    .bind(&input.slug)
    .fetch_one(&mut *tx)
    .await
    .map_err(catalog_database_error)?;
    if occupied {
        return Err(ApiError::conflict("repository_slug_already_used"));
    }
    sqlx::query("UPDATE repository_catalog SET group_id=$2,slug=$3 WHERE id=$1")
        .bind(id)
        .bind(input.group_id)
        .bind(&input.slug)
        .execute(&mut *tx)
        .await
        .map_err(catalog_database_error)?;
    let result = AttachReadback {
        operation_id: input.operation_id,
        repository_id: id,
        group_id: input.group_id,
        slug: input.slug,
    };
    sqlx::query("INSERT INTO repository_attach_operations(operation_id,repository_id,actor_id,command,readback) VALUES($1,$2,$3,$4,$5)").bind(result.operation_id).bind(id).bind(actor.sub).bind(payload).bind(serde_json::to_value(&result).map_err(|_| ApiError::bad_request("invalid_repository_attach"))?).execute(&mut *tx).await.map_err(catalog_database_error)?;
    tx.commit().await.map_err(catalog_database_error)?;
    Ok(Json(result))
}

#[utoipa::path(post,operation_id="forge_repository_catalog_create",path="/api/v1/git-groups/{id}/repositories",tag="namespaces",params(("id"=Uuid,Path)),request_body=CreateRepository,responses((status=200,description="Original ID replay or created catalog repository"),(status=409,description="Payload or namespace conflict")))]
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    Path(group): Path<Uuid>,
    axum::Extension(identity): axum::Extension<crate::request_identity::VerifiedRequestIdentity>,
    Json(input): Json<CreateRepository>,
) -> Result<Json<serde_json::Value>, ApiError> {
    create_catalog_repository(state, group, input, CreationAuthority::Request(&identity)).await
}

pub(crate) enum CreationAuthority<'a> {
    Request(&'a crate::request_identity::VerifiedRequestIdentity),
    Planned(&'a pdlc_shared::space_lifecycle::SpaceOwnerAuthority),
}

pub(crate) async fn create_catalog_repository(
    state: Arc<AppState>,
    group: Uuid,
    input: CreateRepository,
    authority: CreationAuthority<'_>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (identity, planned_clock) = match authority {
        CreationAuthority::Request(identity) => (Some(identity), None),
        CreationAuthority::Planned(owner)
            if owner.is_current()
                && input.kind == "hosted"
                && input.import_source.is_none()
                && input.initial_document.is_none() =>
        {
            (
                None,
                Some(crate::git_host::GitDeadline::native(
                    owner.monotonic_deadline(),
                )?),
            )
        }
        _ => return Err(ApiError::forbidden()),
    };
    if input.id.is_nil()
        || crate::git_host::validate_repo_name(&input.slug).as_deref() != Ok(input.slug.as_str())
        || !matches!(input.kind.as_str(), "hosted" | "external")
        || !matches!(input.visibility.as_str(), "public" | "private")
    {
        return Err(ApiError::bad_request("invalid_repository_properties"));
    }
    if (input.kind == "external") != input.external_url.is_some() {
        return Err(ApiError::bad_request("repository_source_required"));
    }
    if let Some(raw) = &input.external_url {
        cicd_domain::repository_url::validate_repository_url(raw).map_err(ApiError::bad_request)?;
    }
    if let Some(document) = &input.initial_document {
        let identity = identity.ok_or_else(ApiError::forbidden)?;
        if input.kind != "hosted"
            || !identity
                .central
                .as_ref()
                .is_some_and(|actor| actor.is_human())
            || identity.claims.role != "admin"
            || document.markdown.trim().is_empty()
            || document.markdown.contains('\0')
            || document.markdown.len() > crate::pulls::MAX_BLOB_LEN
            || document.approved_unix_seconds <= 0
        {
            return Err(ApiError::bad_request("invalid_initial_project_document"));
        }
        identity.require_scope("ci-cd:write")?;
    }
    if let Some(source) = &input.import_source {
        let identity = identity.ok_or_else(ApiError::forbidden)?;
        if input.kind != "hosted"
            || source.repository.repository_id == input.id
            || source.repository.repository_id.is_nil()
            || !source.source_space.valid()
            || !source.git_ref.starts_with("refs/heads/")
            || !cicd_domain::image_build::valid_commit(&source.commit)
            || !identity
                .central
                .as_ref()
                .is_some_and(|actor| actor.is_human())
            || identity.claims.role != "admin"
        {
            return Err(ApiError::bad_request("invalid_hosted_import_source"));
        }
        identity.require_scope("ci-cd:write")?;
        let instance = std::env::var("CICD_NAMESPACE__INSTANCE_ID")
            .ok()
            .and_then(|value| value.parse::<Uuid>().ok())
            .ok_or_else(ApiError::unavailable)?;
        if source.repository.forge_instance_id != instance {
            return Err(ApiError::forbidden());
        }
    }
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let mut payload = serde_json::to_value(&input)
        .map_err(|_| ApiError::bad_request("invalid_repository_command"))?;
    if planned_clock.is_some() {
        // Persist the exact internal initialization intent with the catalog operation.
        payload["initialize_default_branch"] = serde_json::Value::Bool(true);
    }
    let mut lease = state
        .namespace_admission_pool
        .as_ref()
        .ok_or_else(ApiError::unavailable)?
        .begin()
        .await
        .map_err(catalog_database_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,3))")
        .bind(input.id.to_string())
        .execute(&mut *lease)
        .await
        .map_err(catalog_database_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
        .bind(group.to_string())
        .execute(&mut *lease)
        .await
        .map_err(catalog_database_error)?;
    crate::namespace::binding_on(&mut *lease, group)
        .await?
        .ok_or_else(|| ApiError::service_unavailable("namespace_projection_missing"))?;
    let group_slug: Option<String> = sqlx::query_scalar("SELECT g.slug FROM git_groups g JOIN forge_space_catalog c ON c.group_id=g.id WHERE g.id=$1 AND c.state='active'").bind(group).fetch_optional(&mut *lease).await.map_err(catalog_database_error)?;
    let group_slug =
        group_slug.ok_or_else(|| ApiError::conflict("namespace_resource_read_only"))?;

    let target_clock = if input.import_source.is_some() || input.initial_document.is_some() {
        let identity = identity.ok_or_else(ApiError::forbidden)?;
        let target: (Uuid,Uuid,i64) = sqlx::query_as("SELECT registry_instance_id,space_id,revision FROM forge_space_catalog WHERE group_id=$1 AND state='active'")
            .bind(group).fetch_one(&mut *lease).await.map_err(catalog_database_error)?;
        let target_space = SpaceRef {
            registry_instance_id: target.0,
            space_id: target.1,
        };
        let proof = identity
            .confirm_spaces(
                crate::space_admission::client().await?,
                std::slice::from_ref(&target_space),
            )
            .await?;
        crate::space_admission::validate_repository_proof(
            &proof,
            &identity.space_identity()?,
            identity.claims.exp,
            &target_space,
            target.2,
            "active",
            true,
        )?;
        Some(crate::git_host::GitDeadline::admission(&proof))
    } else {
        planned_clock
    };

    // A confirmed destination belongs to its current group. Reading the
    // original operation does not require the source repository still to exist.
    if let Some(row) =
        sqlx::query("SELECT group_id,create_command,ready FROM repository_catalog WHERE id=$1")
            .bind(input.id)
            .fetch_optional(&mut *lease)
            .await
            .map_err(catalog_database_error)?
    {
        if row.get::<Option<Uuid>, _>("group_id") != Some(group)
            || row.get::<Option<serde_json::Value>, _>("create_command") != Some(payload.clone())
        {
            return Err(ApiError::conflict("repository_operation_payload_conflict"));
        }
        if row.get::<bool, _>("ready") {
            if let Some(clock) = target_clock {
                clock.require()?;
            }
            lease.commit().await.map_err(catalog_database_error)?;
            return Ok(Json(
                serde_json::json!({"id":input.id,"group_id":group,"slug":input.slug,"kind":input.kind,"ready":true,"public_name":format!("{group_slug}/{}",input.slug)}),
            ));
        }
    }

    let import = if let Some(source) = &input.import_source {
        // Existing repository writes take this same shared identity lock.
        // Hold the exclusive source lock until its refs have been copied and verified.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,3))")
            .bind(source.repository.repository_id.to_string())
            .execute(&mut *lease)
            .await
            .map_err(catalog_database_error)?;
        let existing = sqlx::query("SELECT r.storage_name,r.group_id,s.visibility FROM repository_catalog r
             JOIN repositories s ON s.id=r.id JOIN forge_space_catalog c ON c.group_id=r.group_id
             WHERE r.id=$1 AND r.kind='hosted' AND r.ready AND c.registry_instance_id=$2 AND c.space_id=$3")
            .bind(source.repository.repository_id).bind(source.source_space.registry_instance_id).bind(source.source_space.space_id)
            .fetch_optional(&mut *lease).await.map_err(catalog_database_error)?.ok_or_else(ApiError::not_found)?;
        let source_group: Uuid = existing.get("group_id");
        sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
            .bind(source_group.to_string())
            .execute(&mut *lease)
            .await
            .map_err(catalog_database_error)?;
        let source_storage: String = existing.get("storage_name");
        if existing.get::<String, _>("visibility") == "private" && input.visibility != "private" {
            return Err(ApiError::forbidden());
        }
        let source_proof = crate::space_admission::repository(
            pool,
            &source_storage,
            identity.ok_or_else(ApiError::forbidden)?,
            false,
        )
        .await?;
        let clock = crate::git_host::GitDeadline::admission(&source_proof)
            .intersect(target_clock.ok_or_else(ApiError::forbidden)?);
        clock.require()?;
        Some((source_storage, source, clock))
    } else {
        None
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,1))")
        .bind(input.id.to_string())
        .execute(&mut *lease)
        .await
        .map_err(catalog_database_error)?;
    // Catalog intent commits before filesystem work; replays use the same opaque path.
    let mut tx = pool.begin().await.map_err(catalog_database_error)?;
    if let Some(clock) = import.as_ref().map(|(_, _, clock)| *clock).or(target_clock) {
        clock.bind_commit_clock(&mut tx).await?;
    }
    let storage = format!("ns-{}", input.id.simple());
    if let Some(row) =
        sqlx::query("SELECT group_id,create_command,ready FROM repository_catalog WHERE id=$1")
            .bind(input.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(catalog_database_error)?
    {
        if row.get::<Option<Uuid>, _>("group_id") != Some(group)
            || row.get::<Option<serde_json::Value>, _>("create_command") != Some(payload.clone())
        {
            return Err(ApiError::conflict("repository_operation_payload_conflict"));
        }
        if row.get::<bool, _>("ready") {
            tx.commit().await.map_err(catalog_database_error)?;
            lease.commit().await.map_err(catalog_database_error)?;
            return Ok(Json(
                serde_json::json!({"id":input.id,"group_id":group,"slug":input.slug,"kind":input.kind,"ready":true,"public_name":format!("{group_slug}/{}",input.slug)}),
            ));
        }
    } else {
        sqlx::query("INSERT INTO repositories(id,name,visibility) VALUES($1,$2,$3)")
            .bind(input.id)
            .bind(&storage)
            .bind(&input.visibility)
            .execute(&mut *tx)
            .await
            .map_err(catalog_database_error)?;
        sqlx::query("INSERT INTO repository_catalog(id,group_id,slug,kind,storage_name,external_url,provider_refs,create_command,ready) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(id) DO UPDATE SET group_id=EXCLUDED.group_id,slug=EXCLUDED.slug,kind=EXCLUDED.kind,storage_name=EXCLUDED.storage_name,external_url=EXCLUDED.external_url,provider_refs=EXCLUDED.provider_refs,create_command=EXCLUDED.create_command,ready=EXCLUDED.ready")
            .bind(input.id).bind(group).bind(&input.slug).bind(&input.kind).bind(if input.kind=="hosted" {Some(storage.as_str())}else{None}).bind(&input.external_url).bind(&input.provider_refs).bind(payload).bind(input.kind=="external").execute(&mut *tx).await.map_err(catalog_database_error)?;
    }
    tx.commit().await.map_err(catalog_database_error)?;
    if input.kind == "hosted" {
        crate::git_host::ensure_owned_bare_repository(&state.git, &storage, input.id).await?;
        if let Some((source_storage, source, clock)) = import {
            crate::git_host::import_owned_repository_history(
                &state.git,
                &source_storage,
                &storage,
                &source.git_ref,
                &source.commit,
                clock,
            )
            .await?;
            if let Some(document) = &input.initial_document {
                crate::git_host::append_imported_project_document(
                    &state.git,
                    &storage,
                    input.id,
                    document,
                    &source.git_ref,
                    &source.commit,
                    clock,
                )
                .await?;
            }
            let mut ready = pool.begin().await.map_err(catalog_database_error)?;
            clock.bind_commit_clock(&mut ready).await?;
            sqlx::query("UPDATE repository_catalog SET ready=true WHERE id=$1")
                .bind(input.id)
                .execute(&mut *ready)
                .await
                .map_err(catalog_database_error)?;
            ready.commit().await.map_err(catalog_database_error)?;
        } else if let Some(document) = &input.initial_document {
            let clock = target_clock.ok_or_else(ApiError::forbidden)?;
            crate::git_host::initialize_project_document(
                &state.git, &storage, input.id, document, clock,
            )
            .await?;
            let mut ready = pool.begin().await.map_err(catalog_database_error)?;
            clock.bind_commit_clock(&mut ready).await?;
            sqlx::query("UPDATE repository_catalog SET ready=true WHERE id=$1")
                .bind(input.id)
                .execute(&mut *ready)
                .await
                .map_err(catalog_database_error)?;
            ready.commit().await.map_err(catalog_database_error)?;
        } else if let Some(clock) = planned_clock {
            let created_at: time::OffsetDateTime =
                sqlx::query_scalar("SELECT created_at FROM repositories WHERE id=$1")
                    .bind(input.id)
                    .fetch_one(pool)
                    .await
                    .map_err(catalog_database_error)?;
            crate::git_host::initialize_empty_main(
                &state.git, &storage, input.id, created_at, clock,
            )
            .await?;
            let mut ready = pool.begin().await.map_err(catalog_database_error)?;
            clock.bind_commit_clock(&mut ready).await?;
            sqlx::query("UPDATE repository_catalog SET ready=true WHERE id=$1")
                .bind(input.id)
                .execute(&mut *ready)
                .await
                .map_err(catalog_database_error)?;
            ready.commit().await.map_err(catalog_database_error)?;
        } else {
            sqlx::query("UPDATE repository_catalog SET ready=true WHERE id=$1")
                .bind(input.id)
                .execute(pool)
                .await
                .map_err(catalog_database_error)?;
        }
    }
    lease.commit().await.map_err(catalog_database_error)?;
    Ok(Json(
        serde_json::json!({"id":input.id,"group_id":group,"slug":input.slug,"kind":input.kind,"ready":true,"public_name":format!("{group_slug}/{}",input.slug)}),
    ))
}

pub async fn storage_by_id(pool: &PgPool, id: Uuid) -> Result<String, ApiError> {
    let row = sqlx::query("SELECT storage_name,kind,ready FROM repository_catalog WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(catalog_database_error)?
        .ok_or_else(ApiError::not_found)?;
    if row.get::<String, _>("kind") != "hosted" {
        return Err(ApiError::bad_request(
            "external_repository_has_no_local_pull_requests",
        ));
    }
    if !row.get::<bool, _>("ready") {
        return Err(ApiError::service_unavailable(
            "repository_initialization_pending",
        ));
    }
    row.try_get("storage_name").map_err(ApiError::internal)
}
#[utoipa::path(get,operation_id="forge_repository_catalog_get",path="/api/v1/catalog/repositories/{id}",tag="namespaces",params(("id"=Uuid,Path)),responses((status=200,body=CatalogRepository)))]
pub async fn get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    request: axum::extract::Request,
) -> Result<axum::response::Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let identity = request
        .extensions()
        .get::<crate::request_identity::VerifiedRequestIdentity>()
        .cloned();
    drop(request);
    // Native credentials reached this handler only after the middleware checked
    // the exact repository against token_project_id and api:read. They do not
    // borrow a human catalog policy or obtain access to the catalog collection.
    let admission = if identity
        .as_ref()
        .is_some_and(|identity| identity.claims.role == "service_account")
    {
        None
    } else {
        crate::space_admission::catalog_read(pool, identity).await?
    };
    let groups = admission.as_ref().map(|scope| scope.groups.as_slice());
    use axum::response::IntoResponse;
    let Some(repository) = get_core(pool, &state.git.root, id, groups).await? else {
        return match admission {
            Some(scope) => scope.response(ApiError::not_found().into_response()),
            None => Err(ApiError::not_found()),
        };
    };
    let response = Json(repository).into_response();
    match admission {
        Some(scope) => scope.response(response),
        None => Ok(response),
    }
}

/// Typed metadata accessor, not a human permission. HTTP adapters pass the
/// admitted group filter; existing sync adapters retain their separate ACL.
/// Their common admission remains a serving-cohort gate.
pub(crate) async fn get_core(
    pool: &PgPool,
    git_root: &std::path::Path,
    id: Uuid,
    groups: Option<&[Uuid]>,
) -> Result<Option<CatalogRepository>, RepositoryAccessError> {
    Ok(get_many_core(pool, git_root, &[id], groups)
        .await?
        .remove(&id))
}

pub(crate) async fn get_many_core(
    pool: &PgPool,
    git_root: &std::path::Path,
    ids: &[Uuid],
    groups: Option<&[Uuid]>,
) -> Result<HashMap<Uuid, CatalogRepository>, RepositoryAccessError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let values: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
           'id',r.id,'group_id',r.group_id,'slug',r.slug,'kind',r.kind,'ready',r.ready,
           'external_url',r.external_url,'provider_refs',r.provider_refs,
           'public_name',COALESCE(g.slug||'/'||r.slug,r.slug),'storage_name',r.storage_name,
           'visibility',s.visibility,'namespace',CASE WHEN c.space_id IS NOT NULL
             THEN jsonb_build_object('registry_instance_id',c.registry_instance_id,'namespace_id',c.space_id)
             ELSE NULL END,'state',c.state)
         FROM repository_catalog r JOIN repositories s ON s.id=r.id
         LEFT JOIN git_groups g ON g.id=r.group_id LEFT JOIN forge_space_catalog c ON c.group_id=r.group_id
         WHERE r.id=ANY($1) AND ($2::uuid[] IS NULL OR r.group_id=ANY($2))",
    )
    .bind(ids)
    .bind(groups)
    .fetch_all(pool)
    .await?;
    let mut repositories: Vec<CatalogRepository> = values
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|_| RepositoryAccessError::InvalidMetadata)?;
    let mut group_ids: Vec<_> = repositories
        .iter()
        .filter_map(|repo| repo.group_id)
        .collect();
    group_ids.sort_unstable();
    group_ids.dedup();
    let bindings = crate::namespace::bindings_on(pool, &group_ids).await?;
    for repository in &mut repositories {
        let binding = repository
            .group_id
            .as_ref()
            .and_then(|group| bindings.get(group));
        confirm_repository_identity(repository, binding)?;
        check_availability(git_root, repository).await;
        repository.clone_url = if repository.kind == "external" {
            repository.external_url.clone()
        } else if repository.group_id.is_some() {
            let (group, slug) = repository
                .public_name
                .split_once('/')
                .ok_or(RepositoryAccessError::InvalidMetadata)?;
            Some(public_git_url(group, slug)?)
        } else {
            None
        };
    }
    Ok(repositories
        .into_iter()
        .map(|repo| (repo.id, repo))
        .collect())
}

fn confirm_repository_identity(
    repository: &mut CatalogRepository,
    binding: Option<&pdlc_shared::resource_context::NamespaceRef>,
) -> Result<(), crate::namespace::ProjectionError> {
    if repository.namespace.as_ref() != binding {
        return Err(crate::namespace::ProjectionError::Invalid);
    }
    repository.forge_instance_id = binding
        .map(|_| crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID"))
        .transpose()?;
    Ok(())
}

async fn check_availability(git_root: &std::path::Path, repository: &mut CatalogRepository) {
    if repository.kind == "hosted" && repository.ready {
        let available = match repository.storage_name.as_deref() {
            Some(storage) if crate::git_host::validate_repo_name(storage).is_ok() => {
                tokio::fs::try_exists(git_root.join(format!("{storage}.git/HEAD")))
                    .await
                    .unwrap_or(false)
            }
            _ => false,
        };
        if !available {
            repository.availability = Some("storage_unavailable_restore_required".into());
        }
    }
}
#[utoipa::path(get,operation_id="forge_repository_catalog_pulls",path="/api/v1/catalog/repositories/{id}/pulls",tag="pulls",params(PullRequestListParams,("id"=Uuid,Path)),responses((status=200,body=ResourcePage<PullRequest>)))]
pub(crate) async fn pulls(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(params): Query<PullRequestListParams>,
) -> Result<Json<ResourcePage<PullRequest>>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let storage = storage_by_id(pool, id).await?;
    crate::pulls::page_for_repository(pool, &storage, params).await
}
#[utoipa::path(get,operation_id="forge_repository_catalog_pull",path="/api/v1/catalog/repositories/{id}/pulls/{number}",tag="pulls",params(("id"=Uuid,Path),("number"=i32,Path)),responses((status=200,body=crate::pulls::PullRequest)))]
pub async fn pull(
    State(state): State<Arc<AppState>>,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<crate::pulls::PullRequest>, ApiError> {
    let storage = storage_by_id(state.pool.as_ref().ok_or_else(ApiError::unavailable)?, id).await?;
    Ok(Json(
        crate::pulls::get_for_repository(
            state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
            &storage,
            number,
        )
        .await?,
    ))
}
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreatePull {
    pub primary_task: pdlc_shared::resource_context::TaskRef,
    pub title: String,
    pub description: Option<String>,
    pub source_branch: String,
    pub target_branch: String,
}
#[utoipa::path(post,operation_id="forge_repository_catalog_create_pull",path="/api/v1/catalog/repositories/{id}/pulls",tag="pulls",params(("id"=Uuid,Path)),request_body=CreatePull,responses((status=200,body=crate::pulls::PullRequest)))]
pub(crate) async fn create_pull(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    claims: Option<axum::Extension<cicd_app::auth::AccessClaims>>,
    permit: Option<axum::Extension<crate::pulls::RepositoryWrite>>,
    identity: Option<axum::Extension<crate::request_identity::VerifiedRequestIdentity>>,
    Json(input): Json<CreatePull>,
) -> Result<Json<crate::pulls::PullRequest>, ApiError> {
    let storage = storage_by_id(state.pool.as_ref().ok_or_else(ApiError::unavailable)?, id).await?;
    crate::pulls::create_in_repository(
        state,
        claims.map(|v| v.0),
        permit.map(|v| v.0),
        identity.map(|v| v.0),
        crate::pulls::CreatePullRequest {
            primary_task: input.primary_task,
            repository_name: storage,
            title: input.title,
            description: input.description,
            source_branch: input.source_branch,
            target_branch: input.target_branch,
            author: None,
        },
    )
    .await
}
#[utoipa::path(post,operation_id="forge_repository_catalog_pull_action",path="/api/v1/catalog/repositories/{id}/pulls/{number}/action",tag="pulls",params(("id"=Uuid,Path),("number"=i32,Path)),request_body=crate::pulls::PrAction,responses((status=200,body=crate::pulls::PullRequest)))]
pub async fn pull_action(
    State(state): State<Arc<AppState>>,
    Path((id, number)): Path<(Uuid, i32)>,
    extensions: axum::http::Extensions,
    Json(input): Json<crate::pulls::PrAction>,
) -> Result<Json<crate::pulls::PullRequest>, ApiError> {
    let storage = storage_by_id(state.pool.as_ref().ok_or_else(ApiError::unavailable)?, id).await?;
    crate::pulls::act_in_repository(state, storage, number, extensions, input).await
}
