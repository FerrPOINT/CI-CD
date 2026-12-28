use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use axum::{
    body::{Body, Bytes},
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::Engine;
use serde::Deserialize;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use uuid::Uuid;

use crate::api::{ApiError, AppState};
use crate::repository_catalog::{HostedRepository, catalog_write_lease, resolve_hosted};

mod body;
mod deadline;
pub(crate) use deadline::{DeadlineError, GitDeadline};
pub(crate) mod proposals;
mod receive_hooks;

pub(crate) async fn notify_repository_change(pool: &PgPool, repository: Uuid) {
    if cicd_infra::repository_sync::mark_repository_dirty(pool, repository)
        .await
        .is_err()
    {
        tracing::warn!(%repository, "sync change signal unavailable; periodic reconciliation will recover");
    }
}

/// Native repository mutations share the fixed-clock owner and reference preparation
/// guard with receive-pack. The detached caller holds its lease/MutationGuard.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn native_output(
    state: &AppState,
    path: &Path,
    args: &[&str],
    input: Bytes,
    proof: Option<&pdlc_auth_core::service_bridge::ConfirmedSpaceRead>,
    application_clock: Option<GitDeadline>,
    guard: &cicd_infra::sync_git::MutationGuard,
    index: Option<&Path>,
) -> Result<std::process::Output, ApiError> {
    let deadline = match (
        proof.map(deadline::GitDeadline::admission),
        application_clock,
    ) {
        (Some(space), Some(application)) => Some(space.intersect(application)),
        (space, application) => space.or(application),
    };
    let mut command = Command::new("git");
    guard
        .inherit(&mut command)
        .map_err(crate::api::ApiError::from)?;
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
        command.env("GIT_NO_REPLACE_OBJECTS", "1");
    }
    let hooks = if let Some(deadline) = deadline.filter(|_| args.first() == Some(&"update-ref")) {
        let hooks = receive_hooks::ReceiveHooks::prepare(
            state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
            path,
            false,
        )
        .await?;
        if let Err(error) = hooks.proof_deadline(deadline) {
            hooks.cleanup();
            return Err(error);
        }
        command.arg("-c").arg(hooks.config());
        Some(hooks)
    } else {
        None
    };
    command
        .current_dir(path)
        .arg("--git-dir")
        .arg(path)
        .args(args);
    let output = deadline::output(&mut command, input, deadline).await;
    if let Some(hooks) = hooks {
        hooks.cleanup();
    }
    output
}

#[derive(Clone, Copy, Default)]
struct GitAccess {
    bootstrap: bool,
    deadline: Option<deadline::GitDeadline>,
    origin: Option<crate::pipeline_authority::Origin>,
}

impl GitAccess {
    fn response(self, response: Response) -> Response {
        match self.deadline {
            Some(proof) => proof.response(response),
            None => response,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GitConfig {
    pub root: PathBuf,
    pub internal_token: Option<String>,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/tmp/forge-test-repos"),
            internal_token: None,
        }
    }
}

#[derive(Debug, serde::Serialize, FromRow, utoipa::ToSchema)]
pub struct Repository {
    pub id: Uuid,
    pub name: String,
    pub visibility: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Validates a repository name: ascii word chars, no leading dot, no `..`,
/// max 100 chars. The `.git` suffix is optional and stripped.
pub fn validate_repo_name(input: &str) -> Result<String, String> {
    let name = input.trim().trim_end_matches(".git");
    if name.is_empty() || name.len() > 100 {
        return Err("repository name must be 1-100 characters".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("repository name allows only letters, digits, '-', '_', '.'".into());
    }
    if name.starts_with('.') || name.contains("..") {
        return Err("repository name must not start with '.' or contain '..'".into());
    }
    Ok(name.to_string())
}

fn repo_path(root: &Path, name: &str) -> PathBuf {
    root.join(format!("{name}.git"))
}

/// Only the catalog's opaque identity may initialize/reconcile this path.
pub(crate) async fn ensure_owned_bare_repository(
    config: &GitConfig,
    storage: &str,
    id: Uuid,
) -> Result<(), ApiError> {
    let storage = validate_repo_name(storage).map_err(ApiError::bad_request)?;
    let path = repo_path(&config.root, &storage);
    if tokio::fs::try_exists(&path)
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?
    {
        let output = Command::new("git")
            .arg(format!("--git-dir={}", path.display()))
            .args(["rev-parse", "--is-bare-repository"])
            .output()
            .await
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != "true" {
            return Err(ApiError::conflict("owned_repository_storage_invalid"));
        }
    } else {
        tokio::fs::create_dir_all(&config.root)
            .await
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
        init_bare_repository(&path).await?;
    }
    let hook = post_receive_hook(id, config.internal_token.as_deref());
    let hook_path = path.join("hooks/post-receive");
    tokio::fs::write(&hook_path, hook)
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755))
            .await
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    }
    Ok(())
}

/// Copy the complete branch and tag history into an unpublished catalog-owned
/// repository. The caller holds both repository identities and their owner clock.
pub(crate) async fn import_owned_repository_history(
    config: &GitConfig,
    source: &str,
    destination: &str,
    git_ref: &str,
    commit: &str,
    clock: GitDeadline,
) -> Result<(), ApiError> {
    let source = repo_path(
        &config.root,
        &validate_repo_name(source).map_err(ApiError::bad_request)?,
    );
    let destination = repo_path(
        &config.root,
        &validate_repo_name(destination).map_err(ApiError::bad_request)?,
    );
    if source == destination
        || !git_ref.starts_with("refs/heads/")
        || !cicd_domain::image_build::valid_commit(commit)
    {
        return Err(ApiError::bad_request("invalid_hosted_import_source"));
    }
    let mut check = Command::new("git");
    check.args(["check-ref-format", git_ref]);
    if !deadline::output(&mut check, Bytes::new(), Some(clock))
        .await?
        .status
        .success()
    {
        return Err(ApiError::bad_request("invalid_hosted_import_ref"));
    }
    let source_refs = import_refs(&source, clock).await?;
    let expected = format!("{git_ref} {commit}");
    if !source_refs.lines().any(|entry| entry == expected) {
        return Err(ApiError::conflict("hosted_import_source_changed"));
    }
    let source = tokio::fs::canonicalize(source)
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let mut fetch = Command::new("git");
    fetch
        .arg("--git-dir")
        .arg(&destination)
        .args([
            "-c",
            "protocol.file.allow=always",
            "fetch",
            "--atomic",
            "--prune",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
        ])
        .arg(&source)
        .args(["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"]);
    if !deadline::output(&mut fetch, Bytes::new(), Some(clock))
        .await?
        .status
        .success()
    {
        return Err(ApiError::service_unavailable(
            "hosted_import_fetch_unconfirmed",
        ));
    }
    let mut head = Command::new("git");
    head.arg("--git-dir")
        .arg(&destination)
        .args(["symbolic-ref", "HEAD", git_ref]);
    if !deadline::output(&mut head, Bytes::new(), Some(clock))
        .await?
        .status
        .success()
    {
        return Err(ApiError::conflict("hosted_import_head_unconfirmed"));
    }
    if import_refs(&destination, clock).await? != source_refs
        || import_refs(&source, clock).await? != source_refs
    {
        return Err(ApiError::conflict("hosted_import_ref_readback_differs"));
    }
    clock.require()?;
    Ok(())
}

async fn import_refs(path: &Path, clock: GitDeadline) -> Result<String, ApiError> {
    let mut command = Command::new("git");
    command.arg("--git-dir").arg(path).args([
        "for-each-ref",
        "--sort=refname",
        "--format=%(refname) %(objectname)",
        "refs/heads",
        "refs/tags",
    ]);
    let output = deadline::output(&mut command, Bytes::new(), Some(clock)).await?;
    if !output.status.success() {
        return Err(ApiError::conflict("hosted_import_refs_unavailable"));
    }
    String::from_utf8(output.stdout).map_err(|_| ApiError::conflict("hosted_import_refs_invalid"))
}

pub(crate) async fn verify_owned_reference(
    config: &GitConfig,
    storage: &str,
    git_ref: &str,
    commit: &str,
    clock: GitDeadline,
) -> Result<(), ApiError> {
    let path = repo_path(
        &config.root,
        &validate_repo_name(storage).map_err(ApiError::bad_request)?,
    );
    if !import_refs(&path, clock)
        .await?
        .lines()
        .any(|entry| entry == format!("{git_ref} {commit}"))
    {
        return Err(ApiError::conflict("approved_repository_source_changed"));
    }
    clock.require()?;
    Ok(())
}

/// The catalog keeps this repository unpublished until its original document
/// commit is confirmed. Deterministic objects make interrupted creation replayable.
pub(crate) async fn initialize_project_document(
    config: &GitConfig,
    storage: &str,
    id: Uuid,
    input: &crate::repository_catalog::InitialProjectDocument,
    clock: GitDeadline,
) -> Result<(), ApiError> {
    let path = repo_path(
        &config.root,
        &validate_repo_name(storage).map_err(ApiError::bad_request)?,
    );
    let blob = initial_git(
        &path,
        &["hash-object", "-w", "--stdin"],
        Bytes::copy_from_slice(input.markdown.as_bytes()),
        clock,
    )
    .await?;
    let tree = initial_git(
        &path,
        &["mktree"],
        Bytes::from(format!("100644 blob {blob}\tREADME.md\n")),
        clock,
    )
    .await?;
    let author = format!(
        "PDLC Project Creation <project-creation@pdlc.invalid> {} +0000",
        input.approved_unix_seconds
    );
    let object =
        format!("tree {tree}\nauthor {author}\ncommitter {author}\n\nInitialize project {id}\n");
    let commit = initial_git(
        &path,
        &["hash-object", "-t", "commit", "-w", "--stdin"],
        Bytes::from(object),
        clock,
    )
    .await?;
    initialize_main_ref(&path, &commit, clock).await?;
    if initial_git(&path, &["rev-parse", "HEAD:README.md"], Bytes::new(), clock).await? != blob {
        return Err(ApiError::conflict(
            "initial_project_document_readback_differs",
        ));
    }
    clock.require()?;
    Ok(())
}

async fn initialize_main_ref(
    path: &Path,
    commit: &str,
    clock: GitDeadline,
) -> Result<(), ApiError> {
    let reference = format!("refs/heads/main {commit}\n");
    let existing = import_refs(path, clock).await?;
    if existing.is_empty() {
        initial_git(
            path,
            &[
                "update-ref",
                "refs/heads/main",
                commit,
                "0000000000000000000000000000000000000000",
            ],
            Bytes::new(),
            clock,
        )
        .await?;
    } else if existing != reference {
        return Err(ApiError::conflict("repository_initial_branch_unavailable"));
    }
    if import_refs(path, clock).await? != reference {
        return Err(ApiError::conflict("repository_initial_branch_unavailable"));
    }
    clock.require()?;
    Ok(())
}

async fn initial_git(
    path: &Path,
    args: &[&str],
    input: Bytes,
    clock: GitDeadline,
) -> Result<String, ApiError> {
    let mut command = Command::new("git");
    command.arg("--git-dir").arg(path).args(args);
    let output = deadline::output(&mut command, input, Some(clock)).await?;
    if !output.status.success() {
        return Err(ApiError::conflict(
            "initial_project_document_git_unconfirmed",
        ));
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim_end().to_owned())
        .map_err(|_| ApiError::conflict("initial_project_document_git_invalid"))
}

/// A pending imported repository is still private to the catalog owner. The
/// original source remains untouched, and the initial document is one child
/// commit of the approved source head in the new repository.
pub(crate) async fn append_imported_project_document(
    config: &GitConfig,
    storage: &str,
    id: Uuid,
    input: &crate::repository_catalog::InitialProjectDocument,
    reference: &str,
    parent: &str,
    clock: GitDeadline,
) -> Result<(), ApiError> {
    let path = repo_path(
        &config.root,
        &validate_repo_name(storage).map_err(ApiError::bad_request)?,
    );
    let filename = "docs/pdlc-project.md";
    let collision = initial_git(
        &path,
        &["ls-tree", parent, "--", filename],
        Bytes::new(),
        clock,
    )
    .await?;
    if !collision.is_empty() {
        return Err(ApiError::conflict(
            "approved_project_document_path_already_exists",
        ));
    }
    verify_owned_reference(config, storage, reference, parent, clock).await?;
    let directory =
        tempfile::tempdir_in(&path).map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let index = directory.path().join("index");
    let run = |args: &[&str]| {
        let mut command = Command::new("git");
        command
            .arg("--git-dir")
            .arg(&path)
            .env("GIT_INDEX_FILE", &index)
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(args);
        command
    };
    let output =
        deadline::output(&mut run(&["read-tree", parent]), Bytes::new(), Some(clock)).await?;
    if !output.status.success() {
        return Err(ApiError::conflict("imported_project_tree_missing"));
    }
    let blob = initial_git(
        &path,
        &["hash-object", "-w", "--stdin"],
        Bytes::copy_from_slice(input.markdown.as_bytes()),
        clock,
    )
    .await?;
    let cacheinfo = format!("100644,{blob},{filename}");
    if !deadline::output(
        &mut run(&["update-index", "--add", "--cacheinfo", &cacheinfo]),
        Bytes::new(),
        Some(clock),
    )
    .await?
    .status
    .success()
    {
        return Err(ApiError::conflict(
            "imported_project_document_path_conflict",
        ));
    }
    let tree = deadline::output(&mut run(&["write-tree"]), Bytes::new(), Some(clock)).await?;
    if !tree.status.success() {
        return Err(ApiError::conflict("imported_project_tree_unconfirmed"));
    }
    let tree = String::from_utf8_lossy(&tree.stdout).trim().to_owned();
    let author = format!(
        "PDLC Project Creation <project-creation@pdlc.invalid> {} +0000",
        input.approved_unix_seconds
    );
    let object = format!(
        "tree {tree}\nparent {parent}\nauthor {author}\ncommitter {author}\n\nDocument imported project {id}\n"
    );
    let commit = initial_git(
        &path,
        &["hash-object", "-t", "commit", "-w", "--stdin"],
        Bytes::from(object),
        clock,
    )
    .await?;
    initial_git(
        &path,
        &["update-ref", reference, &commit, parent],
        Bytes::new(),
        clock,
    )
    .await?;
    verify_owned_reference(config, storage, reference, &commit, clock).await?;
    let spec = format!("{commit}:{filename}");
    if initial_git(&path, &["rev-parse", &spec], Bytes::new(), clock).await? != blob {
        return Err(ApiError::conflict(
            "imported_project_document_readback_differs",
        ));
    }
    Ok(())
}

async fn init_bare_repository(path: &Path) -> Result<(), ApiError> {
    let status = Command::new("git")
        .args(["init", "--bare", "--quiet", "--initial-branch=main"])
        .arg(path)
        .status()
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    if !status.success() {
        return Err(ApiError::bad_request("git init failed"));
    }
    Ok(())
}

/// Bootstrap only an owned, not-yet-ready hosted repository. The catalog's
/// durable creation timestamp makes the initial empty commit identical on retry.
pub(crate) async fn initialize_empty_main(
    config: &GitConfig,
    storage: &str,
    repository: Uuid,
    created_at: OffsetDateTime,
    clock: GitDeadline,
) -> Result<(), ApiError> {
    let path = repo_path(
        &config.root,
        &validate_repo_name(storage).map_err(ApiError::bad_request)?,
    );
    let tree = initial_git(&path, &["mktree"], Bytes::new(), clock).await?;
    let author = format!(
        "Forge <forge@localhost> {} +0000",
        created_at.unix_timestamp()
    );
    let object = format!(
        "tree {tree}\nauthor {author}\ncommitter {author}\n\nInitialize repository {repository}\n"
    );
    let commit = initial_git(
        &path,
        &["hash-object", "-t", "commit", "-w", "--stdin"],
        Bytes::from(object),
        clock,
    )
    .await?;
    initialize_main_ref(&path, &commit, clock).await
}

fn configured_internal_token(internal_token: Option<&str>) -> Option<&str> {
    internal_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitOperation {
    Read,
    Write,
}

impl GitOperation {
    fn service(self) -> &'static str {
        match self {
            Self::Read => "upload-pack",
            Self::Write => "receive-pack",
        }
    }
}

fn post_receive_hook(repository_id: Uuid, internal_token: Option<&str>) -> String {
    // A blank rendered line under a backslash continuation used to truncate
    // the curl command before `-d`: pushes silently failed with HTTP 400 on
    // deployments without an internal token. Build the curl block explicitly.
    let payload = format!(
        "{{\\\"repository_id\\\":\\\"{repository_id}\\\",\\\"ref_name\\\":\\\"$refname_json\\\",\\\"new_rev\\\":\\\"$newrev\\\"}}"
    );
    let token_line = configured_internal_token(internal_token)
        .map(|token| format!("    -H 'x-internal-token: {token}' \\\n"))
        .unwrap_or_default();
    format!(
        r#"#!/bin/sh
# Auto-generated by Forge CI/CD. Triggers pipelines on push.
while read -r oldrev newrev refname; do
  # Git forbids backslash/control in refs, but permits the JSON quote character.
  refname_json=$(printf '%s' "$refname" | sed 's/"/\\"/g')
  curl -fsS -X POST "http://127.0.0.1:22801/api/v1/internal/git-push" \
    -H 'content-type: application/json' \
{token_line}    -d "{payload}" >/dev/null 2>&1 || true
done
"#
    )
}

/// Rewrites the `post-receive` hook for every registered repository so hook
/// template fixes reach existing installations after upgrades (hooks are only
/// generated at repository creation otherwise).
pub async fn ensure_post_receive_hooks(pool: &PgPool, config: &GitConfig) {
    let names: Vec<(String,Uuid)> = match sqlx::query_as("SELECT storage_name,id FROM repository_catalog WHERE kind='hosted' AND ready ORDER BY storage_name")
        .fetch_all(pool)
        .await
    {
        Ok(names) => names,
        Err(error) => {
            tracing::warn!(?error, "could not list repositories for hook refresh");
            return;
        }
    };
    for (name, id) in names {
        let path = repo_path(&config.root, &name);
        if !path.join("HEAD").exists() {
            continue;
        }
        let hook_path = path.join("hooks").join("post-receive");
        if let Err(error) = tokio::fs::write(
            &hook_path,
            post_receive_hook(id, config.internal_token.as_deref()),
        )
        .await
        {
            tracing::warn!(repository = %name, ?error, "could not refresh post-receive hook");
        }
    }
}

pub async fn create_repository_core(
    pool: &PgPool,
    config: &GitConfig,
    raw_name: &str,
    visibility: Option<&str>,
) -> Result<Repository, ApiError> {
    let visibility = match visibility.unwrap_or("private") {
        "public" => "public".to_string(),
        _ => "private".to_string(),
    };
    let name = validate_repo_name(raw_name).map_err(ApiError::bad_request)?;
    let id = Uuid::new_v4();
    let path = repo_path(&config.root, &name);
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM repositories WHERE name = $1)")
        .bind(&name)
        .fetch_one(pool)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::bad_request(format!(
            "repository '{name}' already exists"
        )));
    }
    tokio::fs::create_dir_all(&config.root)
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    init_bare_repository(&path).await?;
    let hook_path = path.join("hooks").join("post-receive");
    tokio::fs::write(
        &hook_path,
        post_receive_hook(id, config.internal_token.as_deref()),
    )
    .await
    .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&hook_path) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&hook_path, perms);
        }
    }
    let repo = sqlx::query_as::<_, Repository>(
        "INSERT INTO repositories (id, name, visibility) VALUES ($1, $2, $3) RETURNING id, name, visibility, created_at",
    )
    .bind(id)
    .bind(&name)
    .bind(&visibility)
    .fetch_one(pool)
    .await
    .map_err(ApiError::internal)?;
    Ok(repo)
}

pub async fn list_repositories_core(pool: &PgPool) -> Result<Vec<Repository>, ApiError> {
    sqlx::query_as::<_, Repository>(
        "SELECT id, name, visibility, created_at FROM repositories ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(ApiError::internal)
}

pub async fn delete_repository_core(
    pool: &PgPool,
    config: &GitConfig,
    raw_name: &str,
) -> Result<(), ApiError> {
    let name = crate::repository_catalog::resolve_hosted(pool, raw_name)
        .await?
        .storage;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let row: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id,group_id FROM repository_catalog WHERE storage_name=$1 FOR UPDATE",
    )
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    let (id, group) = row.ok_or_else(ApiError::not_found)?;
    if group.is_some() {
        return Err(ApiError::conflict(
            "managed_repository_requires_namespace_lifecycle",
        ));
    }
    let referenced: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pull_requests WHERE repository_id=$1 UNION ALL SELECT 1 FROM projects WHERE repository_id=$1)").bind(id).fetch_one(&mut *tx).await.map_err(ApiError::internal)?;
    if referenced {
        return Err(ApiError::conflict("repository_history_must_be_preserved"));
    }
    sqlx::query("DELETE FROM repository_pr_counters WHERE repository_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    sqlx::query("DELETE FROM repository_catalog WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::internal)?;
    sqlx::query("DELETE FROM repositories WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::resource_delete)?;
    tx.commit().await.map_err(ApiError::internal)?;
    let path = repo_path(&config.root, &name);
    let _ = tokio::fs::remove_dir_all(path).await;
    Ok(())
}

/// Git uses the same JWT/PAT principal and project scope as the product API.
/// Public reads and isolated unauthenticated development retain their declared modes;
/// current Space/application admission and protected-ref bootstrap still apply.
async fn check_repo_access(
    state: &std::sync::Arc<AppState>,
    repository: &HostedRepository,
    headers: &HeaderMap,
    operation: GitOperation,
    admission_active: bool,
    application_active: bool,
) -> Result<GitAccess, ApiError> {
    let require_central = admission_active || application_active;
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let name = repository.storage.as_str();
    if operation == GitOperation::Write {
        let _lease = catalog_write_lease(state, repository.id).await?;
    }
    let visibility =
        sqlx::query_scalar::<_, String>("SELECT visibility FROM repositories WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await
            .map_err(ApiError::internal)?;

    if !require_central
        && operation == GitOperation::Read
        && visibility.as_deref() == Some("public")
    {
        return Ok(GitAccess::default());
    }

    let Some(auth_secret) = state.auth_secret.as_deref() else {
        if require_central {
            return Err(ApiError::service_unavailable(
                "central_auth_required_for_space_admission",
            ));
        }
        if visibility.is_none() {
            return Err(ApiError::not_found());
        }
        return Ok(GitAccess::default());
    };
    let token = bearer_or_basic_password(headers)?.ok_or_else(ApiError::unauthorized)?;
    let identity =
        crate::authentication::authenticate_bearer(pool, auth_secret, token.trim()).await?;
    let claims = &identity.claims;
    let required_scope = match operation {
        GitOperation::Read => "git:read",
        GitOperation::Write => "git:write",
    };
    identity.require_scope(required_scope)?;
    let global_role = cicd_app::Role::parse(&claims.role).ok_or_else(ApiError::unauthorized)?;
    if visibility.is_none() {
        return Err(ApiError::not_found());
    }
    let min_role = match operation {
        GitOperation::Read => cicd_app::Role::Viewer,
        GitOperation::Write => cicd_app::Role::Developer,
    };
    let common = if admission_active {
        Some(
            crate::space_admission::repository(
                pool,
                name,
                &identity,
                operation == GitOperation::Write,
            )
            .await?,
        )
    } else {
        None
    };
    // A project-token constraint still applies when common visibility grants read.
    if common.is_some() && operation == GitOperation::Read {
        if let Some(project) = claims.token_project_id {
            git_repository_linked_to_project(pool, name, project).await?;
        }
        identity.require_scope(required_scope)?;
        return Ok(GitAccess {
            bootstrap: false,
            deadline: common.as_ref().map(deadline::GitDeadline::admission),
            origin: crate::pipeline_authority::Origin::from_identity(&identity)?,
        });
    }
    let bootstrap = if claims.role == "service_account" {
        let project_id = claims.token_project_id.ok_or_else(ApiError::forbidden)?;
        git_repository_linked_to_project(pool, name, project_id).await?;
        false
    } else if crate::repository_catalog::repository_scope_allows(
        pool,
        name,
        claims.sub,
        global_role,
        min_role,
        claims.token_project_id,
    )
    .await?
    {
        global_role == cicd_app::Role::Admin
    } else {
        return Err(ApiError::forbidden());
    };
    // A successful asynchronous ACL lookup cannot renew the source token.
    identity.require_scope(required_scope)?;
    Ok(GitAccess {
        bootstrap,
        origin: crate::pipeline_authority::Origin::from_identity(&identity)?,
        deadline: common
            .as_ref()
            .map(deadline::GitDeadline::admission)
            .or_else(|| {
                identity
                    .central
                    .as_ref()
                    .map(deadline::GitDeadline::identity)
                    .or_else(|| {
                        identity
                            .product_personal
                            .as_ref()
                            .map(deadline::GitDeadline::product_personal)
                    })
            }),
    })
}

fn bearer_or_basic_password(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    if let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return Ok(Some(token.to_string()));
    }
    basic_password(headers)
}

fn basic_password(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
    {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(value)
            .map_err(|_| ApiError::unauthorized())?;
        let text = String::from_utf8_lossy(&decoded);
        if let Some((_, password)) = text.split_once(':') {
            return Ok(Some(password.to_string()));
        }
    }
    Ok(None)
}

async fn git_repository_linked_to_project(
    pool: &PgPool,
    repo: &str,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let linked = cicd_infra::project_access::repository_linked_to_project(pool, repo, project_id)
        .await
        .map_err(ApiError::internal)?;
    if linked {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

fn pkt_line(payload: &str) -> Vec<u8> {
    format!("{:04x}{}", payload.len() + 4, payload).into_bytes()
}

fn git_access_error(error: ApiError) -> Response {
    let mut response = error.into_response();
    if response.status() == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            axum::http::HeaderValue::from_static("Basic realm=\"Forge Git\""),
        );
    }
    response
}

async fn admit_git_request(
    state: &std::sync::Arc<AppState>,
    repo: &str,
    headers: &HeaderMap,
    operation: GitOperation,
) -> Result<
    (
        HostedRepository,
        GitAccess,
        Option<crate::development_workspaces::machine_git::Authorization>,
    ),
    ApiError,
> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    if headers.contains_key("x-runner-lease-id") {
        if operation != GitOperation::Read {
            return Err(ApiError::forbidden());
        }
        let repository = resolve_hosted(pool, repo).await?;
        let deadline =
            crate::runner_protocol::git_checkout_authority(pool, headers, repository.id).await?;
        return Ok((
            repository,
            GitAccess {
                deadline,
                ..GitAccess::default()
            },
            None,
        ));
    }
    let admission_active = crate::space_admission::active(pool).await?;
    let application_active = crate::central_auth::application_policy_required()?;
    let task = crate::development_workspaces::machine_git::admit(
        state,
        repo,
        headers,
        operation == GitOperation::Write,
    )
    .await?;
    if let Some((repository, task)) = task {
        let access = GitAccess {
            deadline: Some(task.deadline),
            ..GitAccess::default()
        };
        return Ok((repository, access, Some(task)));
    }

    let repository = resolve_hosted(pool, repo).await?;
    let access = check_repo_access(
        state,
        &repository,
        headers,
        operation,
        admission_active,
        application_active,
    )
    .await?;
    Ok((repository, access, None))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct InfoRefsParams {
    service: Option<String>,
}

#[utoipa::path(
    get,
    path = "/git/{repo}/info/refs",
    tag = "git",
    params(
        ("repo" = String, Path, description = "Repository name"),
        ("service" = Option<String>, Query, description = "git-upload-pack or git-receive-pack"),
    ),
    responses(
        (status = 200, description = "Git Smart HTTP ref advertisement"),
        (status = 400, description = "Missing or unsupported service"),
        (status = 401),
        (status = 404),
    ),
)]
pub async fn git_info_refs(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<InfoRefsParams>,
    headers: HeaderMap,
) -> Response {
    let operation = match params.service.as_deref() {
        Some("git-upload-pack") => GitOperation::Read,
        Some("git-receive-pack") => GitOperation::Write,
        _ => {
            return ApiError::bad_request("service parameter is required").into_response();
        }
    };
    let (repository, access, _) = match admit_git_request(&state, &repo, &headers, operation).await
    {
        Ok(request) => request,
        Err(error) => return git_access_error(error),
    };
    let path = repo_path(&state.git.root, &repository.storage);
    let service = operation.service();
    let output = tokio::spawn(async move {
        deadline::output(
            Command::new("git")
                .arg(service)
                .arg("--stateless-rpc")
                .arg("--advertise-refs")
                .arg(path),
            Bytes::new(),
            access.deadline,
        )
        .await
    })
    .await;
    let output = match output {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return git_access_error(error),
        Err(_) => {
            return ApiError::service_unavailable("Git advertisement waiter unavailable")
                .into_response();
        }
    };
    if !output.status.success() {
        return ApiError::internal(sqlx::Error::Io(std::io::Error::other(
            String::from_utf8_lossy(&output.stderr).to_string(),
        )))
        .into_response();
    }
    let mut body = pkt_line(&format!("# service=git-{service}\n"));
    body.extend_from_slice(b"0000");
    body.extend_from_slice(&output.stdout);
    access.response(
        (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                format!("application/x-git-{service}-advertisement"),
            )],
            body,
        )
            .into_response(),
    )
}

// Decoding is CPU work with up to the admitted decoded-body limit per worker.
// The permit stays with the blocking task if the HTTP future is cancelled.
static GIT_RPC_DECODE_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

async fn maybe_gunzip(headers: &HeaderMap, body: Bytes) -> Result<Bytes, ApiError> {
    let gzipped = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
    if !gzipped {
        return Ok(body);
    }
    let permit = GIT_RPC_DECODE_SLOTS
        .acquire()
        .await
        .map_err(|_| ApiError::service_unavailable("Git body decoder unavailable"))?;
    let decoded = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        body::decode_gzip(&body[..], crate::body_limits::GIT_SMART_HTTP_RPC_BYTES)
    })
    .await
    .map_err(|error| ApiError::internal(sqlx::Error::Io(std::io::Error::other(error))))?;
    decoded.map(Bytes::from).map_err(|error| match error {
        body::DecodeError::TooLarge => {
            ApiError::payload_too_large("git rpc body exceeds 100 MiB limit")
        }
        body::DecodeError::Invalid(error) => ApiError::internal(sqlx::Error::Io(error)),
    })
}

async fn run_git_service(
    state: std::sync::Arc<AppState>,
    repository: HostedRepository,
    operation: GitOperation,
    body: Bytes,
    access: GitAccess,
    task: Option<crate::development_workspaces::machine_git::Authorization>,
) -> Result<std::fs::File, ApiError> {
    // The owner waiter retains the guard until native Git exits, even if HTTP is cancelled.
    let path = repo_path(&state.git.root, &repository.storage);
    let write = operation == GitOperation::Write;
    let effect = crate::quiescence::enter(write)
        .map_err(|_| ApiError::service_unavailable("Forge draining"))?;
    let callback = if write {
        Some(
            crate::quiescence::git_hook_owner(&repository.storage)
                .map_err(|_| ApiError::service_unavailable("Git callback admission unavailable"))?,
        )
    } else {
        None
    };
    tokio::spawn(async move {
        let _effect = effect;
        let _callback = callback;
        let (_namespace_lease, mutation_guard) = if write {
            let lease = catalog_write_lease(&state, repository.id).await?;
            let guard =
                cicd_infra::sync_git::MutationGuard::acquire(&state.git.root, repository.id)
                    .await
                    .map_err(crate::api::ApiError::from)?;
            (Some(lease), Some(guard))
        } else {
            (None, None)
        };
        if let Some(proof) = access.deadline {
            proof.require()?;
        }
        let hooks = if write {
            let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
            let hooks = receive_hooks::ReceiveHooks::prepare(
                pool,
                &path,
                access.bootstrap && task.is_none(),
            )
            .await?;
            if let Some(task) = &task {
                let configured = state
                    .config
                    .http
                    .bind
                    .parse::<std::net::SocketAddr>()
                    .map(|address| address.port())
                    .map_err(|_| ApiError::service_unavailable("Git callback bind unavailable"));
                let installed = configured.and_then(|port| {
                    let internal = state.git.internal_token.as_deref().unwrap_or("");
                    hooks.developer_candidate(task, internal, port)
                });
                if let Err(error) = installed {
                    hooks.cleanup();
                    return Err(error);
                }
            }
            if let Some(proof) = access.deadline {
                if let Err(error) = hooks.proof_deadline(proof) {
                    hooks.cleanup();
                    return Err(error);
                }
            }
            Some(hooks)
        } else {
            None
        };
        run_git_service_owned(
            &state,
            GitServiceRequest {
                access,
                repository: write.then_some(&repository),
                path: &path,
                service: operation.service(),
                body,
                hooks,
                task_variant: task.is_some(),
                guard: mutation_guard.as_ref(),
            },
        )
        .await
    })
    .await
    .map_err(|_| ApiError::service_unavailable("Git service waiter unavailable"))?
}

struct GitServiceRequest<'a> {
    access: GitAccess,
    repository: Option<&'a HostedRepository>,
    path: &'a Path,
    service: &'a str,
    body: Bytes,
    hooks: Option<receive_hooks::ReceiveHooks>,
    task_variant: bool,
    guard: Option<&'a cicd_infra::sync_git::MutationGuard>,
}

async fn run_git_service_owned(
    state: &AppState,
    request: GitServiceRequest<'_>,
) -> Result<std::fs::File, ApiError> {
    let GitServiceRequest {
        access,
        repository,
        path,
        service,
        body,
        hooks,
        task_variant,
        guard,
    } = request;
    let GitAccess {
        origin,
        deadline: proof,
        ..
    } = access;
    let mut command = Command::new("git");
    command.kill_on_drop(true);
    if task_variant {
        command
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1");
    }
    if let Some(hooks) = &hooks {
        command.arg("-c").arg(hooks.config());
    }
    if let Some(guard) = guard
        && let Err(error) = guard.inherit(&mut command)
    {
        if let Some(hooks) = hooks {
            hooks.cleanup();
        }
        return Err(crate::api::ApiError::from(error));
    }
    command.arg(service).arg("--stateless-rpc").arg(path);
    let output = deadline::output_spooled(&mut command, body, proof, path).await;
    let notify = if output
        .as_ref()
        .is_ok_and(|(output, _)| output.status.success())
        && !task_variant
        && crate::central_auth::application_policy_required()?
    {
        notify_human_push(state, path, repository, origin, proof, hooks.as_ref()).await
    } else {
        Ok(())
    };
    if let Some(hooks) = hooks {
        hooks.cleanup();
    }
    let (output, output_file) = output?;
    if let Err(error) = notify {
        tracing::warn!(error=?error,"Accepted Git update has no authorized CI notification; no automatic native retry");
    }
    if !output.status.success() {
        if task_variant {
            return Err(ApiError::service_unavailable(
                "Git outcome unconfirmed; exact ref readback required",
            ));
        }
        return Err(ApiError::internal(sqlx::Error::Io(std::io::Error::other(
            String::from_utf8_lossy(&output.stderr).to_string(),
        ))));
    }
    Ok(output_file)
}

// At most two queued chunks plus the current read, independent of pack size.
// Dropping HTTP stops the reader; the OS removes the anonymous spool on close.
// Native Git has already exited under its original quiescence/mutation guards.
fn git_response_body(file: std::fs::File) -> Body {
    let (send, receive) = tokio::sync::mpsc::channel(2);
    tokio::spawn(async move {
        let mut file = tokio::fs::File::from_std(file);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let chunk = match file.read(&mut buffer).await {
                Ok(0) => break,
                Ok(size) => Ok(Bytes::copy_from_slice(&buffer[..size])),
                Err(error) => {
                    let _ = send.send(Err(error)).await;
                    break;
                }
            };
            if send.send(chunk).await.is_err() {
                break;
            }
        }
    });
    Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(receive))
}

#[utoipa::path(
    post,
    path = "/git/{repo}/git-upload-pack",
    tag = "git",
    request_body = Vec<u8>,
    params(("repo" = String, Path, description = "Repository name")),
    responses(
        (status = 200, description = "git-upload-pack or git-receive-pack result payload"),
        (status = 400, description = "Unsupported git service"),
        (status = 401),
        (status = 404),
        (status = 413, description = "git rpc body exceeds 100 MiB"),
    ),
)]
pub async fn git_service_endpoint(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let service = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("application/x-git-"))
        .and_then(|v| v.strip_suffix("-request"))
        .unwrap_or("");
    let operation = match service {
        "upload-pack" => GitOperation::Read,
        "receive-pack" => GitOperation::Write,
        _ => return ApiError::bad_request("unsupported git service").into_response(),
    };
    let (repository, access, task) =
        match admit_git_request(&state, &repo, &headers, operation).await {
            Ok(request) => request,
            Err(error) => return git_access_error(error),
        };
    let body = match maybe_gunzip(&headers, body).await {
        Ok(body) => body,
        Err(e) => return e.into_response(),
    };
    match run_git_service(state, repository, operation, body, access, task).await {
        Ok(out) => access.response(
            (
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    format!("application/x-git-{service}-result"),
                )],
                git_response_body(out),
            )
                .into_response(),
        ),
        Err(e) => git_access_error(e),
    }
}

#[utoipa::path(
    post,
    path = "/git/{repo}/git-receive-pack",
    tag = "git",
    request_body = Vec<u8>,
    params(("repo" = String, Path, description = "Repository name")),
    responses(
        (status = 200, description = "git-receive-pack result payload"),
        (status = 400, description = "Unsupported git service"),
        (status = 401),
        (status = 404),
        (status = 413, description = "git rpc body exceeds 100 MiB"),
    ),
)]
#[allow(dead_code)]
pub async fn git_receive_pack_openapi() {}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GitPushEvent {
    pub repository_id: Uuid,
    pub ref_name: String,
    pub new_rev: String,
}

pub async fn canonical_info_refs(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath((group, repo)): AxumPath<(String, String)>,
    params: Query<InfoRefsParams>,
    headers: HeaderMap,
) -> Response {
    git_info_refs(
        State(state),
        AxumPath(format!("{group}/{repo}")),
        params,
        headers,
    )
    .await
}
pub async fn canonical_service(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath((group, repo)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    git_service_endpoint(
        State(state),
        AxumPath(format!("{group}/{repo}")),
        headers,
        body,
    )
    .await
}

/// Internal endpoint called by the generated `post-receive` hook.
/// Resolves repository identity and executes its saved push configuration decision.
#[utoipa::path(
    post,
    path = "/api/v1/internal/git-push",
    tag = "git",
    request_body = GitPushEvent,
    responses(
        (status = 200, description = "Pipeline trigger decision"),
        (status = 400),
        (status = 401),
    ),
)]
pub async fn internal_git_push(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
    axum::Json(event): axum::Json<GitPushEvent>,
) -> Result<axum::Json<serde_json::Value>, ApiError> {
    if let Some(expected) = configured_internal_token(state.git.internal_token.as_deref()) {
        let provided = headers
            .get("x-internal-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if provided != expected {
            return Err(ApiError::unauthorized());
        }
    }
    if event.repository_id.is_nil() || !is_probable_object_id(&event.new_rev) {
        return Err(ApiError::bad_request("invalid_git_push_identity_or_commit"));
    }
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repository_id = event.repository_id;
    let name: String = sqlx::query_scalar(
        "SELECT storage_name FROM repository_catalog WHERE id=$1 AND kind='hosted' AND ready",
    )
    .bind(repository_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    process_git_push(
        &state,
        &HostedRepository {
            id: repository_id,
            storage: name,
        },
        &event.ref_name,
        &event.new_rev,
    )
    .await
}

async fn process_git_push(
    state: &AppState,
    repository: &HostedRepository,
    ref_name: &str,
    new_rev: &str,
) -> Result<axum::Json<serde_json::Value>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repository_id = repository.id;
    let name = repository.storage.as_str();
    crate::quiescence::require_git_hook_owner(name).map_err(|_| {
        ApiError::service_unavailable("Forge draining; no admitted Git callback owner")
    })?;
    // receive-pack owns the shared admission lease. Re-acquiring it here can
    // deadlock behind an archive waiter; pipeline INSERT owns its write guard.
    crate::repository_catalog::require_storage_writable(pool, name).await?;
    notify_repository_change(pool, repository_id).await;
    let short_ref = ref_name
        .strip_prefix("refs/heads/")
        .or_else(|| ref_name.strip_prefix("refs/tags/"))
        .unwrap_or(ref_name)
        .to_string();
    if is_zero_object_id(new_rev) {
        return Ok(axum::Json(serde_json::json!({
            "triggered": false,
            "pipeline_id": null,
            "reason": "deleted_ref"
        })));
    }
    let idempotency_key = git_push_idempotency_key(name, ref_name, new_rev);
    let project_id = cicd_infra::delivery_configs::push_decision(
        pool,
        repository_id,
        Some(&idempotency_key),
        Some(ref_name),
    )
    .await
    .map_err(ApiError::internal)?;
    match project_id {
        Some(project_id) => {
            let outcome = crate::execution::pipeline_trigger::create_pipeline_at_commit(
                pool,
                project_id,
                short_ref,
                crate::execution::pipeline_trigger::PIPELINE_TRIGGER_SOURCE_GIT_PUSH,
                &idempotency_key,
                &state.config.git.root,
                new_rev,
            )
            .await?;
            Ok(axum::Json(serde_json::json!({
                "triggered": true,
                "pipeline_id": outcome.pipeline.id,
                "replayed": outcome.replayed
            })))
        }
        None => Ok(axum::Json(
            serde_json::json!({"triggered": false, "pipeline_id": null}),
        )),
    }
}

fn is_zero_object_id(value: &str) -> bool {
    value.len() >= 40 && value.chars().all(|c| c == '0')
}

fn is_probable_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.chars().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn git_push_idempotency_key(repository: &str, ref_name: &str, new_rev: &str) -> String {
    use sha2::{Digest, Sha256};
    let payload = format!("{repository}\0{ref_name}\0{new_rev}");
    format!("git-push:{:x}", Sha256::digest(payload.as_bytes()))
}

// --- Axum HTTP handlers (thin wrappers over the core functions) ---

#[derive(Deserialize, utoipa::ToSchema)]
pub struct CreateRepositoryBody {
    pub name: String,
    #[serde(default)]
    pub visibility: Option<String>,
}

#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct DeletedRepository {
    pub deleted: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/repositories",
    tag = "repos",
    request_body = CreateRepositoryBody,
    responses(
        (status = 200, body = Repository),
        (status = 400),
        (status = 503),
    ),
)]
pub async fn create_repository(
    State(state): State<std::sync::Arc<AppState>>,
    axum::Json(body): axum::Json<CreateRepositoryBody>,
) -> Result<axum::Json<Repository>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repo =
        create_repository_core(pool, &state.git, &body.name, body.visibility.as_deref()).await?;
    Ok(axum::Json(repo))
}

#[utoipa::path(
    get,
    path = "/api/v1/repositories",
    tag = "repos",
    responses(
        (status = 200, body = [Repository]),
        (status = 503),
    ),
)]
pub async fn list_repositories(
    State(state): State<std::sync::Arc<AppState>>,
) -> Result<axum::Json<Vec<Repository>>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repos = list_repositories_core(pool).await?;
    Ok(axum::Json(repos))
}

#[utoipa::path(
    delete,
    path = "/api/v1/repositories/{name}",
    tag = "repos",
    params(("name" = String, Path, description = "Repository name")),
    responses(
        (status = 200, body = DeletedRepository),
        (status = 404),
        (status = 409, description = "Resource retained by immutable SDLC workspace history"),
        (status = 503),
    ),
)]
pub async fn delete_repository(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Result<axum::Json<DeletedRepository>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    delete_repository_core(pool, &state.git, &name).await?;
    Ok(axum::Json(DeletedRepository {
        deleted: name.trim_end_matches(".git").to_string(),
    }))
}

async fn notify_human_push(
    state: &AppState,
    path: &Path,
    repository: Option<&HostedRepository>,
    origin: Option<crate::pipeline_authority::Origin>,
    proof: Option<GitDeadline>,
    hooks: Option<&receive_hooks::ReceiveHooks>,
) -> Result<(), ApiError> {
    let origin = origin
        .ok_or_else(ApiError::forbidden)?
        .restrict(proof.ok_or_else(ApiError::forbidden)?);
    let repository = repository.ok_or_else(ApiError::forbidden)?;
    let updates = hooks.ok_or_else(ApiError::forbidden)?.updates()?;
    crate::pipeline_authority::with_origin(Some(origin), async {
        for (_, new, reference) in updates {
            if is_zero_object_id(&new) {
                continue;
            }
            proof.ok_or_else(ApiError::forbidden)?.require()?;
            let observed = deadline::output(
                Command::new("git")
                    .arg("--git-dir")
                    .arg(path)
                    .arg("rev-parse")
                    .arg("--verify")
                    .arg(&reference),
                Bytes::new(),
                proof,
            )
            .await?;
            if !observed.status.success() || String::from_utf8_lossy(&observed.stdout).trim() != new
            {
                continue;
            }
            let _ = process_git_push(state, repository, &reference, &new).await?;
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn planned_repository_initializes_one_empty_base_and_replays() {
        let dir = tempfile::tempdir().unwrap();
        let config = GitConfig {
            root: dir.path().to_owned(),
            internal_token: None,
        };
        let repository = Uuid::new_v4();
        let created_at = OffsetDateTime::now_utc();
        let clock =
            GitDeadline::native(std::time::Instant::now() + std::time::Duration::from_secs(60))
                .unwrap();
        ensure_owned_bare_repository(&config, "new", repository)
            .await
            .unwrap();
        initialize_empty_main(&config, "new", repository, created_at, clock)
            .await
            .unwrap();
        initialize_empty_main(&config, "new", repository, created_at, clock)
            .await
            .unwrap();
        let path = repo_path(&config.root, "new");
        let count = Command::new("git")
            .arg("--git-dir")
            .arg(&path)
            .args(["rev-list", "--count", "refs/heads/main"])
            .output()
            .await
            .unwrap();
        assert!(count.status.success());
        assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
        let tree = Command::new("git")
            .arg("--git-dir")
            .arg(&path)
            .args(["ls-tree", "refs/heads/main"])
            .output()
            .await
            .unwrap();
        assert!(tree.status.success());
        assert!(tree.stdout.is_empty());
        assert!(
            initialize_empty_main(&config, "new", Uuid::new_v4(), created_at, clock)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn project_creation_import_preserves_refs_and_replays_original_document() {
        use crate::repository_catalog::InitialProjectDocument;
        let directory = tempfile::tempdir().unwrap();
        let config = GitConfig {
            root: directory.path().into(),
            internal_token: None,
        };
        let source = repo_path(&config.root, "source");
        let destination = repo_path(&config.root, "destination");
        init_bare_repository(&source).await.unwrap();
        init_bare_repository(&destination).await.unwrap();
        let clock =
            GitDeadline::native(std::time::Instant::now() + std::time::Duration::from_secs(60))
                .unwrap();
        let original = InitialProjectDocument {
            markdown: "# Existing product\n".into(),
            approved_unix_seconds: 1797909000,
        };
        let source_id = Uuid::new_v4();
        initialize_project_document(&config, "source", source_id, &original, clock)
            .await
            .unwrap();
        let commit = initial_git(&source, &["rev-parse", "HEAD"], Bytes::new(), clock)
            .await
            .unwrap();
        for reference in ["refs/heads/feature", "refs/tags/v1"] {
            initial_git(
                &source,
                &["update-ref", reference, &commit],
                Bytes::new(),
                clock,
            )
            .await
            .unwrap();
        }
        let refs = import_refs(&source, clock).await.unwrap();
        let approved = InitialProjectDocument {
            markdown: "# Accepted project baseline\n".into(),
            approved_unix_seconds: 1797909001,
        };
        let id = Uuid::new_v4();
        let mut published = None;
        for _ in 0..2 {
            import_owned_repository_history(
                &config,
                "source",
                "destination",
                "refs/heads/main",
                &commit,
                clock,
            )
            .await
            .unwrap();
            assert_eq!(import_refs(&destination, clock).await.unwrap(), refs);
            append_imported_project_document(
                &config,
                "destination",
                id,
                &approved,
                "refs/heads/main",
                &commit,
                clock,
            )
            .await
            .unwrap();
            let head = initial_git(&destination, &["rev-parse", "HEAD"], Bytes::new(), clock)
                .await
                .unwrap();
            assert_ne!(head, commit);
            if let Some(prior) = &published {
                assert_eq!(prior, &head);
            }
            published = Some(head);
            assert_eq!(
                initial_git(&destination, &["rev-parse", "HEAD^"], Bytes::new(), clock)
                    .await
                    .unwrap(),
                commit
            );
            assert_eq!(
                initial_git(
                    &destination,
                    &["show", "HEAD:README.md"],
                    Bytes::new(),
                    clock
                )
                .await
                .unwrap(),
                original.markdown.trim_end()
            );
            assert_eq!(
                initial_git(
                    &destination,
                    &["show", "HEAD:docs/pdlc-project.md"],
                    Bytes::new(),
                    clock
                )
                .await
                .unwrap(),
                approved.markdown.trim_end()
            );
            assert_eq!(import_refs(&source, clock).await.unwrap(), refs);
        }
        assert!(
            import_owned_repository_history(
                &config,
                "source",
                "destination",
                "refs/heads/main",
                &"a".repeat(40),
                clock
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn git_rpc_spools_native_output_and_streams_exact_bytes() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("fixture");
        let repo = dir.path().join("repo.git");
        init_bare_repository(&repo).await.expect("bare repo");
        let mut input = Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .arg("--literally")
            .current_dir(&repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("blob");
        let mut bytes = vec![0u8; 2 * 1024 * 1024];
        let mut seed = 17u32;
        for byte in &mut bytes {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        input
            .stdin
            .take()
            .unwrap()
            .write_all(&bytes)
            .await
            .expect("blob input");
        let blob = input.wait_with_output().await.expect("blob output");
        assert!(blob.status.success());
        let oid = std::str::from_utf8(&blob.stdout).unwrap().trim();
        assert!(
            Command::new("git")
                .args(["update-ref", "refs/tags/large-blob", oid])
                .current_dir(&repo)
                .status()
                .await
                .unwrap()
                .success()
        );
        let mut request = pkt_line(&format!("want {oid}\n"));
        request.extend_from_slice(b"0000");
        request.extend_from_slice(&pkt_line("done\n"));
        let mut command = Command::new("git");
        command.args(["upload-pack", "--stateless-rpc"]).arg(&repo);
        let (output, out) = deadline::output_spooled(&mut command, request.into(), None, &repo)
            .await
            .expect("native Git RPC");
        assert!(output.status.success());
        assert!(
            output.stdout.is_empty(),
            "pack must not be retained in memory"
        );
        assert!(out.metadata().unwrap().len() > 1024 * 1024);
        let body = axum::body::to_bytes(git_response_body(out), 4 * 1024 * 1024)
            .await
            .expect("response");
        let pack = body.strip_prefix(b"0008NAK\n").expect("Git v1 NAK framing");
        let mut consumer = Command::new("git")
            .args(["index-pack", "--stdin"])
            .current_dir(&repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("native pack consumer");
        consumer
            .stdin
            .take()
            .unwrap()
            .write_all(pack)
            .await
            .unwrap();
        assert!(consumer.wait_with_output().await.unwrap().status.success());
        // Anonymous response storage never appears among repository entries.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let mut spool = tempfile::tempfile_in(dir.path()).unwrap();
        spool.write_all(&body).unwrap();
        use std::io::Seek;
        spool.rewind().unwrap();
        let streamed = axum::body::to_bytes(git_response_body(spool), 4 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(streamed, body);
    }

    #[tokio::test]
    async fn git_response_disconnect_releases_anonymous_storage() {
        use std::io::{Seek, Write};
        let dir = tempfile::tempdir().unwrap();
        let mut file = tempfile::tempfile_in(dir.path()).unwrap();
        file.write_all(&vec![42; 1024 * 1024]).unwrap();
        file.rewind().unwrap();
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata().unwrap();
            (metadata.dev(), metadata.ino())
        };
        let response = git_response_body(file);
        drop(response);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let is_open = || {
                std::fs::read_dir("/proc/self/fd")
                    .unwrap()
                    .filter_map(Result::ok)
                    .filter_map(|fd| std::fs::metadata(fd.path()).ok())
                    .any(|m| (m.dev(), m.ino()) == identity)
            };
            for _ in 0..100 {
                if !is_open() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            assert!(!is_open(), "HTTP cancellation retained its spool handle");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn validates_repo_names() {
        assert!(validate_repo_name("demo").is_ok());
        assert!(validate_repo_name("demo.git").is_ok());
        assert_eq!(validate_repo_name("demo.git").expect("valid name"), "demo");
        assert!(validate_repo_name("").is_err());
        assert!(validate_repo_name("../etc").is_err());
        assert!(validate_repo_name(".hidden").is_err());
        assert!(validate_repo_name("a..b").is_err());
        assert!(validate_repo_name("has space").is_err());
        assert!(validate_repo_name("спец").is_err());
    }

    #[test]
    fn pkt_line_prefix_is_hex_length() {
        let line = pkt_line("# service=git-upload-pack\n");
        assert_eq!(&line[..4], b"001e");
        assert!(line.ends_with(b"# service=git-upload-pack\n"));
    }

    #[tokio::test]
    async fn creates_and_deletes_bare_repository() {
        let dir = std::env::temp_dir().join(format!("forge-git-test-{}", Uuid::new_v4()));
        let config = GitConfig {
            root: dir.clone(),
            internal_token: Some("test-internal".into()),
        };
        tokio::fs::create_dir_all(&dir)
            .await
            .expect("create temp dir");
        // Minimal in-memory check is impossible without Postgres; verify hook + git layout directly.
        let path = repo_path(&dir, "demo");
        init_bare_repository(&path).await.expect("git init");
        assert_eq!(
            tokio::fs::read_to_string(path.join("HEAD"))
                .await
                .expect("read repository HEAD"),
            "ref: refs/heads/main\n"
        );
        let hook = post_receive_hook(Uuid::from_u128(1), config.internal_token.as_deref());
        assert!(hook.contains("x-internal-token: test-internal"));
        assert!(hook.contains(&Uuid::from_u128(1).to_string()));
        assert!(hook.contains("$refname"));
        assert!(hook.contains("$newrev"));
        assert!(hook.contains("/api/v1/internal/git-push"));
        let key = git_push_idempotency_key(
            "demo",
            "refs/heads/main",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        assert!(key.starts_with("git-push:"));
        assert_ne!(
            key,
            git_push_idempotency_key(
                "demo",
                "refs/heads/main",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            )
        );
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    #[cfg(unix)]
    fn post_receive_hook_preserves_quoted_ref_in_actual_shell() {
        use std::{io::Write, os::unix::fs::PermissionsExt, process::Stdio};
        let root = std::env::temp_dir().join(format!("forge-hook-json-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let hook = root.join("post-receive");
        let capture = root.join("payload.json");
        std::fs::write(
            &hook,
            post_receive_hook(Uuid::from_u128(1), Some("fixture-internal")),
        )
        .unwrap();
        let curl = root.join("curl");
        std::fs::write(&curl, "#!/bin/sh\nwhile test $# -gt 0; do if test \"$1\" = -d; then printf '%s' \"$2\" > \"$FORGE_HOOK_CAPTURE\"; exit 0; fi; shift; done\nexit 1\n").unwrap();
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o700)).unwrap();
        let reference = "refs/heads/qa/a\"b-$(id)-кириллица";
        assert!(
            std::process::Command::new("git")
                .args(["check-ref-format", reference])
                .status()
                .unwrap()
                .success()
        );
        let mut child = std::process::Command::new("sh")
            .arg(&hook)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .env("FORGE_HOOK_CAPTURE", &capture)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "{} {} {reference}",
            "0".repeat(40),
            "a".repeat(40)
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
        let payload: serde_json::Value = serde_json::from_slice(&std::fs::read(capture).unwrap())
            .expect("actual hook emits valid JSON for every Git-valid quote");
        assert_eq!(payload["repository_id"], Uuid::from_u128(1).to_string());
        assert_eq!(payload.as_object().unwrap().len(), 3);
        assert_eq!(payload["ref_name"], reference);
        assert_eq!(payload["new_rev"], "a".repeat(40));
    }

    #[test]
    fn post_receive_hook_omits_blank_internal_token() {
        let hook = post_receive_hook(Uuid::from_u128(1), Some(" \t "));
        assert!(!hook.contains("x-internal-token"));
        assert!(hook.contains("/api/v1/internal/git-push"));
    }

    #[test]
    fn post_receive_hook_without_token_keeps_valid_shell_continuation() {
        let hook = post_receive_hook(Uuid::from_u128(1), None);
        // No blank line may sit between a backslash continuation and the next
        // curl argument: that truncated the command before `-d` and broke
        // push-triggered pipelines on deployments without an internal token.
        for (index, line) in hook.lines().enumerate() {
            if line.trim_end().ends_with('\\') {
                let next = hook
                    .lines()
                    .nth(index + 1)
                    .expect("continuation must be followed by a line");
                assert!(
                    !next.trim().is_empty(),
                    "blank continuation line in hook:\n{hook}"
                );
            }
        }
        assert!(hook.contains(&Uuid::from_u128(1).to_string()));
        assert!(!hook.contains("\\\"repository\\\""));
    }

    #[test]
    fn post_receive_hook_with_token_keeps_valid_shell_continuation() {
        let hook = post_receive_hook(Uuid::from_u128(1), Some("secret-token"));
        assert!(hook.contains("x-internal-token: secret-token"));
        for (index, line) in hook.lines().enumerate() {
            if line.trim_end().ends_with('\\') {
                let next = hook
                    .lines()
                    .nth(index + 1)
                    .expect("continuation must be followed by a line");
                assert!(
                    !next.trim().is_empty(),
                    "blank continuation line in hook:\n{hook}"
                );
            }
        }
    }
}
