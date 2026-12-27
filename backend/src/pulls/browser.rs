//! Read-only repository browser views over the existing Git history and diff readers.
use super::{
    CommitInfo, CompareFilesCache, CompareFilesParams, DiffResult, GitPage, GitRead,
    comparison_commit, read_bounded_git_output, read_commit_history, read_diff_result,
    resolve_repo_path, resolve_revision,
};
use crate::api::{ApiError, AppState};
use axum::{
    Extension, Json,
    extract::{Path as RoutePath, Query, State},
};
use serde::{Deserialize, Serialize};
use std::{path::Path, process::Stdio, sync::Arc};

const MAX_COMMIT_METADATA: usize = 64 * 1024;

#[derive(Deserialize)]
pub struct RevisionQuery {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct RevisionInfo {
    pub default_branch: Option<String>,
    pub commit: Option<CommitInfo>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CommitMetadata {
    pub commit: CommitInfo,
    pub parents: Vec<String>,
    pub body: String,
    pub body_truncated: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CommitDetail {
    pub metadata: CommitMetadata,
    pub diff: DiffResult,
}

#[utoipa::path(
    get, path = "/api/v1/repos/{repo}/revision", tag = "repos",
    params(("repo" = String, Path), ("ref" = Option<String>, Query)),
    responses((status = 200, body = RevisionInfo), (status = 404)),
)]
pub async fn revision_info(
    State(state): State<Arc<AppState>>,
    RoutePath(repo): RoutePath<String>,
    Query(query): Query<RevisionQuery>,
) -> Result<Json<RevisionInfo>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    Ok(Json(
        read_revision(&path, query.git_ref.as_deref().unwrap_or("HEAD")).await?,
    ))
}

async fn read_revision(path: &Path, revision: &str) -> Result<RevisionInfo, ApiError> {
    let git = GitRead::Browsing(path);
    let symbolic = git
        .command()
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .output()
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let default_branch = symbolic
        .status
        .success()
        .then(|| {
            String::from_utf8_lossy(&symbolic.stdout)
                .trim()
                .strip_prefix("refs/heads/")
                .map(str::to_owned)
        })
        .flatten();
    let commit = match resolve_revision(git, &format!("{revision}^{{commit}}")).await? {
        Some(sha) => Some(read_metadata(git, &sha).await?.commit),
        None if revision == "HEAD" => {
            let refs = git
                .command()
                .args([
                    "for-each-ref",
                    "--count=1",
                    "--format=%(objectname)",
                    "refs/heads",
                    "refs/tags",
                ])
                .output()
                .await
                .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
            if !refs.status.success() || !refs.stdout.is_empty() {
                return Err(ApiError::not_found());
            }
            None
        }
        None => return Err(ApiError::not_found()),
    };
    Ok(RevisionInfo {
        default_branch,
        commit,
    })
}

#[utoipa::path(
    get, path = "/api/v1/repos/{repo}/commits/{sha}", tag = "repos",
    params(("repo" = String, Path), ("sha" = String, Path)),
    responses((status = 200, body = CommitDetail), (status = 400), (status = 404)),
)]
pub async fn commit_detail(
    State(state): State<Arc<AppState>>,
    Extension(comparisons): Extension<Arc<CompareFilesCache>>,
    RoutePath((repo, sha)): RoutePath<(String, String)>,
) -> Result<Json<CommitDetail>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    Ok(Json(read_commit_detail(&path, &comparisons, &sha).await?))
}

async fn read_commit_detail(
    path: &Path,
    comparisons: &CompareFilesCache,
    sha: &str,
) -> Result<CommitDetail, ApiError> {
    let git = GitRead::Pinned(path);
    let head = comparison_commit(git, sha).await?;
    if head != sha {
        return Err(ApiError::bad_request(
            "Commit detail requires a full commit ID",
        ));
    }
    let metadata = read_metadata(git, &head).await?;
    let base = match metadata.parents.first() {
        Some(parent) => parent.clone(),
        None => empty_tree(git).await?,
    };
    let diff = read_diff_result(path, comparisons, base, head).await?;
    Ok(CommitDetail { metadata, diff })
}

async fn read_metadata(git: GitRead<'_>, sha: &str) -> Result<CommitMetadata, ApiError> {
    let mut command = git.command();
    command.args([
        "show",
        "--no-patch",
        "--no-show-signature",
        "--format=format:%H%x00%an%x00%ae%x00%ci%x00%P%x00%s%x00%b",
        sha,
        "--",
    ]);
    let (text, body_truncated) =
        read_bounded_git_output(command, MAX_COMMIT_METADATA, "commit metadata unavailable")
            .await?;
    let fields = text.splitn(7, '\0').collect::<Vec<_>>();
    let [sha, author, email, date, parents, message, tail @ ..] = fields.as_slice() else {
        return Err(ApiError::bad_request("commit metadata incomplete"));
    };
    if tail.is_empty() && !body_truncated {
        return Err(ApiError::bad_request("commit metadata incomplete"));
    }
    Ok(CommitMetadata {
        commit: CommitInfo {
            sha: (*sha).to_owned(),
            short_sha: sha.chars().take(7).collect(),
            author: (*author).to_owned(),
            email: (*email).to_owned(),
            date: (*date).to_owned(),
            message: (*message).to_owned(),
        },
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        body: tail.first().copied().unwrap_or_default().to_owned(),
        body_truncated,
    })
}

async fn empty_tree(git: GitRead<'_>) -> Result<String, ApiError> {
    let output = git
        .command()
        .args(["hash-object", "-t", "tree", "--stdin"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    if !output.status.success() {
        return Err(ApiError::bad_request("empty tree unavailable"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A root commit's diff uses the empty tree. Other comparisons require commit IDs.
pub(super) async fn diff_base(
    git: GitRead<'_>,
    base: &str,
    head: &str,
) -> Result<String, ApiError> {
    if let Some(commit) = resolve_revision(git, &format!("{base}^{{commit}}")).await? {
        return Ok(commit);
    }
    if empty_tree(git).await? == base && read_metadata(git, head).await?.parents.is_empty() {
        return Ok(base.to_owned());
    }
    Err(ApiError::bad_request("Invalid comparison base"))
}

#[utoipa::path(
    get, path = "/api/v1/repos/{repo}/compare/commits", tag = "repos",
    params(("repo" = String, Path), CompareFilesParams),
    responses((status = 200, body = GitPage<CommitInfo>), (status = 400), (status = 404)),
)]
pub async fn compare_commits(
    State(state): State<Arc<AppState>>,
    RoutePath(repo): RoutePath<String>,
    Query(params): Query<CompareFilesParams>,
) -> Result<Json<GitPage<CommitInfo>>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let git = GitRead::Pinned(&path);
    let (base, head) = tokio::try_join!(
        comparison_commit(git, &params.base),
        comparison_commit(git, &params.head)
    )?;
    if base != params.base || head != params.head {
        return Err(ApiError::bad_request(
            "Compare commits requires full commit IDs",
        ));
    }
    Ok(Json(
        read_commit_history(
            git,
            &format!("{base}..{head}"),
            params.limit.unwrap_or(50).clamp(1, super::MAX_REF_LIMIT),
            params.offset.unwrap_or(0),
        )
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn git(directory: &Path, args: &[&str]) -> String {
        let output = tokio::process::Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[tokio::test]
    async fn browser_reads_empty_root_branch_range_and_merge_commits() {
        let fixture = tempfile::tempdir().unwrap();
        let directory = fixture.path();
        git(directory, &["init", "-q", "-b", "main"]).await;
        git(directory, &["config", "user.name", "Forge Test"]).await;
        git(directory, &["config", "user.email", "forge@example.test"]).await;
        let repository = directory.join(".git");
        let empty = read_revision(&repository, "HEAD").await.unwrap();
        assert_eq!(empty.default_branch.as_deref(), Some("main"));
        assert!(empty.commit.is_none());
        assert!(
            read_revision(&repository, "refs/heads/missing")
                .await
                .is_err()
        );

        tokio::fs::write(directory.join("file.txt"), "first\n")
            .await
            .unwrap();
        git(directory, &["add", "."]).await;
        git(
            directory,
            &["commit", "-qm", "Initial", "-m", "Full message"],
        )
        .await;
        let root = git(directory, &["rev-parse", "HEAD"]).await;
        let comparisons = CompareFilesCache::default();
        let detail = read_commit_detail(&repository, &comparisons, &root)
            .await
            .unwrap();
        assert!(detail.metadata.parents.is_empty());
        assert_eq!(detail.metadata.commit.message, "Initial");
        assert_eq!(detail.metadata.body.trim(), "Full message");
        assert_eq!(detail.diff.total, 1);
        assert_eq!(detail.diff.additions, 1);
        assert_eq!(
            diff_base(GitRead::Pinned(&repository), &detail.diff.merge_base, &root)
                .await
                .unwrap(),
            detail.diff.merge_base
        );
        assert!(
            read_commit_detail(&repository, &comparisons, "HEAD")
                .await
                .is_err()
        );

        git(directory, &["checkout", "-qb", "feature/example"]).await;
        tokio::fs::write(directory.join("feature.txt"), "feature\n")
            .await
            .unwrap();
        git(directory, &["add", "."]).await;
        git(directory, &["commit", "-qm", "Feature"]).await;
        let feature = git(directory, &["rev-parse", "HEAD"]).await;
        let revision = read_revision(&repository, "refs/heads/feature/example")
            .await
            .unwrap();
        assert_eq!(revision.commit.unwrap().sha, feature);
        let range = read_commit_history(
            GitRead::Pinned(&repository),
            &format!("{root}..{feature}"),
            1,
            0,
        )
        .await
        .unwrap();
        assert_eq!(range.total, 1);
        assert_eq!(range.items[0].sha, feature);
        assert!(
            diff_base(
                GitRead::Pinned(&repository),
                &detail.diff.merge_base,
                &feature
            )
            .await
            .is_err()
        );

        git(directory, &["checkout", "-q", "main"]).await;
        git(
            directory,
            &[
                "merge",
                "--no-ff",
                "-qm",
                "Merge feature",
                "feature/example",
            ],
        )
        .await;
        let merge = git(directory, &["rev-parse", "HEAD"]).await;
        let detail = read_commit_detail(&repository, &comparisons, &merge)
            .await
            .unwrap();
        assert_eq!(detail.metadata.parents, vec![root.clone(), feature]);
        assert_eq!(detail.diff.merge_base, root);
        assert_eq!(detail.diff.total, 1);
        assert!(detail.diff.patch.contains("feature.txt"));
    }
}
