pub mod api;
mod authentication;
#[cfg(test)]
mod authz_route_coverage;
pub(crate) mod body_limits;
pub mod central_auth;
pub mod config;
mod database_readiness;
pub mod delegated_credentials;
pub mod dispatch_signal;
mod local_auth;
pub mod metrics;
pub mod outbox;
pub(crate) mod pipeline_authority;
pub(crate) mod product_tokens;

pub mod quiescence;
pub mod rate_limit;
pub mod request_database;
pub(crate) mod request_identity;
pub(crate) mod schedule;
use std::path::{Path, PathBuf};
#[path = "../migration/catalog.rs"]
pub mod migration_catalog;

/// Versioned migrations directory shared by the server binary and integration tests (ADR-0008).
pub fn migrations_path() -> PathBuf {
    config::migrations_dir_from_env()
}

/// Load versioned migrations from the configured source directory.
pub async fn migrations() -> Result<sqlx::migrate::Migrator, sqlx::migrate::MigrateError> {
    let path = migrations_path();
    migrations_from_path(&path).await
}

/// Load versioned migrations from an explicit typed runtime config path.
pub async fn migrations_from_path(
    path: &Path,
) -> Result<sqlx::migrate::Migrator, sqlx::migrate::MigrateError> {
    migration_catalog::load(path).await
}
pub mod background_source;
pub(crate) mod candidate_evidence;
pub mod development_workspaces;
pub mod execution;
pub mod git_host;
pub mod namespace;
pub mod platform;
pub mod pull_comments;
pub mod pulls;
pub mod registered_devops_evidence;
pub mod registered_source;
pub mod repository_catalog;
pub mod repository_sync_worker;
pub mod runner;
pub(crate) mod runner_docker;
pub(crate) mod runner_image_build;
pub mod runner_protocol;
pub mod runner_workspace;
mod source_provision;
pub(crate) mod space_admission;
pub mod space_owner;
pub mod store;
pub mod task_delivery;
pub mod task_links;
pub(crate) mod task_owner;
pub mod workspace_spaces;

pub(crate) mod deployment_runtime;
mod execution_plan;
