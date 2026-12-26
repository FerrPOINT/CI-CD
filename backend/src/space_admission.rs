//! Common visibility is additional to Git write roles and credential scopes.
use crate::api::ApiError;
use pdlc_auth_core::service_bridge::{
    ConfirmedSpaceRead, SpaceAdmissionClient, SpaceAdmissionError,
};
use pdlc_shared::space_access::{AdmissionValidity, SpaceReadDelegation, SpaceRef, SpaceState};
use pdlc_shared::view_selection::{
    VIEW_REPOSITORY_PAGE_SIZE, ViewRepositories, ViewRepositoryPage, ViewSelection,
};
use sqlx::PgPool;

static CLIENT: tokio::sync::OnceCell<SpaceAdmissionClient> = tokio::sync::OnceCell::const_new();

pub(crate) async fn active(pool: &PgPool) -> Result<bool, CatalogError> {
    Ok(
        sqlx::query_scalar("SELECT active FROM forge_space_admission_state WHERE singleton")
            .fetch_one(pool)
            .await?,
    )
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CatalogError {
    #[error("requested catalog scope is forbidden")]
    Forbidden,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    Unavailable(&'static str),
    #[error(transparent)]
    Identity(#[from] crate::request_identity::IdentityError),
    #[error(transparent)]
    Admission(#[from] SpaceAdmissionError),
    #[error(transparent)]
    Tracker(#[from] crate::development_workspaces::tracker::TrackerReadError),
    #[error(transparent)]
    Configuration(#[from] crate::space_owner::OwnerConfigError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(crate) async fn client() -> Result<&'static SpaceAdmissionClient, CatalogError> {
    CLIENT
        .get_or_try_init(|| async {
            let url = std::env::var("CICD_SPACES__ADMISSION_URL")
                .map_err(|_| CatalogError::Unavailable("space_admission_not_configured"))?;
            let token = std::env::var("CICD_SPACES__ADMISSION_TOKEN")
                .map_err(|_| CatalogError::Unavailable("space_admission_not_configured"))?;
            SpaceAdmissionClient::new(&url, token)
                .map_err(|_| CatalogError::Unavailable("space_admission_configuration_invalid"))
        })
        .await
}

/// Resolve only the immutable repository -> group -> owner Space mapping.
/// Legacy binding/name/first project cannot supply an unconfirmed replacement.
pub(crate) async fn repository(
    pool: &PgPool,
    storage: &str,
    actor: &crate::request_identity::VerifiedRequestIdentity,
    write: bool,
) -> Result<ConfirmedSpaceRead, ApiError> {
    let (space, revision, state) = repository_projection(pool, storage).await?;
    let proof = actor
        .confirm_spaces(client().await?, std::slice::from_ref(&space))
        .await?;
    validate_repository_proof(
        &proof,
        &actor.space_identity()?,
        actor.claims.exp,
        &space,
        revision,
        &state,
        write,
    )?;
    Ok(proof)
}

async fn repository_projection<'e>(
    connection: impl sqlx::PgExecutor<'e>,
    storage: &str,
) -> Result<(SpaceRef, i64, String), ApiError> {
    let row: Option<(uuid::Uuid, uuid::Uuid, i64, String)> = sqlx::query_as(
        "SELECT c.registry_instance_id,c.space_id,c.revision,c.state \
         FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id \
         WHERE r.storage_name=$1",
    )
    .bind(storage)
    .fetch_optional(connection)
    .await
    .map_err(ApiError::internal)?;
    let (registry_instance_id, space_id, revision, state) = row.ok_or_else(ApiError::forbidden)?;
    let space = SpaceRef {
        registry_instance_id,
        space_id,
    };
    Ok((space, revision, state))
}

pub(crate) fn validate_repository_proof(
    proof: &ConfirmedSpaceRead,
    identity: &pdlc_shared::space_access::CentralIdentity,
    expires_at: Option<i64>,
    space: &SpaceRef,
    revision: i64,
    state: &str,
    write: bool,
) -> Result<(), ApiError> {
    let admission = proof.admission().map_err(ApiError::from)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let expires_at = expires_at.map_or(proof.valid_until(), |expiry| {
        expiry.min(proof.valid_until())
    });
    if !admission.can_read_space(identity, space, now, expires_at) {
        return Err(ApiError::forbidden());
    }
    let confirmed = admission
        .spaces
        .iter()
        .find(|item| item.space == *space)
        .ok_or_else(ApiError::forbidden)?;
    if write && confirmed.revision != revision {
        return Err(ApiError::service_unavailable(
            "space_projection_revision_stale",
        ));
    }
    if write && (state != "active" || confirmed.state != SpaceState::Active) {
        return Err(ApiError::conflict("space_resource_read_only"));
    }
    if !matches!(state, "active" | "archiving" | "archived") {
        return Err(ApiError::service_unavailable(
            "space_projection_state_invalid",
        ));
    }
    Ok(())
}

/// A saved operation re-confirms its exact owner and Space, never a replacement principal.
pub(crate) async fn saved_repository(
    pool: &PgPool,
    storage: &str,
    actor: uuid::Uuid,
    owner: Option<&pdlc_auth_core::application_access::VerifiedApplicationAccess>,
    min_role: cicd_app::Role,
) -> Result<Option<RepositoryWrite>, ApiError> {
    if !active(pool).await? {
        return Ok(None);
    }
    let owner = owner.ok_or_else(ApiError::forbidden)?;
    let projections = [repository_projection(pool, storage).await?];
    let proof = confirmed_saved_repositories(&projections, owner, true).await?;
    Ok(Some(RepositoryWrite::confirmed(
        proof,
        storage.to_owned(),
        actor,
        min_role,
    )))
}

pub(crate) async fn architecture_owner_read<'e>(
    connection: impl sqlx::PgExecutor<'e>,
    mut repositories: Vec<uuid::Uuid>,
    owner: &pdlc_auth_core::application_access::VerifiedApplicationAccess,
    write: bool,
) -> Result<ConfirmedSpaceRead, ApiError> {
    repositories.sort_unstable();
    repositories.dedup();
    let rows = sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, i64, String)>(
        "SELECT c.registry_instance_id,c.space_id,c.revision,c.state
         FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id
         WHERE r.id=ANY($1) AND r.ready AND r.kind='hosted'",
    )
    .bind(&repositories)
    .fetch_all(connection)
    .await
    .map_err(ApiError::internal)?;
    if rows.is_empty() || rows.len() != repositories.len() {
        return Err(ApiError::forbidden());
    }
    let projections = rows
        .into_iter()
        .map(|(registry_instance_id, space_id, revision, state)| {
            (
                SpaceRef {
                    registry_instance_id,
                    space_id,
                },
                revision,
                state,
            )
        })
        .collect::<Vec<_>>();
    confirmed_saved_repositories(&projections, owner, write).await
}

async fn confirmed_saved_repositories(
    repositories: &[(SpaceRef, i64, String)],
    owner: &pdlc_auth_core::application_access::VerifiedApplicationAccess,
    write: bool,
) -> Result<ConfirmedSpaceRead, ApiError> {
    let spaces = repositories
        .iter()
        .map(|(space, ..)| space.clone())
        .collect::<Vec<_>>();
    let proof = client()
        .await?
        .confirm_owner_many_read(&crate::central_auth::BRIDGE, owner, "ci-cd", &spaces)
        .await
        .map_err(ApiError::from)?;
    let identity = pdlc_shared::space_access::CentralIdentity {
        issuer: owner.decision.issuer.clone(),
        subject: owner.decision.subject.clone(),
    };
    for (space, revision, state) in repositories {
        validate_repository_proof(
            &proof,
            &identity,
            Some(owner.decision.expires_at.unix_timestamp()),
            space,
            *revision,
            state,
            write,
        )?;
    }
    Ok(proof)
}

/// Private proof used only by catalog reads. Empty selected policy is an empty
/// SQL filter, never NULL/unrestricted. No DTO, role or bearer is exposed.
pub(crate) struct CatalogRead {
    proof: ConfirmedSpaceRead,
    pub(crate) groups: Vec<uuid::Uuid>,
    pub(crate) spaces: Vec<SpaceRef>,
    space_groups: std::collections::HashMap<SpaceRef, uuid::Uuid>,
    view_bindings: Option<(Vec<uuid::Uuid>, Vec<uuid::Uuid>)>,
    view_deadline: Option<std::time::Instant>,
}
/// Middleware-only marker: read membership has been replaced by common policy.
#[derive(Clone)]
pub(crate) struct RepositoryRead;
pub(crate) async fn catalog_read(
    pool: &PgPool,
    identity: Option<crate::request_identity::VerifiedRequestIdentity>,
) -> Result<Option<CatalogRead>, ApiError> {
    if !active(pool).await? {
        return Ok(None);
    }
    let identity = identity.ok_or_else(ApiError::forbidden)?;
    Ok(Some(read_catalog(pool, &identity, None, None).await?))
}

pub(crate) async fn confirm_catalog_reader(
    identity: &crate::request_identity::VerifiedRequestIdentity,
    subjects: &[SpaceRef],
) -> Result<ConfirmedSpaceRead, CatalogError> {
    identity.require_scope("ci-cd:read")?;
    Ok(identity.confirm_spaces(client().await?, subjects).await?)
}

pub(crate) fn reader_delegation(
    proof: &ConfirmedSpaceRead,
) -> Result<(SpaceReadDelegation, i64), CatalogError> {
    Ok((proof.read_delegation()?, proof.admission()?.policy_revision))
}

async fn resolve_view_repositories(
    proof: &ConfirmedSpaceRead,
    spaces: Option<Vec<SpaceRef>>,
    projects: &[pdlc_shared::space_access::ProjectRef],
    binding_page: Option<ViewRepositoryPage>,
) -> Result<ViewRepositories, CatalogError> {
    let (actor, revision) = reader_delegation(proof)?;
    Ok(crate::development_workspaces::tracker::view_repositories(
        spaces,
        projects.to_vec(),
        actor,
        revision,
        binding_page,
    )
    .await?)
}

/// Read the selected project bindings from their owner and confirm the local spaces.
pub(crate) async fn read_view_scope(
    pool: &PgPool,
    identity: &crate::request_identity::VerifiedRequestIdentity,
    registry: uuid::Uuid,
    mut requested: Option<Vec<SpaceRef>>,
    view: &ViewSelection,
    binding_page: Option<ViewRepositoryPage>,
) -> Result<(CatalogRead, Option<ViewRepositories>), CatalogError> {
    if view.projects.as_deref() == Some(&[]) {
        // Preserve exact route checks without loading unrelated spaces for an empty view.
        requested.get_or_insert_default();
    }
    let projects = view
        .projects
        .as_deref()
        .filter(|projects| !projects.is_empty());
    if let (None, Some(projects)) = (&view.spaces, projects) {
        // Tracker owns the project associations. Resolve them before reading the Forge projection.
        let proof = confirm_catalog_reader(identity, &[]).await?;
        let reply = resolve_view_repositories(&proof, None, projects, binding_page).await?;
        requested
            .get_or_insert_default()
            .extend(reply.spaces.iter().cloned());
        let mut catalog =
            read_catalog(pool, identity, Some(registry), requested.as_deref()).await?;
        let before = proof.admission()?;
        let after = catalog.proof.admission()?;
        if before.identity != after.identity || before.policy_revision != after.policy_revision {
            return Err(CatalogError::Unavailable("space_admission_changed"));
        }
        catalog.view_deadline = Some(proof.monotonic_deadline());
        return Ok((catalog, Some(reply)));
    }
    let catalog = read_catalog(pool, identity, Some(registry), requested.as_deref()).await?;
    let reply = match projects {
        Some(projects) => Some(
            resolve_view_repositories(&catalog.proof, view.spaces.clone(), projects, binding_page)
                .await?,
        ),
        None => None,
    };
    Ok((catalog, reply))
}

pub(crate) async fn with_view_metrics(
    catalog: CatalogRead,
    view: &ViewSelection,
    scope: &ViewRepositories,
    repository_ids: Option<Vec<uuid::Uuid>>,
) -> Result<CatalogRead, CatalogError> {
    let projects = view
        .projects
        .as_deref()
        .ok_or(CatalogError::Unavailable("database is unavailable"))?;
    let page = ViewRepositoryPage {
        after: None,
        repository_ids,
    };
    let bindings =
        resolve_view_repositories(&catalog.proof, view.spaces.clone(), projects, Some(page))
            .await?;
    if bindings.spaces != scope.spaces {
        return Err(CatalogError::Unavailable("space_admission_changed"));
    }
    catalog.select_view(view, Some(&bindings))
}

pub(crate) fn space_ref_columns(
    refs: Option<&[SpaceRef]>,
) -> (Option<Vec<uuid::Uuid>>, Option<Vec<uuid::Uuid>>) {
    match refs {
        Some(refs) => {
            let (registries, ids) = refs
                .iter()
                .map(|space| (space.registry_instance_id, space.space_id))
                .unzip();
            (Some(registries), Some(ids))
        }
        None => (None, None),
    }
}

pub(crate) async fn read_catalog(
    pool: &PgPool,
    identity: &crate::request_identity::VerifiedRequestIdentity,
    registry: Option<uuid::Uuid>,
    requested: Option<&[SpaceRef]>,
) -> Result<CatalogRead, CatalogError> {
    identity.require_scope("ci-cd:read")?;
    let (registries, ids) = space_ref_columns(requested);
    let rows: Vec<(Option<uuid::Uuid>, uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
        "SELECT group_id,registry_instance_id,space_id FROM forge_space_catalog \
         WHERE ($1::uuid IS NULL OR registry_instance_id=$1)
           AND ($2::uuid[] IS NULL OR (registry_instance_id,space_id) IN (
               SELECT * FROM unnest($2::uuid[],$3::uuid[])
           ))
         ORDER BY registry_instance_id,space_id LIMIT 10001",
    )
    .bind(registry)
    .bind(registries)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    if rows.len() > 10000 {
        return Err(CatalogError::Unavailable(
            "space_admission_catalog_too_large",
        ));
    }
    let projected;
    let subjects = match requested {
        Some(spaces) => spaces,
        None => {
            projected = rows
                .iter()
                .map(|(_, registry_instance_id, space_id)| SpaceRef {
                    registry_instance_id: *registry_instance_id,
                    space_id: *space_id,
                })
                .collect::<Vec<_>>();
            &projected
        }
    };
    let proof = confirm_catalog_reader(identity, subjects).await?;
    let readable: std::collections::HashSet<_> = proof.readable_spaces()?.into_iter().collect();
    let mut spaces = Vec::new();
    let mut groups = Vec::new();
    let mut space_groups = std::collections::HashMap::new();
    for (group, registry_instance_id, space_id) in rows {
        let space = SpaceRef {
            registry_instance_id,
            space_id,
        };
        if readable.contains(&space) {
            if let Some(group) = group {
                space_groups.insert(space.clone(), group);
                groups.push(group);
            }
            spaces.push(space);
        }
    }
    Ok(CatalogRead {
        proof,
        groups,
        spaces,
        space_groups,
        view_bindings: None,
        view_deadline: None,
    })
}

pub(crate) async fn view_catalog(
    pool: &PgPool,
    identity: &crate::request_identity::VerifiedRequestIdentity,
    view: ViewSelection,
    repository_ids: Option<Vec<uuid::Uuid>>,
) -> Result<CatalogRead, CatalogError> {
    let registry = crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")?;
    let (catalog, scope) = read_view_scope(
        pool,
        identity,
        registry,
        view.spaces.clone(),
        &view,
        Some(ViewRepositoryPage {
            after: None,
            repository_ids,
        }),
    )
    .await?;
    catalog.select_view(&view, scope.as_ref())
}

pub(crate) const REPOSITORY_CANDIDATE_PROBE: i64 = VIEW_REPOSITORY_PAGE_SIZE as i64 + 1;

pub(crate) fn bounded_repository_candidates(mut ids: Vec<uuid::Uuid>) -> Option<Vec<uuid::Uuid>> {
    if ids.len() > VIEW_REPOSITORY_PAGE_SIZE {
        return None;
    }
    ids.sort_unstable();
    Some(ids)
}

pub(crate) fn check_repository_candidates(
    expected: &[uuid::Uuid],
    actual: &[uuid::Uuid],
) -> Result<(), CatalogError> {
    // The owner already checked the sorted candidate set. A smaller set is covered.
    if actual.iter().any(|id| expected.binary_search(id).is_err()) {
        return Err(CatalogError::Unavailable(
            "view_repository_candidates_changed",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn snapshot_accepts_only_previously_confirmed_candidates() {
        let repositories = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
        let confirmed = bounded_repository_candidates(vec![repositories[1], repositories[0]])
            .expect("candidate set is within the limit");
        assert_eq!(confirmed, repositories[..2]);
        assert!(check_repository_candidates(&confirmed, &[repositories[1]]).is_ok());
        for previous in [&confirmed[..], &[]] {
            assert!(matches!(
                check_repository_candidates(previous, &[repositories[2]]),
                Err(CatalogError::Unavailable(
                    "view_repository_candidates_changed"
                ))
            ));
        }
    }
}
/// Only these human GET/HEAD adapters consume this repository read proof.
/// Writes, CI, downloads and machine adapters need their own effect boundary.
pub(crate) fn repository_read_route(method: &axum::http::Method, route: &str) -> bool {
    matches!(*method, axum::http::Method::GET | axum::http::Method::HEAD)
        && matches!(
            route,
            "/api/v1/projects/{project_id}/development-workspaces"
                | "/api/v1/projects/{project_id}/reports/architecture"
                | "/api/v1/projects/{project_id}/reports/architecture/scans/{scan_id}"
                | "/api/v1/projects/{project_id}/reports/architecture/scans/{scan_id}/repositories/{repository_id}"
                | "/api/v1/projects/{project_id}/development-workspace-profiles"
                | "/api/v1/development-workspaces/{workspace_id}"
                | "/api/v1/development-workspaces/{workspace_id}/operations"
                | "/api/v1/development-workspaces/{workspace_id}/operations/{operation_id}"
                | "/api/v1/repos/{repo}/refs"
                | "/api/v1/repos/{repo}/tree"
                | "/api/v1/repos/{repo}/blob"
                | "/api/v1/repos/{repo}/tags"
                | "/api/v1/repos/{repo}/commits"
                | "/api/v1/repos/{repo}/commits/{sha}"
                | "/api/v1/repos/{repo}/revision"
                | "/api/v1/repos/{repo}/compare"
                | "/api/v1/repos/{repo}/compare/files"
                | "/api/v1/repos/{repo}/compare/commits"
                | "/api/v1/repos/{repo}/task"
                | "/api/v1/repos/{repo}/pulls"
                | "/api/v1/repos/{repo}/pulls/{number}"
                | "/api/v1/catalog/repositories/{id}/pulls"
                | "/api/v1/catalog/repositories/{id}/pulls/{number}"
                | "/api/v1/catalog/repositories/{id}/pulls/{number}/tasks"
                | "/api/v1/catalog/repositories/{id}/pulls/{number}/comments"
                | "/api/v1/catalog/repositories/{id}/pulls/{number}/review-context"
                | "/api/v1/catalog/repositories/{id}/pulls/{number}/patch"
                | "/api/v1/catalog/repositories/{id}/pulls/{number}/checks"
                | "/api/v1/catalog/repositories/{id}/sync"
                | "/api/v1/catalog/repositories/{id}/sync/runs"
                | "/api/v1/catalog/repositories/{id}/sync/runs/{run_id}"
                | "/api/v1/catalog/repositories/{id}/sync/runs/{run_id}/refs"
        )
}

pub(crate) fn repository_write_route(method: &axum::http::Method, route: &str) -> bool {
    (*method == axum::http::Method::PUT && route == "/api/v1/catalog/repositories/{id}/sync")
        || (*method == axum::http::Method::POST
            && matches!(
                route,
                "/api/v1/projects/{project_id}/development-workspaces"
                    | "/api/v1/development-workspaces/{workspace_id}/operations"
                    | "/api/v1/development-workspaces/{workspace_id}/operations/{operation_id}/reconcile"
                    | "/api/v1/repos/{repo}/pulls"
                    | "/api/v1/repos/{repo}/pulls/{number}/action"
                    | "/api/v1/catalog/repositories/{id}/pulls"
                    | "/api/v1/catalog/repositories/{id}/diagram-proposals"
                    | "/api/v1/catalog/repositories/{id}/pulls/{number}/action"
                    | "/api/v1/catalog/repositories/{id}/pulls/{number}/tasks"
                    | "/api/v1/catalog/repositories/{id}/pulls/{number}/comments"
                    | "/api/v1/catalog/repositories/{id}/sync/check"
                    | "/api/v1/catalog/repositories/{id}/sync/runs"
            ))
}

/// Opaque request-owned permit. Only verified middleware may construct it;
/// neither a caller DTO/header nor an internal metadata accessor supplies it.
#[derive(Clone)]
pub struct RepositoryWrite {
    proof: std::sync::Arc<ConfirmedSpaceRead>,
    storage: String,
    actor: uuid::Uuid,
    min_role: cicd_app::Role,
}
impl RepositoryWrite {
    pub(crate) fn confirmed(
        proof: ConfirmedSpaceRead,
        storage: String,
        actor: uuid::Uuid,
        min_role: cicd_app::Role,
    ) -> Self {
        Self {
            proof: std::sync::Arc::new(proof),
            storage,
            actor,
            min_role,
        }
    }
    pub(crate) async fn for_repository(
        pool: &PgPool,
        storage: &str,
        permit: Option<Self>,
    ) -> Result<Option<Self>, ApiError> {
        if let Some(permit) = permit {
            permit.require()?;
            if permit.storage != storage {
                return Err(ApiError::forbidden());
            }
            Ok(Some(permit))
        } else if active(pool).await? {
            Err(ApiError::forbidden())
        } else {
            Ok(None)
        }
    }
    pub(crate) fn require(&self) -> Result<(), SpaceAdmissionError> {
        self.proof.admission().map(|_| ())
    }
    pub(crate) fn proof(&self) -> &ConfirmedSpaceRead {
        &self.proof
    }
    /// Keep confirmed local role and lifecycle state stable until commit.
    /// The existing namespace lease has already fenced archive and mapping changes.
    pub(crate) async fn lock(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ) -> Result<String, CatalogError> {
        self.lock_access(tx, None).await
    }

    pub(crate) async fn lock_project(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        project: uuid::Uuid,
    ) -> Result<String, CatalogError> {
        self.lock_access(tx, Some(project)).await
    }

    async fn lock_access(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        project: Option<uuid::Uuid>,
    ) -> Result<String, CatalogError> {
        self.require()?;
        let row: Option<(String, String, bool)> =
            sqlx::query_as("SELECT username,role,enabled FROM users WHERE id=$1 FOR SHARE")
                .bind(self.actor)
                .fetch_optional(&mut **tx)
                .await?;
        let (username, role, enabled) = row.ok_or(CatalogError::Forbidden)?;
        let role = cicd_app::Role::parse(&role).ok_or(CatalogError::Forbidden)?;
        if !enabled {
            return Err(CatalogError::Forbidden);
        }
        if role < self.min_role {
            let project = project.ok_or(CatalogError::Forbidden)?;
            let scoped_role: Option<String> = sqlx::query_scalar(
                "SELECT m.role FROM project_memberships m
                 JOIN projects p ON p.id=m.project_id
                 JOIN repository_catalog r ON r.id=p.repository_id
                 WHERE m.project_id=$1 AND m.user_id=$2 AND r.storage_name=$3
                 FOR SHARE OF m,p,r",
            )
            .bind(project)
            .bind(self.actor)
            .bind(&self.storage)
            .fetch_optional(&mut **tx)
            .await?;
            if scoped_role
                .as_deref()
                .and_then(cicd_app::Role::parse)
                .is_none_or(|role| role < self.min_role)
            {
                return Err(CatalogError::Forbidden);
            }
        }
        let row: Option<(uuid::Uuid,uuid::Uuid,i64,String)>=sqlx::query_as(
            "SELECT c.registry_instance_id,c.space_id,c.revision,c.state FROM repository_catalog r JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE r.storage_name=$1 FOR SHARE OF c",
        ).bind(&self.storage).fetch_optional(&mut **tx).await?;
        let (registry_instance_id, space_id, revision, state) =
            row.ok_or(CatalogError::Forbidden)?;
        let admission = self.proof.admission()?;
        if state != "active" {
            return Err(CatalogError::Conflict("space_resource_read_only"));
        }
        if !admission.spaces.iter().any(|s| {
            s.space
                == SpaceRef {
                    registry_instance_id,
                    space_id,
                }
                && s.revision == revision
                && s.state == SpaceState::Active
        }) {
            return Err(CatalogError::Unavailable("space_projection_revision_stale"));
        }
        self.require()?;
        Ok(username)
    }
    pub(crate) fn response(
        &self,
        response: axum::response::Response,
    ) -> Result<axum::response::Response, ApiError> {
        if !self.proof.is_current() {
            // A known rejected operation stays rejected without protected detail.
            // A success or an unknown effect must require exact state readback.
            if response.status().is_client_error() {
                return Err(ApiError::forbidden());
            }
            return Err(ApiError::service_unavailable(
                "Результат операции не подтверждён; перечитайте состояние перед повтором",
            ));
        }
        // Keep the same proof across response handoff without cloning/minting it.
        let proof = self.proof.clone();
        let (mut parts, body) = response.into_parts();
        parts.headers.insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("private, no-store"),
        );
        use tokio_stream::StreamExt;
        let stream = body.into_data_stream().map(move |chunk| {
            if !proof.is_current() {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "space_admission_expired",
                ))
            } else {
                chunk.map_err(std::io::Error::other)
            }
        });
        Ok(axum::response::Response::from_parts(
            parts,
            axum::body::Body::from_stream(stream),
        ))
    }
}
pub(crate) fn require_write(permit: Option<&RepositoryWrite>) -> Result<(), ApiError> {
    permit
        .map(RepositoryWrite::require)
        .transpose()
        .map(|_| ())
        .map_err(ApiError::from)
}

/// Match the framework route, then use the same decoded params as the handler.
/// Raw URI parsing must never turn an encoded owner into unscoped access.
pub(crate) async fn repository_request_storage(
    pool: &PgPool,
    parts: &mut axum::http::request::Parts,
) -> Result<Option<String>, ApiError> {
    let route = parts
        .extensions
        .get::<axum::extract::MatchedPath>()
        .map(|path| path.as_str())
        .unwrap_or("");
    if !repository_read_route(&parts.method, route) && !repository_write_route(&parts.method, route)
    {
        return Ok(None);
    }
    use axum::extract::FromRequestParts;
    let params = axum::extract::RawPathParams::from_request_parts(parts, &())
        .await
        .map_err(|_| ApiError::bad_request("invalid_repository_path"))?;
    // Resolve identity only. Kind/readiness are protected metadata and remain
    // the handler's responsibility after admission, never a pre-admission oracle.
    let storage: Option<String> = if let Some((_, repo)) =
        params.iter().find(|(key, _)| *key == "repo")
    {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT storage_name FROM repository_catalog WHERE id=forge_repository_public_id($1)",
        )
        .bind(repo.strip_suffix(".git").unwrap_or(repo))
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal)?
        .flatten()
    } else if let Some((_, project)) = params.iter().find(|(key, _)| *key == "project_id") {
        let project = uuid::Uuid::parse_str(project)
            .map_err(|_| ApiError::bad_request("invalid_configuration_id"))?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT r.storage_name FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1",
        ).bind(project).fetch_optional(pool).await.map_err(ApiError::internal)?.flatten()
    } else if let Some((_, workspace)) = params.iter().find(|(key, _)| *key == "workspace_id") {
        let workspace = uuid::Uuid::parse_str(workspace)
            .map_err(|_| ApiError::bad_request("invalid_workspace_id"))?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT r.storage_name FROM development_workspaces w JOIN repository_catalog r ON r.id=w.repository_id WHERE w.id=$1",
        ).bind(workspace).fetch_optional(pool).await.map_err(ApiError::internal)?.flatten()
    } else {
        let id = params
            .iter()
            .find(|(key, _)| *key == "id")
            .and_then(|(_, value)| uuid::Uuid::parse_str(value).ok())
            .ok_or_else(|| ApiError::bad_request("invalid_repository_id"))?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT storage_name FROM repository_catalog WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::internal)?
        .flatten()
    };
    storage.map(Some).ok_or_else(ApiError::not_found)
}

impl CatalogRead {
    pub(crate) fn select_view(
        mut self,
        view: &ViewSelection,
        project_scope: Option<&ViewRepositories>,
    ) -> Result<Self, CatalogError> {
        let selected = view.spaces.as_deref();
        let linked = match (view.projects.as_deref(), project_scope) {
            (None, None) => None,
            (Some([]), None) => Some(&[][..]),
            (Some([_, ..]), Some(scope)) => Some(scope.spaces.as_slice()),
            _ => return Err(CatalogError::Unavailable("invalid_view_project_scope")),
        };
        if selected.is_some() || linked.is_some() {
            let admitted: std::collections::HashSet<_> =
                self.proof.readable_spaces()?.into_iter().collect();
            if selected
                .into_iter()
                .chain(linked)
                .flatten()
                .any(|space| !admitted.contains(space))
            {
                return Err(CatalogError::Forbidden);
            }
            let linked =
                linked.map(|spaces| spaces.iter().collect::<std::collections::HashSet<_>>());
            let included = |space: &SpaceRef| {
                selected.is_none_or(|spaces| spaces.contains(space))
                    && linked.as_ref().is_none_or(|spaces| spaces.contains(space))
            };
            self.spaces.retain(included);
            self.space_groups.retain(|space, _| included(space));
            self.groups = self.space_groups.values().copied().collect();
        }
        if let Some(scope) = project_scope {
            self.view_deadline = Some(delegated_deadline(
                &self.proof,
                scope.validity,
                self.view_deadline,
            )?);
        }
        if view.projects.is_some() {
            self.view_bindings = Some(
                project_scope
                    .into_iter()
                    .flat_map(|scope| &scope.bindings)
                    .filter_map(|binding| {
                        self.space_groups
                            .get(&binding.space)
                            .map(|group| (*group, binding.repository_id))
                    })
                    .unzip(),
            );
        }
        Ok(self)
    }

    pub(crate) fn view_bindings(&self) -> (Option<&[uuid::Uuid]>, Option<&[uuid::Uuid]>) {
        self.view_bindings
            .as_ref()
            .map_or((None, None), |(groups, repositories)| {
                (Some(groups.as_slice()), Some(repositories.as_slice()))
            })
    }

    pub(crate) fn response(
        self,
        response: axum::response::Response,
    ) -> Result<axum::response::Response, ApiError> {
        read_response_until(self.proof, self.view_deadline, response)
    }
}

fn delegated_deadline(
    proof: &ConfirmedSpaceRead,
    validity: AdmissionValidity,
    prior: Option<std::time::Instant>,
) -> Result<std::time::Instant, CatalogError> {
    let identity = proof.admission()?.identity.clone();
    let ceiling = prior.map_or(proof.monotonic_deadline(), |prior| {
        prior.min(proof.monotonic_deadline())
    });
    let clock = pdlc_shared::space_lifecycle::SpaceOwnerAuthority::confirmed(identity, validity)
        .ok_or(CatalogError::Forbidden)?
        .restrict_deadline(ceiling);
    Ok(clock.monotonic_deadline())
}

pub(crate) fn delegated_response(
    proof: ConfirmedSpaceRead,
    validity: AdmissionValidity,
    response: axum::response::Response,
) -> Result<axum::response::Response, ApiError> {
    let deadline = delegated_deadline(&proof, validity, None)?;
    read_response_until(proof, Some(deadline), response)
}

pub(crate) fn read_response(
    proof: ConfirmedSpaceRead,
    response: axum::response::Response,
) -> Result<axum::response::Response, ApiError> {
    read_response_until(proof, None, response)
}

fn read_response_until(
    proof: ConfirmedSpaceRead,
    deadline: Option<std::time::Instant>,
    mut response: axum::response::Response,
) -> Result<axum::response::Response, ApiError> {
    proof.admission().map_err(ApiError::from)?;
    if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
        return Err(ApiError::forbidden());
    }
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    let (parts, body) = response.into_parts();
    use tokio_stream::StreamExt;
    let stream = body.into_data_stream().map(move |chunk| {
        if !proof.is_current()
            || deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "space_admission_expired",
            ))
        } else {
            chunk.map_err(std::io::Error::other)
        }
    });
    Ok(axum::response::Response::from_parts(
        parts,
        axum::body::Body::from_stream(stream),
    ))
}
