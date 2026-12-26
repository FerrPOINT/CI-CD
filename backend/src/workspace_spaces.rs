//! Forge catalog and execution history scoped by admitted owner spaces.
use crate::api::{ApiError, AppState};
use crate::development_workspaces::tracker::TrackerReadError;
use crate::request_identity::VerifiedRequestIdentity;
use crate::space_admission::{
    CatalogError, CatalogRead, REPOSITORY_CANDIDATE_PROBE, bounded_repository_candidates,
    check_repository_candidates, view_catalog,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
};
use cicd_infra::{
    read_snapshot,
    workspace_spaces::{
        self as store, WorkspaceSpace, WorkspaceSpacePage, WorkspaceStandPage, WorkspaceSummary,
    },
};
use pdlc_auth_core::service_bridge::{SpaceAdmissionError, SpaceCatalogClient};
use pdlc_shared::{
    project_spaces::ProjectContextSelector,
    space_access::{ProjectRef, SpaceRef},
    space_catalog::{SpaceCatalogQuery, VisibleSpaceCatalogV2},
    view_selection::{ViewRepositoryPage, ViewSelection, ViewSelectionQuery},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

static SPACE_CATALOG: tokio::sync::OnceCell<SpaceCatalogClient> =
    tokio::sync::OnceCell::const_new();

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
    let client = SPACE_CATALOG
        .get_or_try_init(|| async {
            let url = std::env::var("CICD_SPACES__ADMISSION_URL")
                .map_err(|_| ApiError::service_unavailable("space_catalog_not_configured"))?;
            let token = std::env::var("CICD_SPACES__ADMISSION_TOKEN")
                .map_err(|_| ApiError::service_unavailable("space_catalog_not_configured"))?;
            SpaceCatalogClient::new(&url, token, "ci-cd")
                .map_err(|_| ApiError::service_unavailable("space_catalog_configuration_invalid"))
        })
        .await?;
    let read = client
        .query(&crate::central_auth::BRIDGE, actor, &query)
        .await
        .map_err(|error| match error {
            SpaceAdmissionError::Expired => ApiError::forbidden(),
            _ => ApiError::service_unavailable("space_catalog_unavailable"),
        })?;
    let page = read.into_catalog().map_err(ApiError::from)?;
    identity.original_deadline()?;
    let mut response = Json(page).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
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
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub until: Option<OffsetDateTime>,
    pub environment_id: Option<Uuid>,
    pub approval_state: Option<String>,
    pub latest: Option<bool>,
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
    ViewSelectionQuery {
        view_spaces,
        view_projects,
    }
    .checked()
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
    let view = ViewSelectionQuery {
        view_spaces: query.view_spaces,
        view_projects: query.view_projects,
    }
    .checked_catalog()
    .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let limit = query.limit.unwrap_or(20);
    let offset = query.offset.unwrap_or(0);
    let q = query
        .q
        .map(|q| q.trim().to_owned())
        .filter(|q| !q.is_empty());
    if !(1..=100).contains(&limit) || q.as_ref().is_some_and(|q| q.chars().count() > 200) {
        return Err(ApiError::bad_request("invalid_view_project_page"));
    }
    let proof = crate::space_admission::confirm_catalog_reader(&identity, &[]).await?;
    let selector = ProjectContextSelector::Catalog {
        selection: view,
        limit,
        offset,
        q,
        all_matching_spaces: false,
    };
    let (actor, policy_revision) = crate::space_admission::reader_delegation(&proof)?;
    let result =
        crate::development_workspaces::tracker::project_contexts(selector, actor, policy_revision)
            .await?;
    let items = result
        .projects
        .into_iter()
        .map(|item| ViewProjectChoice {
            project: item.links.project,
            name: item.name,
            key: item.key,
        })
        .collect::<Vec<_>>();
    crate::space_admission::delegated_response(
        proof,
        result.actor.validity,
        Json(ViewProjectPage {
            items,
            total: result.total,
        })
        .into_response(),
    )
}

#[derive(Serialize, Deserialize, utoipa::ToSchema)]
pub struct PipelineTask {
    pub task: pdlc_shared::resource_context::TaskRef,
    pub task_key: Option<String>,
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
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub pipeline_id: Option<Uuid>,
    pub commit_sha: Option<String>,
    pub environment_id: Option<Uuid>,
    pub environment_name: Option<String>,
    pub approval_state: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub stages: Option<Vec<String>>,
    pub tasks: Option<Vec<PipelineTask>>,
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
    let view = query
        .checked()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let catalog = view_catalog(pool, &identity, view, None).await?;
    let summary = summarize(pool, &catalog, None, Some(registry)).await?;
    catalog.response(Json(summary).into_response())
}

async fn summarize<'e>(
    db: impl sqlx::PgExecutor<'e>,
    scope: &CatalogRead,
    group: Option<Uuid>,
    registry: Option<Uuid>,
) -> Result<WorkspaceSummary, ApiError> {
    let ids = registry.map(|registry| local_space_ids(scope, registry));
    store::summarize(
        db,
        &scope.groups,
        group,
        scope.view_bindings(),
        registry,
        ids.as_deref(),
    )
    .await
    .map_err(ApiError::internal)
}

fn local_space_ids(catalog: &CatalogRead, registry: Uuid) -> Vec<Uuid> {
    catalog
        .spaces
        .iter()
        .filter(|space| space.registry_instance_id == registry)
        .map(|space| space.space_id)
        .collect()
}

async fn space_group<'e>(
    db: impl sqlx::PgExecutor<'e>,
    catalog: &CatalogRead,
    space: SpaceRef,
) -> Result<Option<Uuid>, ApiError> {
    if !catalog.spaces.contains(&space) {
        return Err(ApiError::not_found());
    }
    store::space_group(db, space.registry_instance_id, space.space_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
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
    let view = ViewSelectionQuery {
        view_spaces: query.view_spaces,
        view_projects: query.view_projects,
    }
    .checked_catalog()
    .map_err(|error| ApiError::bad_request(error.to_string()))?;
    if view.spaces.as_deref() == Some(&[]) {
        let catalog =
            crate::space_admission::read_catalog(pool, &identity, Some(registry), Some(&[]))
                .await?;
        return catalog.response(
            Json(WorkspaceSpacePage {
                items: Vec::new(),
                total: 0,
            })
            .into_response(),
        );
    }
    let search = query.search.as_deref().unwrap_or("").trim().to_lowercase();
    let include_metrics = query.include_metrics.unwrap_or(true);
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool,
        &identity,
        registry,
        view.spaces.clone(),
        &view,
        None,
    )
    .await?;
    let mut catalog = catalog.select_view(&view, scope.as_ref())?;
    let spaces = local_space_ids(&catalog, registry);
    let page = store::SpacePage {
        registry,
        spaces: &spaces,
        search: &search,
        limit: query.limit.unwrap_or(50).clamp(1, 100),
        offset: query.offset.unwrap_or(0).max(0),
    };
    let mut candidates = None;
    if let Some(scope) = scope.as_ref().filter(|_| include_metrics) {
        let preview = page.items(pool).await.map_err(ApiError::internal)?;
        let ids: Vec<_> = preview.iter().map(|item| item.space_id).collect();
        candidates = if ids.is_empty() {
            Some(Vec::new())
        } else {
            let repos =
                store::repository_candidates(pool, registry, &ids, REPOSITORY_CANDIDATE_PROBE)
                    .await
                    .map_err(ApiError::internal)?;
            let candidates = bounded_repository_candidates(repos);
            catalog = crate::space_admission::with_view_metrics(
                catalog,
                &view,
                scope,
                candidates.clone(),
            )
            .await?;
            candidates
        };
    }
    let mut tx = read_snapshot(pool).await.map_err(ApiError::internal)?;
    let mut items = page.items(&mut *tx).await.map_err(ApiError::internal)?;
    let total = page.total(&mut *tx).await.map_err(ApiError::internal)?;

    if include_metrics && !items.is_empty() {
        let ids: Vec<_> = items.iter().map(|item| item.space_id).collect();
        if let Some(expected) = candidates.as_deref() {
            let actual =
                store::repository_candidates(&mut *tx, registry, &ids, REPOSITORY_CANDIDATE_PROBE)
                    .await
                    .map_err(ApiError::internal)?;
            check_repository_candidates(expected, &actual)?;
        }
        store::fill_metrics(
            &mut *tx,
            registry,
            &ids,
            catalog.view_bindings(),
            &mut items,
        )
        .await
        .map_err(ApiError::internal)?;
    }
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(WorkspaceSpacePage { items, total }).into_response())
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct WorkspaceDetailQuery {
    /// Exact Tracker instance/project UUID pair for project navigation.
    project: Option<String>,
}

fn project_space_error(error: CatalogError) -> ApiError {
    match error {
        CatalogError::Forbidden | CatalogError::Tracker(TrackerReadError::Denied) => {
            ApiError::not_found()
        }
        other => other.into(),
    }
}

#[utoipa::path(get,operation_id="forge_workspace_space_get",path="/api/v1/workspace-spaces/{registry}/{space}",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceDetailQuery),responses((status=200,body=WorkspaceSpace),(status=404,description="Space is unavailable in the requested context")))]
pub(crate) async fn get(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, space)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceDetailQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let configured = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let reference = SpaceRef {
        registry_instance_id: registry,
        space_id: space,
    };
    if registry != configured || !reference.valid() {
        return Err(ApiError::not_found());
    }
    let catalog = if let Some(project) = query.project {
        let view = parse_view_selection(Some(format!("{registry}/{space}")), Some(project))?;
        if view
            .projects
            .as_ref()
            .is_none_or(|projects| projects.len() != 1)
        {
            return Err(ApiError::bad_request("invalid_project_reference"));
        }
        let (catalog, scope) = crate::space_admission::read_view_scope(
            pool,
            &identity,
            configured,
            view.spaces.clone(),
            &view,
            None,
        )
        .await
        .map_err(project_space_error)?;
        catalog
            .select_view(&view, scope.as_ref())
            .map_err(project_space_error)?
    } else {
        crate::space_admission::read_catalog(
            pool,
            &identity,
            Some(configured),
            Some(std::slice::from_ref(&reference)),
        )
        .await?
    };
    if !catalog.spaces.contains(&reference) {
        return Err(ApiError::not_found());
    }
    let item = store::get(pool, registry, space)
        .await
        .map_err(ApiError::internal)?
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
    let view = query
        .checked()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let (mut tx, catalog, group, includes_space) =
        scoped_space_snapshot(pool, &identity, registry, namespace, &view).await?;
    if group.is_none() {
        return catalog.response(
            Json(WorkspaceSummary {
                spaces: i64::from(includes_space),
                repositories: 0,
                configurations: 0,
                queued: 0,
                running: 0,
                failed: 0,
            })
            .into_response(),
        );
    }
    let summary = summarize(&mut *tx, &catalog, group, None).await?;
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(summary).into_response())
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct WorkspaceResourceQuery {
    view_spaces: Option<String>,
    view_projects: Option<String>,
    repository_id: Option<Uuid>,
    limit: Option<i64>,
    offset: Option<i64>,
}
impl WorkspaceResourceQuery {
    fn bounds(&self) -> (i64, i64) {
        (
            self.limit.unwrap_or(50).clamp(1, 100),
            self.offset.unwrap_or(0).max(0),
        )
    }
}

#[utoipa::path(get,operation_id="forge_workspace_stands",path="/api/v1/workspace-spaces/{registry}/{space}/stands",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceResourceQuery),responses((status=200,body=WorkspaceStandPage),(status=404),(status=503)))]
pub(crate) async fn stands(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceResourceQuery>,
) -> Result<Response, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let bounds = query.bounds();
    let view = parse_view_selection(query.view_spaces, query.view_projects)?;
    let (mut tx, catalog, group, _) =
        scoped_space_snapshot(pool, &identity, registry, namespace, &view).await?;
    let page = if let Some(group) = group {
        store::stands(
            &mut tx,
            group,
            catalog.view_bindings(),
            query.repository_id,
            bounds,
        )
        .await
        .map_err(ApiError::internal)?
    } else {
        WorkspaceStandPage::default()
    };
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(page).into_response())
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct WorkspaceIdQuery {
    workspace_id: Option<Uuid>,
}

#[utoipa::path(get,operation_id="forge_space_development_workspaces",path="/api/v1/workspace-spaces/{registry}/{space}/development-workspaces",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceResourceQuery,WorkspaceIdQuery),responses((status=200,body=store::WorkspaceDevelopmentPage),(status=404),(status=503)))]
pub(crate) async fn development_workspaces(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceResourceQuery>,
    Query(id): Query<WorkspaceIdQuery>,
) -> Result<Response, ApiError> {
    crate::development_workspaces::principal_access(&identity, false)?;
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let bounds = query.bounds();
    let view = parse_view_selection(query.view_spaces, query.view_projects)?;
    let (mut tx, catalog, group, _) =
        scoped_space_snapshot(pool, &identity, registry, namespace, &view).await?;
    let tracker_projects = view.projects.as_ref().map(|items| {
        items
            .iter()
            .map(|item| (item.tracker_instance_id, item.project_id))
            .unzip::<_, _, Vec<_>, Vec<_>>()
    });
    let page = if let Some(group) = group {
        store::development_workspaces(
            &mut tx,
            group,
            catalog.view_bindings(),
            tracker_projects
                .as_ref()
                .map(|(trackers, projects)| (trackers.as_slice(), projects.as_slice())),
            query.repository_id,
            id.workspace_id,
            bounds,
        )
        .await
        .map_err(ApiError::internal)?
    } else {
        store::WorkspaceDevelopmentPage::default()
    };
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(page).into_response())
}

async fn scoped_space_snapshot<'a>(
    pool: &'a sqlx::PgPool,
    identity: &VerifiedRequestIdentity,
    registry: Uuid,
    namespace: Uuid,
    view: &ViewSelection,
) -> Result<
    (
        sqlx::Transaction<'a, sqlx::Postgres>,
        CatalogRead,
        Option<Uuid>,
        bool,
    ),
    ApiError,
> {
    let configured = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let space = SpaceRef {
        registry_instance_id: registry,
        space_id: namespace,
    };
    if registry != configured || !space.valid() {
        return Err(ApiError::not_found());
    }
    let mut requested = view.spaces.clone().unwrap_or_default();
    requested.push(space.clone());
    let (registries, spaces) = crate::space_admission::space_ref_columns(view.spaces.as_deref());
    let candidate_scope = (registries.as_deref(), spaces.as_deref());
    let repository_ids = if view
        .projects
        .as_ref()
        .is_some_and(|projects| !projects.is_empty())
    {
        let ids = store::scoped_repository_candidates(
            pool,
            registry,
            namespace,
            candidate_scope,
            REPOSITORY_CANDIDATE_PROBE,
        )
        .await
        .map_err(ApiError::internal)?;
        bounded_repository_candidates(ids)
    } else {
        None
    };
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool,
        identity,
        configured,
        Some(requested),
        view,
        Some(ViewRepositoryPage {
            after: None,
            repository_ids: repository_ids.clone(),
        }),
    )
    .await?;
    let mut tx = read_snapshot(pool).await.map_err(ApiError::internal)?;
    if let Some(expected) = repository_ids.as_deref() {
        let actual = store::scoped_repository_candidates(
            &mut *tx,
            registry,
            namespace,
            candidate_scope,
            REPOSITORY_CANDIDATE_PROBE,
        )
        .await
        .map_err(ApiError::internal)?;
        check_repository_candidates(expected, &actual)?;
    }
    let group = space_group(&mut *tx, &catalog, space.clone()).await?;
    let catalog = catalog.select_view(view, scope.as_ref())?;
    let includes_space = catalog.spaces.contains(&space);
    let group = group.filter(|group| includes_space && catalog.groups.contains(group));
    Ok((tx, catalog, group, includes_space))
}
#[utoipa::path(get,operation_id="forge_workspace_pipelines",path="/api/v1/workspace-spaces/{registry}/{space}/pipelines",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn pipelines(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(
        &state,
        &identity,
        Some((registry, namespace)),
        None,
        query,
        false,
    )
    .await
}
#[utoipa::path(get,operation_id="forge_workspace_deployments",path="/api/v1/workspace-spaces/{registry}/{space}/deployments",tag="workspace-spaces",params(("registry"=Uuid,Path),("space"=Uuid,Path),WorkspaceQuery),responses((status=200,body=ExecutionPage)))]
pub(crate) async fn deployments(
    State(state): State<Arc<AppState>>,
    Extension(identity): Extension<VerifiedRequestIdentity>,
    Path((registry, namespace)): Path<(Uuid, Uuid)>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Response, ApiError> {
    executions(
        &state,
        &identity,
        Some((registry, namespace)),
        None,
        query,
        true,
    )
    .await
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
        let reference = SpaceRef {
            registry_instance_id,
            space_id,
        };
        if registry_instance_id != registry || !reference.valid() {
            return Err(ApiError::not_found());
        }
        requested.get_or_insert_default().push(reference);
    }
    let search = query.search();
    let filters = store::executions::ExecutionFilters {
        namespace_id: namespace.map(|(_, space)| space),
        repository_id: query.repository_id.or(repository),
        configuration_id: query.configuration_id,
        status: query.status.as_deref(),
        git_ref: query.git_ref.as_deref(),
        since: query.since,
        until: query.until,
        environment_id: query.environment_id,
        approval_state: query.approval_state.as_deref(),
        registry,
        search: &search,
        deployment,
        latest: !deployment && query.latest.unwrap_or_default(),
    };
    // The owner proof admits these targets before any resource is listed.
    if let Some(refs) = filters
        .target_spaces(pool)
        .await
        .map_err(ApiError::internal)?
    {
        requested
            .get_or_insert_default()
            .extend(
                refs.into_iter()
                    .map(|(registry_instance_id, space_id)| SpaceRef {
                        registry_instance_id,
                        space_id,
                    }),
            );
    }
    let (registries, spaces) = crate::space_admission::space_ref_columns(view.spaces.as_deref());
    let candidate_scope = (registries.as_deref(), spaces.as_deref());
    let repository_ids = if view
        .projects
        .as_ref()
        .is_some_and(|projects| !projects.is_empty())
        && (filters.namespace_id.is_some()
            || filters.repository_id.is_some()
            || query.configuration_id.is_some()
            || query.environment_id.is_some()
            || !search.is_empty()
            || query.status.is_some()
            || query.git_ref.is_some()
            || query.since.is_some()
            || query.until.is_some()
            || query.approval_state.is_some())
    {
        let ids = filters
            .repository_candidates(pool, candidate_scope, REPOSITORY_CANDIDATE_PROBE)
            .await
            .map_err(ApiError::internal)?;
        bounded_repository_candidates(ids)
    } else {
        None
    };
    let (catalog, scope) = crate::space_admission::read_view_scope(
        pool,
        identity,
        registry,
        requested,
        &view,
        Some(ViewRepositoryPage {
            after: None,
            repository_ids: repository_ids.clone(),
        }),
    )
    .await?;
    let mut tx = read_snapshot(pool).await.map_err(ApiError::internal)?;
    if let Some(expected) = repository_ids.as_deref() {
        let actual = filters
            .repository_candidates(&mut *tx, candidate_scope, REPOSITORY_CANDIDATE_PROBE)
            .await
            .map_err(ApiError::internal)?;
        check_repository_candidates(expected, &actual)?;
    }
    let group = if let Some((registry, ns)) = namespace {
        Some(
            space_group(
                &mut *tx,
                &catalog,
                SpaceRef {
                    registry_instance_id: registry,
                    space_id: ns,
                },
            )
            .await?
            .ok_or_else(|| ApiError::conflict("git_not_connected"))?,
        )
    } else {
        None
    };
    if let Some(mismatch) = filters
        .target_mismatch(&mut tx, group, &catalog.groups)
        .await
        .map_err(ApiError::internal)?
    {
        use store::executions::TargetMismatch;
        let error = match mismatch {
            TargetMismatch::Repository => "repository_namespace_mismatch",
            TargetMismatch::Configuration => "configuration_repository_mismatch",
            TargetMismatch::Environment => "environment_configuration_mismatch",
        };
        return Err(ApiError::conflict(error));
    }
    let catalog = catalog.select_view(&view, scope.as_ref())?;
    let (total, values) = filters
        .page(
            &mut tx,
            &catalog.groups,
            catalog.view_bindings(),
            query.bounds(),
        )
        .await
        .map_err(ApiError::internal)?;
    let items = serde_json::from_value(values)
        .map_err(|_| ApiError::service_unavailable("invalid_execution_projection"))?;
    tx.commit().await.map_err(ApiError::internal)?;
    catalog.response(Json(ExecutionPage { items, total }).into_response())
}
