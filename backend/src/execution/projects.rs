//! Application operations for project metadata and visibility.

use cicd_app::{Role, auth::AccessClaims};
use cicd_domain::repository_url::validate_repository_url;
use cicd_infra::projects::{self as store, Project, ProjectVisibility};
use serde::{Deserialize, Deserializer};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProjectError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("database is unavailable")]
    Unavailable,
    #[error("unauthorized")]
    Unauthorized,
    #[error("resource not found")]
    NotFound,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Delete(sqlx::Error),
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateProject {
    pub(crate) name: String,
    pub(crate) repository_url: String,
    pub(crate) default_branch: Option<String>,
    /// Target-model tenancy (AUTHORIZATION): optional during backfill.
    pub(crate) tenant_id: Option<Uuid>,
}

pub(crate) async fn create(
    pool: Option<&PgPool>,
    creator: Option<&AccessClaims>,
    input: CreateProject,
) -> Result<Project, ProjectError> {
    let name = input.name.trim();
    let repository_url = input.repository_url.trim();
    if name.is_empty() || repository_url.is_empty() {
        return Err(ProjectError::Invalid(
            "name and repository_url are required",
        ));
    }
    validate_repository_url(&input.repository_url).map_err(ProjectError::Invalid)?;

    let pool = pool.ok_or(ProjectError::Unavailable)?;
    let mut tx = pool.begin().await?;
    if let Some(tenant) = input.tenant_id
        && !store::lock_active_tenant(&mut tx, tenant).await?
    {
        return Err(ProjectError::Invalid("unknown or suspended tenant"));
    }
    let project = store::insert(
        &mut tx,
        Uuid::new_v4(),
        name,
        repository_url,
        input.default_branch.as_deref().unwrap_or("main"),
        input.tenant_id,
    )
    .await?;
    if let Some(creator) = creator {
        super::project_membership::grant_creator(&mut tx, project.id, creator.sub, &creator.role)
            .await?;
    }
    tx.commit().await?;
    Ok(project)
}

pub(crate) async fn list(
    pool: Option<&PgPool>,
    auth_required: bool,
    claims: Option<&AccessClaims>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Project>, ProjectError> {
    let pool = pool.ok_or(ProjectError::Unavailable)?;
    let visibility = if auth_required {
        let claims = claims.ok_or(ProjectError::Unauthorized)?;
        let role = Role::parse(&claims.role).ok_or(ProjectError::Unauthorized)?;
        let Some(visibility) = project_visibility(claims, role) else {
            return Ok(Vec::new());
        };
        visibility
    } else {
        ProjectVisibility::All
    };
    Ok(store::list_projects(pool, visibility, limit, offset).await?)
}

fn project_visibility(claims: &AccessClaims, role: Role) -> Option<ProjectVisibility> {
    if claims.role == "service_account" {
        return claims.token_project_id.map(ProjectVisibility::Bound);
    }
    Some(match role {
        Role::Admin => claims
            .token_project_id
            .map_or(ProjectVisibility::All, ProjectVisibility::Bound),
        _ => ProjectVisibility::Member {
            user_id: claims.sub,
            project_id: claims.token_project_id,
        },
    })
}

fn deserialize_present_nullable_i32<'de, D>(
    deserializer: D,
) -> Result<Option<Option<i32>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<i32>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, Default, utoipa::ToSchema)]
pub(crate) struct UpdateProject {
    pub(crate) name: Option<String>,
    pub(crate) repository_url: Option<String>,
    pub(crate) default_branch: Option<String>,
    /// K4.3 dispatch fairness: max concurrently active-leased jobs for this
    /// project (>=1). Omit to keep; null clears the limit.
    #[serde(default, deserialize_with = "deserialize_present_nullable_i32")]
    pub(crate) max_running_jobs: Option<Option<i32>>,
}

pub(crate) async fn update(
    pool: Option<&PgPool>,
    project: Uuid,
    input: UpdateProject,
) -> Result<Project, ProjectError> {
    if let (None, None, None, None) = (
        &input.name,
        &input.repository_url,
        &input.default_branch,
        &input.max_running_jobs,
    ) {
        return Err(ProjectError::Invalid(
            "at least one of name, repository_url, default_branch, max_running_jobs is required",
        ));
    }
    if let Some(cap) = input.max_running_jobs.flatten()
        && !(1..=4096).contains(&cap)
    {
        return Err(ProjectError::Invalid(
            "max_running_jobs must be between 1 and 4096",
        ));
    }
    for field in [&input.name, &input.repository_url, &input.default_branch]
        .into_iter()
        .flatten()
    {
        if field.trim().is_empty() {
            return Err(ProjectError::Invalid("fields cannot be empty"));
        }
    }
    if let Some(url) = &input.repository_url {
        validate_repository_url(url).map_err(ProjectError::Invalid)?;
    }

    let pool = pool.ok_or(ProjectError::Unavailable)?;
    store::update(
        pool,
        project,
        store::ProjectPatch {
            name: input.name.as_deref().map(str::trim),
            repository_url: input.repository_url.as_deref().map(str::trim),
            default_branch: input.default_branch.as_deref().map(str::trim),
            max_running_jobs: input.max_running_jobs,
        },
    )
    .await?
    .ok_or(ProjectError::NotFound)
}

pub(crate) async fn get(pool: Option<&PgPool>, project: Uuid) -> Result<Project, ProjectError> {
    let pool = pool.ok_or(ProjectError::Unavailable)?;
    store::get(pool, project)
        .await?
        .ok_or(ProjectError::NotFound)
}

pub(crate) async fn delete(pool: Option<&PgPool>, project: Uuid) -> Result<Uuid, ProjectError> {
    let pool = pool.ok_or(ProjectError::Unavailable)?;
    store::delete(pool, project)
        .await
        .map_err(ProjectError::Delete)?
        .ok_or(ProjectError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_list_respects_credential_binding_and_principal_kind() {
        let user_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();
        let mut claims: AccessClaims = serde_json::from_value(serde_json::json!({
            "sub": user_id, "role": "service_account", "iat": 0
        }))
        .unwrap();
        assert_eq!(project_visibility(&claims, Role::Developer), None);
        claims.token_project_id = Some(project_id);
        assert_eq!(
            project_visibility(&claims, Role::Developer),
            Some(ProjectVisibility::Bound(project_id))
        );
        claims.role = "developer".into();
        assert_eq!(
            project_visibility(&claims, Role::Developer),
            Some(ProjectVisibility::Member {
                user_id,
                project_id: Some(project_id)
            })
        );
        claims.role = "admin".into();
        assert_eq!(
            project_visibility(&claims, Role::Admin),
            Some(ProjectVisibility::Bound(project_id))
        );
        claims.token_project_id = None;
        assert_eq!(
            project_visibility(&claims, Role::Admin),
            Some(ProjectVisibility::All)
        );
    }
}
