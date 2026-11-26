//! Forge catalog and execution history scoped by admitted owner spaces.
use crate::api::{ApiError, AppState};
use crate::api::authz_mw::VerifiedRequestIdentity;
use crate::space_admission::CatalogRead;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use cicd_infra::project_access::view_repository_predicate;
use pdlc_auth_core::service_bridge::{SpaceAdmissionError, SpaceCatalogClient};
use pdlc_shared::{
    project_spaces::ProjectContextSelector,
    space_access::{ProjectRef, SpaceRef},
    space_catalog::{SpaceCatalogQuery, VisibleSpaceCatalogV2},
    view_selection::{VIEW_REPOSITORY_PAGE_SIZE, ViewRepositoryPage, ViewSelection, ViewSelectionQuery},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

static SPACE_CATALOG: tokio::sync::OnceCell<SpaceCatalogClient> = tokio::sync::OnceCell::const_new();

#[utoipa::path(get,operation_id="forge_visible_platform_spaces",path="/api/v1/view-spaces",
    tag="workspace-spaces",params(("limit"=Option<i64>,Query,minimum=1,maximum=10),
        ("offset"=Option<i64>,Query,minimum=0),("q"=Option<String>,Query,max_length=200),("view_spaces"=Option<String>,Query,description="Include display labels for the selected space refs")),
    responses((status=200,body=VisibleSpaceCatalogV2),(status=400),(status=403),(status=503)))]
pub(crate) async fn view_spaces(
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<SpaceCatalogQuery>,
) -> Result<Response, ApiError> {
    if !query.valid() {
        return Err(ApiError::bad_request("invalid_space_catalog_query"));
    }
    identity.require_scope("ci-cd:read")?;
    let actor = identity.central.as_ref().ok_or_else(ApiError::forbidden)?;
    let client = SPACE_CATALOG.get_or_try_init(|| async {
        let url = std::env::var("CICD_SPACES__ADMISSION_URL")
            .map_err(|_| ApiError::service_unavailable("space_catalog_not_configured"))?;
        let token = std::env::var("CICD_SPACES__ADMISSION_TOKEN")
            .map_err(|_| ApiError::service_unavailable("space_catalog_not_configured"))?;
        SpaceCatalogClient::new(&url, token, "ci-cd")
            .map_err(|_| ApiError::service_unavailable("space_catalog_configuration_invalid"))
    }).await?;
    let read = client.query(&crate::central_auth::BRIDGE, actor, &query).await.map_err(|error| match error {
        SpaceAdmissionError::Expired => ApiError::forbidden(),
        _ => ApiError::service_unavailable("space_catalog_unavailable"),
    })?;
    let page = read.into_catalog().map_err(crate::space_admission::owner_error)?;
    identity.original_deadline()?;
    let mut response = Json(page).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

#[derive(Debug, Serialize, sqlx::FromRow, utoipa::ToSchema)]
pub struct WorkspaceSpace {
    pub registry_instance_id: Uuid,
    pub space_id: Uuid,
    pub slug: String,
    pub name: String,
    pub state: String,
    pub group_id: Option<Uuid>,
    pub group_slug: Option<String>,
    pub repositories: Option<i64>,
    pub latest_status: Option<String>,
}
#[derive(Serialize, utoipa::ToSchema)]
pub struct WorkspaceSpacePage {
    pub items: Vec<WorkspaceSpace>,
    pub total: i64,
}
#[derive(Default, Deserialize, utoipa::IntoParams)]
pub struct WorkspaceQuery {
    pub view_spaces: Option<String>,
    pub view_projects: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub search: Option<String>,
    pub repository_id: Option<Uuid>,
    pub configuration_id: Option<Uuid>,
    pub status: Option<String>,
    pub git_ref: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub environment_id: Option<Uuid>,
    pub approval_state: Option<String>,
}
impl WorkspaceQuery {
    fn selection(&self) -> Result<ViewSelection, ApiError> {
        parse_view_selection(self.view_spaces.clone(), self.view_projects.clone())
    }

    fn bounds(&self) -> (i64, i64) {
        (
            self.limit.unwrap_or(50).clamp(1, 100),
            self.offset.unwrap_or(0).max(0),
        )
    }
    fn search(&self) -> String {
        self.search.as_deref().unwrap_or("").trim().to_lowercase()
    }
}
pub(crate) fn parse_view_selection(
    view_spaces: Option<String>,
    view_projects: Option<String>,
) -> Result<ViewSelection, ApiError> {
    ViewSelectionQuery { view_spaces, view_projects }.checked()
        .map_err(|error| ApiError::bad_request(error.to_string()))
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct ViewProjectQuery {
    view_spaces: Option<String>,
    view_projects: Option<String>,
    q: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ViewProjectChoice {
    project: ProjectRef,
    name: String,
    key: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ViewProjectPage {
    items: Vec<ViewProjectChoice>,
    total: u64,
}

#[utoipa::path(
    get, path="/api/v1/view-projects", params(ViewProjectQuery), tag="workspace-spaces",
    responses((status=200,body=ViewProjectPage),(status=400),(status=403),(status=503))
)]
pub(crate) async fn view_projects(
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ViewProjectQuery>,
) -> Result<Response, ApiError> {
    let view = ViewSelectionQuery { view_spaces: query.view_spaces, view_projects: query.view_projects }
        .checked_catalog().map_err(|error| ApiError::bad_request(error.to_string()))?;
    let limit = query.limit.unwrap_or(20);
    let offset = query.offset.unwrap_or(0);
    let q = query.q.map(|q| q.trim().to_owned()).filter(|q| !q.is_empty());
    if !(1..=100).contains(&limit) || q.as_ref().is_some_and(|q| q.chars().count() > 200) {
        return Err(ApiError::bad_request("invalid_view_project_page"));
    }
    let proof = crate::space_admission::confirm_catalog_reader(&identity, &[]).await?;
    let selector = ProjectContextSelector::Catalog { selection: view, limit, offset, q, all_matching_spaces: false };
    let (actor, policy_revision) = crate::space_admission::reader_delegation(&proof)?;
    let result = crate::development_workspaces::tracker::project_contexts(
        selector, actor, policy_revision,
    ).await?;
    let items = result.projects.into_iter()
        .map(|item| ViewProjectChoice { project: item.links.project, name: item.name, key: item.key })
        .collect::<Vec<_>>();
    crate::space_admission::delegated_response(
        proof, result.actor.validity, Json(ViewProjectPage { items, total: result.total }).into_response(),
    )
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct WorkspaceSummary {
    pub spaces: i64,
    pub repositories: i64,
    pub configurations: i64,
    pub queued: i64,
    pub running: i64,
    pub failed: i64,
}
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExecutionRow {
    pub namespace: pdlc_shared::resource_context::NamespaceRef,
    pub id: Uuid,
    pub repository_id: Uuid,
    pub repository_name: String,
    pub configuration_id: Uuid,
    pub configuration_name: String,
    pub status: String,
    pub git_ref: String,
    pub created_at: DateTime<Utc>,
    pub pipeline_id: Option<Uuid>,
    pub commit_sha: Option<String>,
    pub environment_id: Option<Uuid>,
    pub environment_name: Option<String>,
    pub approval_state: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}
#[derive(Serialize, utoipa::ToSchema)]
pub struct ExecutionPage {
    pub items: Vec<ExecutionRow>,
    pub total: i64,
}
#[utoipa::path(get,operation_id="forge_workspace_all_pipelines",path="/api/v1/workspace-pipelines",tag="workspace-spaces",params(WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn all_pipelines(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(&state, &identity, None, None, query, false).await
}
#[utoipa::path(get,operation_id="forge_workspace_all_summary",path="/api/v1/workspace-summary",tag="workspace-spaces",params(ViewSelectionQuery),responses((status=200,body=WorkspaceSummary)))]
pub(crate) async fn all_summary(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<ViewSelectionQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let view = query.checked().map_err(|error| ApiError::bad_request(error.to_string()))?;
    let registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let catalog = view_catalog(pool, &identity, view, None).await?;
    let summary = summarize(pool, &catalog, None, Some(registry)).await?;
    catalog.response(Json(summary).into_response())
}

pub(crate) async fn view_catalog(
    pool: &PgPool,
    identity: &VerifiedRequestIdentity,
    view: ViewSelection,
    repository_ids: Option<Vec<Uuid>>,
) -> Result<CatalogRead, ApiError> {
    let registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool, identity, registry, view.spaces.clone(), &view,
        Some(ViewRepositoryPage { after: None, repository_ids }),
    ).await?;
    catalog.select_view(&view, scope.as_ref())
}

// Local filters, results and counts share one snapshot after owner replies.
pub(crate) async fn view_snapshot(pool: &PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx).await.map_err(ApiError::internal)?;
    Ok(tx)
}

pub(crate) async fn repository_in_view(
    snapshot: &mut sqlx::PgConnection,
    repository_id: Uuid,
    catalog: &CatalogRead,
) -> Result<bool, ApiError> {
    let (groups, repositories) = catalog.view_bindings();
    let predicate = view_repository_predicate(3, 4);
    sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT 1 FROM repository_catalog r
            WHERE r.id=$1 AND r.group_id=ANY($2::uuid[]) AND {predicate})"
    ))
    .bind(repository_id)
    .bind(&catalog.groups)
    .bind(groups)
    .bind(repositories)
    .fetch_one(snapshot)
    .await
    .map_err(ApiError::internal)
}

pub(crate) const REPOSITORY_CANDIDATE_PROBE: i64 = VIEW_REPOSITORY_PAGE_SIZE as i64 + 1;

pub(crate) fn bounded_repository_candidates(mut ids: Vec<Uuid>) -> Option<Vec<Uuid>> {
    if ids.len() > VIEW_REPOSITORY_PAGE_SIZE {
        return None;
    }
    ids.sort_unstable();
    Some(ids)
}

pub(crate) fn check_repository_candidates(expected: &[Uuid], actual: &[Uuid]) -> Result<(), ApiError> {
    // The owner already checked the sorted candidate set. A smaller set is covered.
    if actual.iter().any(|id| expected.binary_search(id).is_err()) {
        return Err(ApiError::service_unavailable("view_repository_candidates_changed"));
    }
    Ok(())
}

const LISTED_SPACE_STATE: &str = "c.state<>'archived'";

async fn summarize<'e>(
    db: impl sqlx::PgExecutor<'e>,
    scope: &CatalogRead,
    group: Option<Uuid>,
    registry: Option<Uuid>,
) -> Result<WorkspaceSummary, ApiError> {
    let (view_groups, view_repositories) = scope.view_bindings();
    let predicate = view_repository_predicate(3, 4);
    let sql = format!("WITH scoped_repositories AS (
        SELECT r.id FROM repository_catalog r
        WHERE r.group_id=ANY($1::uuid[]) AND ($2::uuid IS NULL OR r.group_id=$2)
          AND {predicate}
    ),
        scoped_configurations AS (SELECT id FROM projects WHERE repository_id IN (SELECT id FROM scoped_repositories))
        SELECT CASE WHEN $5::uuid IS NULL THEN 1 ELSE (
                   SELECT count(*) FROM forge_space_catalog c
                   WHERE c.registry_instance_id=$5 AND c.space_id=ANY($6::uuid[]) AND {LISTED_SPACE_STATE}
               ) END AS spaces,
               (SELECT count(*) FROM scoped_repositories) AS repositories,
               (SELECT count(*) FROM scoped_configurations) AS configurations,
               count(*) FILTER(WHERE status='queued') AS queued,
               count(*) FILTER(WHERE status='running') AS running,
               count(*) FILTER(WHERE status='failed') AS failed
        FROM pipelines WHERE project_id IN (SELECT id FROM scoped_configurations)");
    let ids = registry.map(|registry| local_space_ids(scope, registry));
    let row = sqlx::query(&sql)
        .bind(&scope.groups).bind(group).bind(view_groups).bind(view_repositories)
        .bind(registry).bind(ids)
        .fetch_one(db).await.map_err(ApiError::internal)?;
    Ok(WorkspaceSummary {
        spaces: row.get("spaces"),
        repositories: row.get("repositories"),
        configurations: row.get("configurations"),
        queued: row.get("queued"),
        running: row.get("running"),
        failed: row.get("failed"),
    })
}

fn local_space_ids(catalog: &CatalogRead, registry: Uuid) -> Vec<Uuid> {
    catalog.spaces.iter()
        .filter(|space| space.registry_instance_id == registry)
        .map(|space| space.space_id)
        .collect()
}

async fn space_group<'e>(db: impl sqlx::PgExecutor<'e>, catalog: &CatalogRead, space: SpaceRef) -> Result<Option<Uuid>, ApiError> {
    if !catalog.spaces.contains(&space) {
        return Err(ApiError::not_found());
    }
    sqlx::query_scalar("SELECT group_id FROM forge_space_catalog WHERE registry_instance_id=$1 AND space_id=$2")
        .bind(space.registry_instance_id).bind(space.space_id)
        .fetch_optional(db).await.map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}
const SPACE_COLUMNS: &str = "c.registry_instance_id,c.space_id,c.group_id,c.state,
    c.command#>>'{metadata,name}' AS name,c.command#>>'{metadata,slug}' AS slug,g.slug AS group_slug";
const SPACE_ROWS: &str = "FROM forge_space_catalog c LEFT JOIN git_groups g ON g.id=c.group_id";

fn space_metrics(scope: &str) -> String {
    format!("(SELECT count(*) FROM repository_catalog r WHERE r.group_id=c.group_id {scope}) AS repositories,
    (SELECT pl.status FROM pipelines pl JOIN projects p ON p.id=pl.project_id
     JOIN repository_catalog r ON r.id=p.repository_id WHERE r.group_id=c.group_id {scope}
     ORDER BY pl.created_at DESC,pl.id DESC LIMIT 1) AS latest_status")
}

#[derive(Deserialize, utoipa::IntoParams)]
pub(crate) struct WorkspaceListQuery {
    view_spaces: Option<String>,
    view_projects: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    search: Option<String>,
    /// Include repository and pipeline metrics for this page. Defaults to true.
    include_metrics: Option<bool>,
}

#[utoipa::path(get,operation_id="forge_workspace_space_list",path="/api/v1/workspace-spaces",tag="workspace-spaces",params(WorkspaceListQuery),responses((status=200,body=WorkspaceSpacePage),(status=503,description="Space admission unavailable")))]
pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Query(query): Query<WorkspaceListQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let view = parse_view_selection(query.view_spaces, query.view_projects)?;
    let search = query.search.as_deref().unwrap_or("").trim().to_lowercase();
    let include_metrics = query.include_metrics.unwrap_or(true);
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool, &identity, registry, view.spaces.clone(), &view, None,
    ).await?;
    let mut catalog = catalog.select_view(&view, scope.as_ref())?;
    let spaces = local_space_ids(&catalog, registry);
    let filter = format!(" WHERE c.registry_instance_id=$1 AND c.space_id=ANY($2::uuid[]) AND {LISTED_SPACE_STATE}
        AND position($3 in lower((c.command#>>'{{metadata,name}}') || ' ' || (c.command#>>'{{metadata,slug}}')))>0");
    let page_sql = format!(
        "SELECT {SPACE_COLUMNS}, NULL::bigint AS repositories, NULL::text AS latest_status
         {SPACE_ROWS}{filter} ORDER BY name,c.space_id LIMIT $4 OFFSET $5",
    );
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let page = || sqlx::query_as::<_, WorkspaceSpace>(&page_sql)
        .bind(registry).bind(&spaces).bind(&search).bind(limit).bind(offset);
    let probe = |ids: Vec<Uuid>| sqlx::query_scalar(
        "SELECT r.id FROM repository_catalog r JOIN forge_space_catalog c USING(group_id)
         WHERE c.registry_instance_id=$1 AND c.space_id=ANY($2) LIMIT $3",
    ).bind(registry).bind(ids).bind(REPOSITORY_CANDIDATE_PROBE);

    let mut candidates = None;
    if let Some(scope) = scope.as_ref().filter(|_| include_metrics) {
        let preview = page().fetch_all(pool).await.map_err(ApiError::internal)?;
        let ids: Vec<_> = preview.iter().map(|item| item.space_id).collect();
        candidates = if ids.is_empty() {
            Some(Vec::new())
        } else {
            let repos = probe(ids).fetch_all(pool).await.map_err(ApiError::internal)?;
            let candidates = bounded_repository_candidates(repos);
            catalog = crate::space_admission::with_view_metrics(
                catalog, &view, scope, candidates.clone(),
            ).await?;
            candidates
        };
    }
    let mut tx = view_snapshot(pool).await?;
    let mut items = page().fetch_all(&mut *tx).await.map_err(ApiError::internal)?;
    let total = sqlx::query_scalar(&format!("SELECT count(*) FROM forge_space_catalog c{filter}"))
        .bind(registry).bind(&spaces).bind(search)
        .fetch_one(&mut *tx).await.map_err(ApiError::internal)?;

    if include_metrics && !items.is_empty() {
        let ids: Vec<_> = items.iter().map(|item| item.space_id).collect();
        if let Some(expected) = candidates.as_deref() {
            check_repository_candidates(
                expected, &probe(ids.clone()).fetch_all(&mut *tx).await.map_err(ApiError::internal)?,
            )?;
        }
        let (groups, repositories) = catalog.view_bindings();
        let fields = space_metrics(&format!("AND {}", view_repository_predicate(3, 4)));
        let metrics: Vec<(Uuid, i64, Option<String>)> = sqlx::query_as(&format!(
            "SELECT c.space_id,{fields} FROM forge_space_catalog c
             WHERE c.registry_instance_id=$1 AND c.space_id=ANY($2::uuid[])",
        )).bind(registry).bind(&ids).bind(groups).bind(repositories)
            .fetch_all(&mut *tx).await.map_err(ApiError::internal)?;
        let mut metrics: std::collections::HashMap<_, _> = metrics.into_iter()
            .map(|(id, repositories, status)| (id, (repositories, status))).collect();
        for item in &mut items {
            if let Some((repositories, status)) = metrics.remove(&item.space_id) {
                item.repositories = Some(repositories);
                item.latest_status = status;
            }
        }
    }
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(WorkspaceSpacePage { items, total }).into_response())
}

#[utoipa::path(get,operation_id="forge_workspace_space_get",path="/api/v1/workspace-spaces/{registry}/{space}",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path)),responses((status=200,body=WorkspaceSpace)))]
pub(crate) async fn get(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, space)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let configured = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let reference = SpaceRef { registry_instance_id: registry, space_id: space };
    if registry != configured || !reference.valid() {
        return Err(ApiError::not_found());
    }
    let catalog = crate::space_admission::read_catalog(pool, &identity, Some(configured), Some(std::slice::from_ref(&reference))).await?;
    if !catalog.spaces.contains(&reference) {
        return Err(ApiError::not_found());
    }
    let fields = space_metrics("");
    let item: WorkspaceSpace = sqlx::query_as(&format!(
        "SELECT {SPACE_COLUMNS},{fields} {SPACE_ROWS} WHERE c.registry_instance_id=$1 AND c.space_id=$2"
    ))
    .bind(registry).bind(space).fetch_optional(pool).await.map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    catalog.response(Json(item).into_response())
}

#[utoipa::path(get,operation_id="forge_workspace_summary",path="/api/v1/workspace-spaces/{registry}/{space}/summary",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),ViewSelectionQuery),responses((status=200,body=WorkspaceSummary)))]
pub(crate) async fn summary(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<ViewSelectionQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let view = query.checked().map_err(|error| ApiError::bad_request(error.to_string()))?;
    let configured = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let space = SpaceRef { registry_instance_id: registry, space_id: namespace };
    if registry != configured || !space.valid() {
        return Err(ApiError::not_found());
    }
    let mut requested = view.spaces.clone().unwrap_or_default();
    requested.push(space.clone());
    let (registries, spaces) = crate::space_admission::space_ref_columns(view.spaces.as_deref());
    let space_filter = cicd_infra::project_access::candidate_space_predicate("c", 3);
    let probe_sql = format!(
        "SELECT r.id FROM repository_catalog r JOIN forge_space_catalog c USING(group_id)
         WHERE c.registry_instance_id=$1 AND c.space_id=$2 AND {space_filter} LIMIT $5"
    );
    let probe = || sqlx::query_scalar(&probe_sql).bind(registry).bind(namespace)
        .bind(registries.as_deref()).bind(spaces.as_deref()).bind(REPOSITORY_CANDIDATE_PROBE);
    let repository_ids = if view.projects.as_ref().is_some_and(|projects| !projects.is_empty()) {
        bounded_repository_candidates(probe().fetch_all(pool).await.map_err(ApiError::internal)?)
    } else { None };
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool, &identity, configured, Some(requested), &view,
        Some(ViewRepositoryPage { after: None, repository_ids: repository_ids.clone() }),
    ).await?;
    let mut tx = view_snapshot(pool).await?;
    if let Some(expected) = repository_ids.as_deref() {
        check_repository_candidates(
            expected, &probe().fetch_all(&mut *tx).await.map_err(ApiError::internal)?,
        )?;
    }
    let group = space_group(&mut *tx, &catalog, space.clone()).await?;
    let catalog = catalog.select_view(&view, scope.as_ref())?;
    let includes_space = catalog.spaces.contains(&space);
    if group.is_none() || !includes_space {
        return catalog.response(Json(WorkspaceSummary {
            spaces: i64::from(includes_space),
            repositories: 0, configurations: 0, queued: 0, running: 0, failed: 0,
        }).into_response());
    }
    let summary = summarize(&mut *tx, &catalog, group, None).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(summary).into_response())
}
#[utoipa::path(get,operation_id="forge_workspace_pipelines",path="/api/v1/workspace-spaces/{registry}/{space}/pipelines",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn pipelines(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(&state, &identity, Some((registry, namespace)), None, query, false).await
}
#[utoipa::path(get,operation_id="forge_workspace_deployments",path="/api/v1/workspace-spaces/{registry}/{space}/deployments",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn deployments(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(&state, &identity, Some((registry, namespace)), None, query, true).await
}
#[utoipa::path(get,operation_id="forge_workspace_repository_pipelines",path="/api/v1/catalog/repositories/{id}/pipelines",tag="workspace-spaces",params(("id"=Uuid,Path),WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn repository_pipelines(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path(id): Path<Uuid>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(&state, &identity, None, Some(id), query, false).await
}
#[utoipa::path(get,operation_id="forge_workspace_repository_deployments",path="/api/v1/catalog/repositories/{id}/deployments",tag="workspace-spaces",params(("id"=Uuid,Path),WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn repository_deployments(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path(id): Path<Uuid>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(&state, &identity, None, Some(id), query, true).await
}
async fn executions(
    state: &AppState,
    identity: &VerifiedRequestIdentity,
    namespace: Option<(Uuid, Uuid)>,
    repository: Option<Uuid>,
    query: WorkspaceQuery,
    deployment: bool,
) -> Result<Response, ApiError> {
    if repository
        .zip(query.repository_id)
        .is_some_and(|(path, filter)| path != filter)
    {
        return Err(ApiError::conflict("repository_namespace_mismatch"));
    }
    if query
        .since
        .zip(query.until)
        .is_some_and(|(since, until)| since > until)
    {
        return Err(ApiError::bad_request("invalid_execution_period"));
    }
    if !deployment && (query.environment_id.is_some() || query.approval_state.is_some()) {
        return Err(ApiError::bad_request(
            "deployment_filters_require_deployments",
        ));
    }
    if query
        .approval_state
        .as_deref()
        .is_some_and(|value| !["pending", "approved", "rejected", "not_required"].contains(&value))
    {
        return Err(ApiError::bad_request("invalid_approval_state"));
    }
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let view = query.selection()?;
    let registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let mut requested = view.spaces.clone();
    if let Some((registry_instance_id, space_id)) = namespace {
        let reference = SpaceRef { registry_instance_id, space_id };
        if registry_instance_id != registry || !reference.valid() {
            return Err(ApiError::not_found());
        }
        requested.get_or_insert_default().push(reference);
    }
    let repository_id = query.repository_id.or(repository);
    if repository_id.is_some() || query.configuration_id.is_some() || query.environment_id.is_some() {
        // Find only the owner IDs needed to check exact resource constraints.
        // The catalog proof still admits them before any resource is listed.
        let refs: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT c.registry_instance_id,c.space_id
             FROM forge_space_catalog c JOIN (
                SELECT group_id FROM repository_catalog WHERE id=$2
                UNION
                SELECT r.group_id FROM projects p JOIN repository_catalog r ON r.id=p.repository_id
                WHERE p.id=$3
                UNION
                SELECT r.group_id FROM environments e JOIN projects p ON p.id=e.project_id
                JOIN repository_catalog r ON r.id=p.repository_id WHERE e.id=$4
             ) targets ON targets.group_id=c.group_id
             WHERE c.registry_instance_id=$1",
        ).bind(registry).bind(repository_id).bind(query.configuration_id).bind(query.environment_id)
            .fetch_all(pool).await.map_err(ApiError::internal)?;
        requested.get_or_insert_default().extend(refs.into_iter().map(
            |(registry_instance_id, space_id)| SpaceRef { registry_instance_id, space_id },
        ));
    }
    let search = query.search();
    let (from, extra, deployment_filter) = if deployment {
        (
            format!("deployments x JOIN environments e ON e.id=x.environment_id JOIN projects p ON p.id=e.project_id JOIN LATERAL ({}) approval ON true", crate::platform::deployment_select("d.id=x.id", "")),
            "'environment_id',e.id,'environment_name',e.name,'approval_state',approval.approval_state,'pipeline_id',x.pipeline_id".to_owned(),
            " AND ($8::uuid IS NULL OR e.id=$8) AND ($9::text IS NULL OR approval.approval_state=$9)",
        )
    } else {
        (
            "pipelines x JOIN projects p ON p.id=x.project_id".to_owned(),
            "'commit_sha',x.commit_sha,'pipeline_id',x.id,'started_at',x.started_at,'finished_at',x.finished_at".to_owned(),
            " AND $8::uuid IS NULL AND $9::text IS NULL",
        )
    };
    let filter = format!(
        " JOIN repository_catalog r ON r.id=p.repository_id
         JOIN git_groups g ON g.id=r.group_id JOIN forge_space_catalog c ON c.group_id=g.id
         WHERE c.registry_instance_id=$10 AND ($1::uuid IS NULL OR c.space_id=$1)
         AND ($2::uuid IS NULL OR r.id=$2) AND ($3::uuid IS NULL OR p.id=$3)
         AND ($4::text IS NULL OR x.status=$4) AND ($5::text IS NULL OR x.git_ref=$5)
         AND ($6::timestamptz IS NULL OR x.created_at >= $6) AND ($7::timestamptz IS NULL OR x.created_at <= $7)
         {deployment_filter} AND strpos(lower(g.slug||'/'||r.slug||' '||p.name||' '||x.git_ref),$11)>0",
    );
    let namespace_id = namespace.map(|(_, space)| space);
    macro_rules! execution_filters {
        ($sql:expr) => {
            $sql.bind(namespace_id).bind(repository_id).bind(query.configuration_id)
                .bind(query.status.as_deref()).bind(query.git_ref.as_deref()).bind(query.since).bind(query.until)
                .bind(query.environment_id).bind(query.approval_state.as_deref()).bind(registry).bind(&search)
        };
    }
    let (registries, spaces) = crate::space_admission::space_ref_columns(view.spaces.as_deref());
    let space_filter = cicd_infra::project_access::candidate_space_predicate("c", 12);
    let probe_sql = format!("SELECT DISTINCT r.id FROM {from}{filter} AND {space_filter} LIMIT $14");
    let probe = || execution_filters!(sqlx::query_scalar(&probe_sql))
        .bind(registries.as_deref()).bind(spaces.as_deref()).bind(REPOSITORY_CANDIDATE_PROBE);
    let repository_ids = if view.projects.as_ref().is_some_and(|projects| !projects.is_empty())
        && (namespace_id.is_some() || repository_id.is_some() || query.configuration_id.is_some()
            || query.environment_id.is_some() || !search.is_empty() || query.status.is_some() || query.git_ref.is_some()
            || query.since.is_some() || query.until.is_some() || query.approval_state.is_some())
    {
        bounded_repository_candidates(probe().fetch_all(pool).await.map_err(ApiError::internal)?)
    } else { None };
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool, identity, registry, requested, &view,
        Some(ViewRepositoryPage { after: None, repository_ids: repository_ids.clone() }),
    ).await?;
    let mut tx = view_snapshot(pool).await?;
    if let Some(expected) = repository_ids.as_deref() {
        check_repository_candidates(
            expected, &probe().fetch_all(&mut *tx).await.map_err(ApiError::internal)?,
        )?;
    }
    let group = if let Some((registry, ns)) = namespace {
        Some(
            space_group(&mut *tx, &catalog, SpaceRef { registry_instance_id: registry, space_id: ns }).await?
                .ok_or_else(|| ApiError::conflict("git_not_connected"))?,
        )
    } else { None };
    if let Some(repo) = query.repository_id.or(repository) {
        let matches:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repository_catalog WHERE id=$1 AND ($2::uuid IS NULL OR group_id=$2) AND group_id=ANY($3::uuid[]))").bind(repo).bind(group).bind(&catalog.groups).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
        if !matches {
            return Err(ApiError::conflict("repository_namespace_mismatch"));
        }
    }
    if let Some(config) = query.configuration_id {
        let matches:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1 AND ($2::uuid IS NULL OR r.group_id=$2) AND ($3::uuid IS NULL OR r.id=$3) AND r.group_id=ANY($4::uuid[]))").bind(config).bind(group).bind(query.repository_id.or(repository)).bind(&catalog.groups).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
        if !matches {
            return Err(ApiError::conflict("configuration_repository_mismatch"));
        }
    }
    if let Some(environment) = query.environment_id {
        let matches: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM environments e JOIN projects p ON p.id=e.project_id JOIN repository_catalog r ON r.id=p.repository_id WHERE e.id=$1 AND ($2::uuid IS NULL OR r.group_id=$2) AND ($3::uuid IS NULL OR r.id=$3) AND ($4::uuid IS NULL OR p.id=$4) AND r.group_id=ANY($5::uuid[]))")
            .bind(environment).bind(group).bind(query.repository_id.or(repository)).bind(query.configuration_id)
            .bind(&catalog.groups)
            .fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
        if !matches {
            return Err(ApiError::conflict("environment_configuration_mismatch"));
        }
    }
    let catalog = catalog.select_view(&view, scope.as_ref())?;
    let (view_groups, view_repositories) = catalog.view_bindings();
    let filter = format!(
        "{filter} AND r.group_id=ANY($12::uuid[]) AND {}",
        view_repository_predicate(13, 14),
    );
    let (limit, offset) = query.bounds();
    let sql = format!(
        "SELECT (SELECT count(*) FROM {from}{filter}),
         COALESCE((SELECT jsonb_agg(entry ORDER BY created_at DESC,id DESC) FROM (
            SELECT x.created_at,x.id,jsonb_build_object(
                'namespace',jsonb_build_object('registry_instance_id',c.registry_instance_id,'namespace_id',c.space_id),
                'id',x.id,'repository_id',r.id,'repository_name',g.slug||'/'||r.slug,
                'configuration_id',p.id,'configuration_name',p.name,'status',x.status,
                'git_ref',x.git_ref,'created_at',x.created_at,{extra}) AS entry
            FROM {from}{filter} ORDER BY x.created_at DESC,x.id DESC LIMIT $15 OFFSET $16
         ) page),'[]'::jsonb)",
    );
    let (total, values): (i64, Value) = execution_filters!(sqlx::query_as(&sql))
        .bind(&catalog.groups).bind(view_groups).bind(view_repositories).bind(limit).bind(offset)
        .fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    let items = serde_json::from_value(values)
        .map_err(|_| ApiError::service_unavailable("invalid_execution_projection"))?;
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(ExecutionPage { items, total }).into_response())
}
