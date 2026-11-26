//! Repository synchronization access, connection reads and run history.

use crate::{
    repository_catalog::{self, CatalogRepository, RepositoryAccessError},
    request_identity::{VerifiedRequestIdentity, bearer_token_has_scope},
    space_admission::{self, CatalogError, CatalogRead, REPOSITORY_CANDIDATE_PROBE},
};
use cicd_app::{
    Role,
    auth::AccessClaims,
    repository_sync::{Access, Error},
};
use cicd_domain::repository_sync::{
    Connection, Direction, Provider, RefResult, RepositoryNamespace, Settings, SyncRun,
};
use cicd_infra::repository_sync::{PgSyncStore, SyncListFilter};
use pdlc_shared::view_selection::ViewSelection;
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RepositorySyncError {
    #[error(transparent)]
    Sync(#[from] Error),
    #[error(transparent)]
    Admission(#[from] CatalogError),
    #[error(transparent)]
    Repository(#[from] RepositoryAccessError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(crate) fn access(claims: &AccessClaims) -> Access {
    let role = Role::parse(&claims.role).unwrap_or(Role::Viewer);
    Access {
        actor_id: claims.sub,
        project_id: claims.token_project_id,
        admin: role == Role::Admin,
        machine: claims.role == "service_account",
        writable: role >= Role::Developer,
    }
}

pub(crate) async fn authorize(
    store: &PgSyncStore,
    git_root: &Path,
    repository: Uuid,
    claims: &AccessClaims,
    write: bool,
    common_read: bool,
) -> Result<(Access, CatalogRepository), RepositorySyncError> {
    let access = access(claims);
    if write || !common_read {
        store.authorize(repository, access, write).await?;
    }
    let repo = repository_catalog::get_core(&store.pool, git_root, repository, None)
        .await?
        .ok_or(Error::NotFound)?;
    if write
        && (!repo.ready
            || repo.availability.is_some()
            || repo.state.as_deref().is_some_and(|state| state != "active"))
    {
        return Err(Error::Conflict("repository_read_only").into());
    }
    if write && !bearer_token_has_scope(claims, "git:write") {
        return Err(Error::Forbidden.into());
    }
    Ok((access, repo))
}

pub(crate) async fn list(
    store: &PgSyncStore,
    git_root: &Path,
    claims: &AccessClaims,
    filter: SyncListFilter<'_>,
    view: ViewSelection,
    identity: Option<&VerifiedRequestIdentity>,
    (limit, offset): (i64, i64),
) -> Result<(Vec<Connection>, i64, Option<CatalogRead>), RepositorySyncError> {
    validate_filter(&filter)?;
    let pool = &store.pool;
    let access = access(claims);
    let scoped = view.spaces.is_some() || view.projects.is_some();
    let enforced = !access.machine && space_admission::active(pool).await?;
    if scoped && access.machine {
        return Err(Error::Forbidden.into());
    }
    let (registries, spaces) = space_admission::space_ref_columns(view.spaces.as_deref());
    let selected_spaces = (registries.as_deref(), spaces.as_deref());
    let candidates = if filter.repository.is_none()
        && view
            .projects
            .as_ref()
            .is_some_and(|projects| !projects.is_empty())
        && (!filter.search.is_empty()
            || !filter.provider.is_empty()
            || !filter.state.is_empty()
            || filter.group.is_some())
    {
        let ids = filter
            .repository_candidates(
                pool,
                access.project_id,
                selected_spaces,
                REPOSITORY_CANDIDATE_PROBE,
            )
            .await?;
        space_admission::bounded_repository_candidates(ids)
    } else {
        None
    };
    let admission = if scoped || enforced {
        let identity = identity.ok_or(Error::Forbidden)?;
        let repository_ids = filter
            .repository
            .map(|id| vec![id])
            .or_else(|| candidates.clone());
        Some(space_admission::view_catalog(pool, identity, view, repository_ids).await?)
    } else {
        None
    };
    let groups = admission.as_ref().map(|scope| scope.groups.as_slice());
    let admitted_groups = if enforced { groups } else { None };
    let view_groups = if scoped { groups } else { None };
    let bindings = admission
        .as_ref()
        .map_or((None, None), CatalogRead::view_bindings);
    let mut tx = cicd_infra::read_snapshot(pool).await?;
    if let Some(expected) = candidates.as_deref() {
        let actual = filter
            .repository_candidates(
                &mut *tx,
                access.project_id,
                selected_spaces,
                REPOSITORY_CANDIDATE_PROBE,
            )
            .await?;
        space_admission::check_repository_candidates(expected, &actual)?;
    }
    let (mut items, total) = store
        .list(
            &mut tx,
            access,
            &filter,
            limit,
            offset,
            admitted_groups,
            view_groups,
            bindings,
        )
        .await?;
    tx.commit().await?;
    for item in &mut items {
        let repo = repository_catalog::get_core(pool, git_root, item.repository_id, groups)
            .await?
            .ok_or(Error::NotFound)?;
        item.can_manage_protected_branch_updates = access.can_manage_protected_branch_updates();
        item.writable = item.writable
            && repo.availability.is_none()
            && store
                .authorize(item.repository_id, access, true)
                .await
                .is_ok()
            && bearer_token_has_scope(claims, "git:write");
        if repo.availability.is_some() {
            item.paused_reason = Some("storage_unavailable".into());
        }
    }
    Ok((items, total, admission))
}

fn validate_filter(filter: &SyncListFilter<'_>) -> Result<(), Error> {
    if !["", "gitlab", "github"].contains(&filter.provider)
        || ![
            "",
            "enabled",
            "disabled",
            "queued",
            "running",
            "stopping",
            "reconciling",
            "success",
            "partial",
            "conflict",
            "failed",
            "canceled",
        ]
        .contains(&filter.state)
    {
        return Err(Error::Invalid("Некорректный фильтр синхронизаций".into()));
    }
    Ok(())
}

pub(crate) async fn connection(
    store: &PgSyncStore,
    git_root: &Path,
    repository: Uuid,
    connection_id: Uuid,
    claims: &AccessClaims,
    common_read: bool,
) -> Result<Connection, RepositorySyncError> {
    let (access, repo) = authorize(store, git_root, repository, claims, false, common_read).await?;
    let mut connection = store
        .connection_at(repository, connection_id, access)
        .await?
        .unwrap_or_else(|| Connection {
            id: connection_id,
            repository_id: repository,
            repository_name: repo.public_name,
            namespace: repo.namespace.map(|reference| RepositoryNamespace {
                registry_instance_id: reference.registry_instance_id,
                namespace_id: reference.namespace_id,
            }),
            version: 0,
            settings: Settings {
                provider: Provider::Github,
                instance_url: "https://github.com".into(),
                repository_path: String::new(),
                direction: Direction::Disabled,
                automatic: false,
                branch: None,
                protected_branch_updates: Default::default(),
            },
            has_credential: false,
            writable: false,
            can_manage_protected_branch_updates: false,
            paused_reason: None,
            worker_enabled: store.worker_enabled,
            next_check_at: None,
            active_run: None,
            last_run: None,
        });
    connection.can_manage_protected_branch_updates = access.can_manage_protected_branch_updates();
    connection.writable = store.authorize(repository, access, true).await.is_ok()
        && bearer_token_has_scope(claims, "git:write")
        && repo.ready
        && repo.availability.is_none()
        && repo.state.as_deref().is_none_or(|state| state == "active");
    if repo.availability.is_some() {
        connection.paused_reason = Some("storage_unavailable".into());
    }
    Ok(connection)
}

pub(crate) async fn runs(
    store: &PgSyncStore,
    repository: Uuid,
    connection: Uuid,
    view: ViewSelection,
    identity: Option<&VerifiedRequestIdentity>,
    (limit, offset): (i64, i64),
) -> Result<(Vec<SyncRun>, i64, Option<CatalogRead>), RepositorySyncError> {
    let catalog = if view.spaces.is_some() || view.projects.is_some() {
        let identity = identity.ok_or(Error::Forbidden)?;
        Some(
            space_admission::view_catalog(&store.pool, identity, view, Some(vec![repository]))
                .await?,
        )
    } else {
        None
    };
    let mut tx = cicd_infra::read_snapshot(&store.pool).await?;
    let included = if let Some(catalog) = &catalog {
        cicd_infra::project_access::repository_in_view(
            &mut tx,
            repository,
            &catalog.groups,
            catalog.view_bindings(),
        )
        .await?
    } else {
        true
    };
    let (items, total) = if included {
        PgSyncStore::runs_at(&mut *tx, repository, connection, limit, offset).await?
    } else {
        (Vec::new(), 0)
    };
    tx.commit().await?;
    Ok((items, total, catalog))
}

pub(crate) async fn run(
    store: &PgSyncStore,
    repository: Uuid,
    run: Uuid,
    connection: Option<Uuid>,
) -> Result<SyncRun, Error> {
    let run = store.run(repository, run).await?;
    if connection.is_some_and(|connection| connection != run.connection_id) {
        return Err(Error::NotFound);
    }
    Ok(run)
}

pub(crate) async fn refs(
    store: &PgSyncStore,
    repository: Uuid,
    run_id: Uuid,
    connection: Option<Uuid>,
    (limit, offset): (i64, i64),
) -> Result<(Vec<RefResult>, i64), Error> {
    run(store, repository, run_id, connection).await?;
    store.refs(run_id, limit, offset).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_filter_accepts_current_states_and_rejects_unknown_values() {
        for (provider, state) in [("", ""), ("gitlab", "running"), ("github", "stopping")] {
            assert!(
                validate_filter(&SyncListFilter {
                    provider,
                    state,
                    ..Default::default()
                })
                .is_ok()
            );
        }
        for (provider, state) in [("other", "running"), ("github", "archived")] {
            assert!(matches!(
                validate_filter(&SyncListFilter { provider, state, ..Default::default() }),
                Err(Error::Invalid(message)) if message == "Некорректный фильтр синхронизаций"
            ));
        }
    }
}
