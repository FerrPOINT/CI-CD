//! Project pipeline visibility and paging.

use crate::{
    request_identity::VerifiedRequestIdentity,
    space_admission::{self, CatalogError, CatalogRead},
};
use cicd_infra::{pipelines, projects};
use pdlc_shared::view_selection::ViewSelection;
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) async fn for_project(
    pool: &PgPool,
    project: Uuid,
    limit: i64,
    offset: i64,
    identity: Option<&VerifiedRequestIdentity>,
    view: ViewSelection,
) -> Result<(Vec<pipelines::Pipeline>, i64, Option<CatalogRead>), CatalogError> {
    let catalog = if view.spaces.is_some() || view.projects.is_some() {
        let identity = identity.ok_or(CatalogError::Forbidden)?;
        let repository_ids = if view
            .projects
            .as_ref()
            .is_some_and(|projects| !projects.is_empty())
        {
            let repository = projects::repository_id(pool, project).await?;
            Some(repository.into_iter().collect())
        } else {
            None
        };
        Some(space_admission::view_catalog(pool, identity, view, repository_ids).await?)
    } else {
        None
    };
    let bindings = catalog
        .as_ref()
        .map_or((None, None), CatalogRead::view_bindings);
    let groups = catalog.as_ref().map(|read| read.groups.as_slice());
    let (pipelines, total) =
        pipelines::list_for_project(pool, project, limit, offset, groups, bindings).await?;
    Ok((pipelines, total, catalog))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn explicit_empty_views_still_require_a_verified_identity() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgresql://127.0.0.1:1/pipeline_list_fixture")
            .unwrap();
        pool.close().await;
        let project = Uuid::new_v4();
        for selection in [
            ViewSelection {
                spaces: Some(Vec::new()),
                projects: None,
            },
            ViewSelection {
                spaces: None,
                projects: Some(Vec::new()),
            },
        ] {
            assert!(matches!(
                for_project(&pool, project, 10, 0, None, selection).await,
                Err(CatalogError::Forbidden)
            ));
        }
        assert!(matches!(
            for_project(&pool, project, 10, 0, None, ViewSelection::default()).await,
            Err(CatalogError::Storage(sqlx::Error::PoolClosed))
        ));
    }
}
