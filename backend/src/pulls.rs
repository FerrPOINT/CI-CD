use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
};

use axum::{
    Extension, Json,
    extract::{Path as AxumPath, Query, State},
};
use serde::{Deserialize, Serialize};
use sqlx::{Arguments, FromRow, PgPool, postgres::PgArguments};
use time::OffsetDateTime;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::api::{ApiError, AppState};
use crate::platform::{ResourcePage, read_resource_page, resource_arguments};
pub use crate::space_admission::RepositoryWrite;
use crate::space_admission::require_write;

pub(crate) mod browser;

// ─── refs & commits ───

#[derive(Serialize, utoipa::ToSchema)]
pub struct RefInfo {
    pub name: String,
    pub kind: String,
    pub sha: String,
    pub target: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TreeEntry {
    pub path: String,
    pub name: String,
    pub kind: String, // "blob" | "tree"
    pub size: Option<i64>,
    pub sha: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct BlobContent {
    pub path: String,
    pub sha: String,
    pub size: i64,
    pub content: String,
    pub binary: bool,
    pub truncated: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TagInfo {
    pub name: String,
    pub sha: String,
    pub message: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub email: String,
    pub message: String,
    pub date: String,
}

const DEFAULT_REF_LIMIT: usize = 100;
const MAX_REF_LIMIT: usize = 200;

#[derive(Clone, Copy)]
struct GitListPage<'a> {
    limit: usize,
    offset: usize,
    search: Option<&'a str>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct GitPage<T> {
    pub items: Vec<T>,
    pub total: usize,
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct RefsQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    search: Option<String>,
    kind: Option<String>,
}

impl RefsQuery {
    fn page(&self) -> Result<(GitListPage<'_>, Option<&str>), ApiError> {
        let search = normalized_search(self.search.as_deref());
        let kind = normalized_search(self.kind.as_deref());
        if kind.is_some_and(|value| !matches!(value, "branch" | "tag" | "other")) {
            return Err(ApiError::bad_request(
                "ref kind must be branch, tag, or other",
            ));
        }
        Ok((
            GitListPage {
                limit: self
                    .limit
                    .unwrap_or(DEFAULT_REF_LIMIT)
                    .clamp(1, MAX_REF_LIMIT),
                offset: self.offset.unwrap_or(0),
                search,
            },
            kind,
        ))
    }
}

fn normalized_search(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

#[utoipa::path(
    get,
    path = "/api/v1/repos/{repo}/refs",
    tag = "repos",
    params(("repo" = String, Path, description = "Repository name"), ("limit" = Option<usize>, Query), ("offset" = Option<usize>, Query), ("search" = Option<String>, Query), ("kind" = Option<String>, Query)),
    responses((status = 200, body = GitPage<RefInfo>), (status = 400), (status = 404)),
)]
pub async fn list_refs(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<RefsQuery>,
) -> Result<Json<GitPage<RefInfo>>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let (page, kind) = params.page()?;
    Ok(Json(read_refs_page(&path, page, kind).await?))
}

async fn read_refs_page(
    path: &std::path::Path,
    page: GitListPage<'_>,
    kind: Option<&str>,
) -> Result<GitPage<RefInfo>, ApiError> {
    let pattern = match kind {
        Some("branch") => Some("refs/heads"),
        Some("tag") => Some("refs/tags"),
        _ => None,
    };
    let mut arguments = vec![
        "--sort=refname",
        "--format=%(refname) %(objectname) %(contents:subject)",
    ];
    if let Some(pattern) = pattern {
        arguments.push(pattern);
    }
    stream_for_each_ref(path, &arguments, page, |line| {
        let entry = parse_ref_line(line)?;
        if kind.is_some_and(|expected| entry.kind != expected) {
            return None;
        }
        Some((entry.name.clone(), entry))
    })
    .await
}

fn parse_ref_line(line: &str) -> Option<RefInfo> {
    let mut parts = line.splitn(3, ' ');
    let raw_ref = parts.next()?;
    let sha = parts.next()?;
    let target = parts.next().unwrap_or("");
    let (name, kind) = classify_ref(raw_ref);
    Some(RefInfo {
        name: name.to_string(),
        kind: kind.to_string(),
        sha: sha.to_string(),
        target: target.to_string(),
    })
}

async fn stream_for_each_ref<T, F>(
    path: &std::path::Path,
    arguments: &[&str],
    page: GitListPage<'_>,
    mut parse: F,
) -> Result<GitPage<T>, ApiError>
where
    F: FnMut(&str) -> Option<(String, T)>,
{
    let search = page.search.map(str::to_lowercase);
    let mut child = tokio::process::Command::new("git")
        .kill_on_drop(true)
        .arg(format!("--git-dir={}", path.display()))
        .arg("for-each-ref")
        .args(arguments)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        ApiError::internal(sqlx::Error::Io(std::io::Error::other(
            "git for-each-ref stdout is unavailable",
        )))
    })?;
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut total = 0;
    let mut items = Vec::with_capacity(page.limit);

    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
        if read == 0 {
            break;
        }
        let Some((name, item)) = parse(line.trim_end_matches(['\r', '\n'])) else {
            continue;
        };
        if search
            .as_deref()
            .is_some_and(|needle| !name.to_lowercase().contains(needle))
        {
            continue;
        }
        if total >= page.offset && items.len() < page.limit {
            items.push(item);
        }
        total += 1;
    }
    let status = child
        .wait()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !status.success() {
        return Err(ApiError::bad_request("git for-each-ref failed"));
    }
    Ok(GitPage { items, total })
}

fn classify_ref(raw_ref: &str) -> (&str, &str) {
    if let Some(name) = raw_ref.strip_prefix("refs/heads/") {
        (name, "branch")
    } else if let Some(name) = raw_ref.strip_prefix("refs/tags/") {
        (name, "tag")
    } else {
        (raw_ref, "other")
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/repos/{repo}/commits",
    tag = "repos",
    params(CommitParams, ("repo" = String, Path, description = "Repository name")),
    responses((status = 200, body = GitPage<CommitInfo>), (status = 400), (status = 404)),
)]
pub async fn list_commits(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<CommitParams>,
) -> Result<Json<GitPage<CommitInfo>>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let (limit, offset) = params.page();
    let ref_spec = params.branch.unwrap_or_else(|| "HEAD".into());
    Ok(Json(read_commits(&path, &ref_spec, limit, offset).await?))
}

async fn read_commits(
    path: &std::path::Path,
    ref_spec: &str,
    limit: u32,
    offset: u32,
) -> Result<GitPage<CommitInfo>, ApiError> {
    let source = GitRead::Browsing(path);
    let commit = resolve_revision(source, &format!("{ref_spec}^{{commit}}"))
        .await?
        .ok_or_else(|| ApiError::bad_request("commit not found"))?;
    read_commit_history(source, &commit, limit as usize, offset as usize).await
}

async fn read_commit_history(
    source: GitRead<'_>,
    revision: &str,
    limit: usize,
    offset: usize,
) -> Result<GitPage<CommitInfo>, ApiError> {
    let count = source
        .command()
        .args(["rev-list", "--count", revision, "--"])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !count.status.success() {
        return Err(ApiError::bad_request("commit history unavailable"));
    }
    let total = String::from_utf8_lossy(&count.stdout)
        .trim()
        .parse::<usize>()
        .map_err(|e| {
            ApiError::internal(sqlx::Error::Protocol(format!("invalid commit count: {e}")))
        })?;
    let size = total.saturating_sub(offset).min(limit);
    if size == 0 {
        return Ok(GitPage {
            items: Vec::new(),
            total,
        });
    }
    let max_count = format!("--max-count={limit}");
    let skip = format!("--skip={offset}");
    let output = source
        .command()
        .args([
            "log",
            &max_count,
            &skip,
            "--format=%H%n%an%n%ae%n%s%n%ci",
            revision,
            "--",
        ])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !output.status.success() {
        return Err(ApiError::bad_request(
            String::from_utf8_lossy(&output.stderr).to_string(),
        ));
    }
    let mut commits = Vec::with_capacity(size);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let lines: Vec<&str> = stdout.lines().collect();
    for chunk in lines.chunks(5) {
        if chunk.len() < 5 {
            break;
        }
        commits.push(CommitInfo {
            sha: chunk[0].to_string(),
            short_sha: chunk[0][..7.min(chunk[0].len())].to_string(),
            author: chunk[1].to_string(),
            email: chunk[2].to_string(),
            message: chunk[3].to_string(),
            date: chunk[4].to_string(),
        });
    }
    if commits.len() != size {
        return Err(ApiError::internal(sqlx::Error::Protocol(
            "commit history does not match its count".into(),
        )));
    }
    Ok(GitPage {
        items: commits,
        total,
    })
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CommitParams {
    pub branch: Option<String>,
    #[param(default = 50, minimum = 1, maximum = 200)]
    pub limit: Option<u32>,
    #[param(default = 0, minimum = 0)]
    pub offset: Option<u32>,
}

impl CommitParams {
    fn page(&self) -> (u32, u32) {
        (
            self.limit.unwrap_or(50).clamp(1, 200),
            self.offset.unwrap_or(0),
        )
    }
}

// ─── compare (diff) ───

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CompareParams {
    pub from: String,
    pub to: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct DiffResult {
    pub head: String,
    pub merge_base: String,
    pub total: usize,
    pub additions: u64,
    pub deletions: u64,
    pub has_text: bool,
    pub patch: String,
    pub patch_truncated: bool,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CompareFilesParams {
    pub base: String,
    pub head: String,
    #[param(minimum = 1, maximum = 200)]
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Clone, Serialize, utoipa::ToSchema)]
pub struct DiffFile {
    pub path: String,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

const MAX_CACHED_COMPARISONS: usize = 16;
const MAX_CACHED_COMPARISON_BYTES: usize = 32 * 1024 * 1024;

#[derive(PartialEq, Eq)]
struct DiffIdentity {
    repository: PathBuf,
    base: String,
    head: String,
}

struct DiffIndex {
    files: Arc<[DiffFile]>,
    bytes: usize,
}

type DiffEntry = Arc<OnceCell<DiffIndex>>;

#[derive(Default)]
pub(crate) struct CompareFilesCache {
    entries: Mutex<VecDeque<(DiffIdentity, DiffEntry)>>,
}

impl CompareFilesCache {
    async fn read_or_insert(
        &self,
        repository: &Path,
        base: &str,
        head: &str,
        load: impl Future<Output = Result<Vec<DiffFile>, ApiError>> + Send,
    ) -> Result<Arc<[DiffFile]>, ApiError> {
        let key = DiffIdentity {
            repository: repository.to_owned(),
            base: base.to_owned(),
            head: head.to_owned(),
        };
        let slot = {
            let mut entries = self.entries.lock().expect("comparison cache lock");
            let entry = entries
                .iter()
                .position(|(stored, _)| stored == &key)
                .and_then(|index| entries.remove(index))
                .unwrap_or_else(|| (key, Arc::new(OnceCell::new())));
            let slot = entry.1.clone();
            entries.push_back(entry);
            if entries.len() > MAX_CACHED_COMPARISONS {
                entries.pop_front();
            }
            slot
        };
        let index = slot
            .get_or_try_init(|| async {
                let files = load.await?;
                let bytes = std::mem::size_of_val(files.as_slice())
                    + files
                        .iter()
                        .map(|file| file.path.capacity() + file.status.capacity())
                        .sum::<usize>();
                Ok::<_, ApiError>(DiffIndex {
                    files: Arc::from(files),
                    bytes,
                })
            })
            .await?;
        let mut entries = self.entries.lock().expect("comparison cache lock");
        if index.bytes > MAX_CACHED_COMPARISON_BYTES {
            entries.retain(|(_, entry)| !Arc::ptr_eq(entry, &slot));
        } else {
            let mut bytes = entries
                .iter()
                .filter_map(|(_, entry)| entry.get().map(|index| index.bytes))
                .sum::<usize>();
            while bytes > MAX_CACHED_COMPARISON_BYTES {
                let (position, size) = entries
                    .iter()
                    .enumerate()
                    .find_map(|(position, (_, entry))| {
                        entry.get().map(|index| (position, index.bytes))
                    })
                    .expect("positive comparison cache size");
                entries.remove(position);
                bytes -= size;
            }
        }
        Ok(index.files.clone())
    }
}

fn parse_diff_files(numstat: &[u8], name_status: &[u8]) -> Result<Vec<DiffFile>, &'static str> {
    let mut statuses = HashMap::new();
    let mut status_fields = name_status
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    while let Some(status) = status_fields.next() {
        let path = status_fields
            .next()
            .ok_or("missing path in git name-status")?;
        statuses.insert(path, status);
    }

    let mut files = Vec::new();
    for record in numstat
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let mut fields = record.splitn(3, |byte| *byte == b'\t');
        let additions = fields.next().ok_or("missing additions in git numstat")?;
        let deletions = fields.next().ok_or("missing deletions in git numstat")?;
        let path = fields.next().ok_or("missing path in git numstat")?;
        let status = statuses.remove(path).ok_or("unmatched path in git diff")?;
        let status = match status.first() {
            Some(b'A') => "added",
            Some(b'D') => "deleted",
            Some(b'M' | b'T') => "modified",
            _ => return Err("unknown git diff status"),
        };
        let binary = additions == b"-" && deletions == b"-";
        if !binary && (additions == b"-" || deletions == b"-") {
            return Err("incomplete binary git numstat");
        }
        let parse_count = |value: &[u8]| -> Result<u32, &'static str> {
            std::str::from_utf8(value)
                .map_err(|_| "invalid git numstat count")?
                .parse()
                .map_err(|_| "invalid git numstat count")
        };
        files.push(DiffFile {
            path: String::from_utf8_lossy(path).into_owned(),
            status: status.to_string(),
            additions: if binary { 0 } else { parse_count(additions)? },
            deletions: if binary { 0 } else { parse_count(deletions)? },
            binary,
        });
    }
    if !statuses.is_empty() {
        return Err("unmatched status in git diff");
    }
    Ok(files)
}

const MAX_PATCH_LEN: usize = 512 * 1024;

async fn read_patch(
    path: &std::path::Path,
    merge_base: &str,
    to: &str,
) -> Result<(String, bool), ApiError> {
    let mut command = GitRead::Pinned(path).command();
    command.args([
        "diff",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        merge_base,
        to,
        "--",
    ]);
    read_bounded_git_output(command, MAX_PATCH_LEN, "git diff --patch failed").await
}

async fn read_bounded_git_output(
    mut command: tokio::process::Command,
    limit: usize,
    failure: &'static str,
) -> Result<(String, bool), ApiError> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        ApiError::internal(sqlx::Error::Io(std::io::Error::other(
            "git stdout is unavailable",
        )))
    })?;
    let mut bytes = Vec::with_capacity(limit + 1);
    let mut bounded = stdout.take((limit + 1) as u64);
    bounded
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    let truncated = bytes.len() > limit;
    if truncated {
        bytes.truncate(limit);
        let _ = child.start_kill();
    }
    let status = child
        .wait()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !truncated && !status.success() {
        return Err(ApiError::bad_request(failure));
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

#[utoipa::path(
    get,
    path = "/api/v1/repos/{repo}/compare",
    tag = "repos",
    params(CompareParams, ("repo" = String, Path, description = "Repository name")),
    responses((status = 200, body = DiffResult), (status = 400), (status = 404)),
)]
pub(crate) async fn compare_refs(
    State(state): State<Arc<AppState>>,
    Extension(comparisons): Extension<Arc<CompareFilesCache>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<CompareParams>,
) -> Result<Json<DiffResult>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let git = GitRead::Pinned(&path);
    let from = comparison_commit(git, &params.from).await?;
    let head = comparison_commit(git, &params.to).await?;
    let output = git
        .command()
        .args(["merge-base", &from, &head])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !output.status.success() {
        return Err(ApiError::bad_request("References have no common ancestor"));
    }
    let merge_base = String::from_utf8_lossy(&output.stdout).trim().to_owned();

    Ok(Json(
        read_diff_result(&path, &comparisons, merge_base, head).await?,
    ))
}

async fn read_diff_result(
    path: &Path,
    comparisons: &CompareFilesCache,
    merge_base: String,
    head: String,
) -> Result<DiffResult, ApiError> {
    let (files, (patch, patch_truncated)) = tokio::try_join!(
        comparisons.read_or_insert(path, &merge_base, &head, async {
            read_diff_files(GitRead::Pinned(path), &merge_base, &head).await
        }),
        read_patch(path, &merge_base, &head),
    )?;
    Ok(DiffResult {
        head,
        merge_base,
        total: files.len(),
        additions: files.iter().map(|file| u64::from(file.additions)).sum(),
        deletions: files.iter().map(|file| u64::from(file.deletions)).sum(),
        has_text: files.iter().any(|file| !file.binary),
        patch,
        patch_truncated,
    })
}

async fn comparison_commit(git: GitRead<'_>, revision: &str) -> Result<String, ApiError> {
    resolve_revision(git, &format!("{revision}^{{commit}}"))
        .await?
        .ok_or_else(|| ApiError::bad_request("Invalid comparison reference"))
}

async fn read_diff_files(
    git: GitRead<'_>,
    base: &str,
    head: &str,
) -> Result<Vec<DiffFile>, ApiError> {
    let read = |format| async move {
        git.command()
            .args([
                "diff",
                format,
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "-z",
                base,
                head,
                "--",
            ])
            .output()
            .await
            .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))
    };
    let (stat, statuses) = tokio::try_join!(read("--numstat"), read("--name-status"))?;
    if !stat.status.success() || !statuses.status.success() {
        return Err(ApiError::bad_request("Could not list changed files"));
    }
    parse_diff_files(&stat.stdout, &statuses.stdout).map_err(|message| {
        ApiError::internal(sqlx::Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            message,
        )))
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/repos/{repo}/compare/files",
    tag = "repos",
    params(CompareFilesParams, ("repo" = String, Path, description = "Repository name")),
    responses((status = 200, body = GitPage<DiffFile>), (status = 400), (status = 404)),
)]
pub(crate) async fn compare_files(
    State(state): State<Arc<AppState>>,
    Extension(comparisons): Extension<Arc<CompareFilesCache>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<CompareFilesParams>,
) -> Result<Json<GitPage<DiffFile>>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let git = GitRead::Pinned(&path);
    let head = comparison_commit(git, &params.head).await?;
    let base = browser::diff_base(git, &params.base, &head).await?;
    if base != params.base || head != params.head {
        return Err(ApiError::bad_request(
            "Compare files requires full commit IDs",
        ));
    }
    let limit = params.limit.unwrap_or(50).clamp(1, MAX_REF_LIMIT);
    let files = comparisons
        .read_or_insert(&path, &base, &head, read_diff_files(git, &base, &head))
        .await?;
    let total = files.len();
    let items = files
        .iter()
        .skip(params.offset.unwrap_or(0))
        .take(limit)
        .cloned()
        .collect();
    Ok(Json(GitPage { items, total }))
}

// ─── pull requests ───

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
pub struct PullRequest {
    pub id: Uuid,
    pub repository_name: String,
    #[sqlx(default)]
    pub repository_id: Option<Uuid>,
    pub number: i32,
    pub title: String,
    pub description: String,
    pub source_branch: String,
    pub target_branch: String,
    pub status: String,
    pub created_by: String,
    #[sqlx(default)]
    pub creator_avatar_subject: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub merged_at: Option<OffsetDateTime>,
    pub merge_commit_sha: Option<String>,
    pub primary_tracker_instance_id: Option<Uuid>,
    pub primary_task_id: Option<Uuid>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct PullRequestPage {
    pub items: Vec<PullRequest>,
    pub total: i64,
    #[schema(minimum = 1, maximum = 100)]
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestStatusFilter {
    Open,
    Closed,
    Merged,
}

impl PullRequestStatusFilter {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Merged => "merged",
        }
    }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PullRequestListParams {
    #[param(default = 20, minimum = 1, maximum = 100)]
    pub limit: Option<u32>,
    #[param(default = 0, minimum = 0)]
    pub offset: Option<u32>,
    #[param(inline)]
    pub status: Option<PullRequestStatusFilter>,
    #[param(max_length = 200)]
    pub search: Option<String>,
}

struct NormalizedPullRequestListParams {
    limit: u32,
    offset: u32,
    status: Option<String>,
    search: Option<String>,
}

impl PullRequestListParams {
    fn normalize(self) -> Result<NormalizedPullRequestListParams, ApiError> {
        let limit = self.limit.unwrap_or(20);
        if !(1..=100).contains(&limit) {
            return Err(ApiError::bad_request("limit must be between 1 and 100"));
        }

        let status = self.status.map(|value| value.as_str().to_string());

        let search = self
            .search
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if search
            .as_deref()
            .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(ApiError::bad_request(
                "search must not exceed 200 characters",
            ));
        }

        Ok(NormalizedPullRequestListParams {
            limit,
            offset: self.offset.unwrap_or(0),
            status,
            search,
        })
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CreatePullRequest {
    pub primary_task: pdlc_shared::resource_context::TaskRef,
    pub repository_name: String,
    pub title: String,
    pub description: Option<String>,
    pub source_branch: String,
    pub target_branch: String,
    /// Optional author label; overridden by the authenticated identity.
    #[serde(default)]
    pub author: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/repos/{repo}/pulls",
    tag = "pulls",
    params(PullRequestListParams, ("repo" = String, Path, description = "Repository name")),
    responses((status = 200, body = ResourcePage<PullRequest>), (status = 400), (status = 404)),
)]
pub(crate) async fn list_pull_requests(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<PullRequestListParams>,
) -> Result<Json<ResourcePage<PullRequest>>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repo = crate::repository_catalog::resolve_hosted(pool, &repo)
        .await?
        .storage;
    page_for_repository(pool, &repo, params).await
}

pub(crate) async fn page_for_repository(
    pool: &PgPool,
    repo: &str,
    params: PullRequestListParams,
) -> Result<Json<ResourcePage<PullRequest>>, ApiError> {
    let params = params.normalize()?;
    let filter = "FROM pull_requests \
         WHERE repository_name = $1 \
           AND ($2::text IS NULL OR status = $2) \
           AND ($3::text IS NULL OR POSITION(LOWER($3::text) IN LOWER(CONCAT_WS(' ', number::text, title, source_branch, target_branch, created_by))) > 0)";
    read_resource_page(
        pool,
        filter,
        &format!("SELECT id, repository_id, repository_name, number, title, description, source_branch, target_branch, status, created_by, created_at, updated_at, merged_at, merge_commit_sha, primary_tracker_instance_id, primary_task_id,
               (SELECT avatar.subject FROM forge_identity_alias('username', created_by) avatar
                JOIN identity_legacy_issuer issuer ON issuer.issuer=avatar.issuer
                WHERE NOT avatar.unresolved) AS creator_avatar_subject {filter} ORDER BY number DESC"),
        resource_arguments!(repo, params.status.as_deref(), params.search.as_deref()),
        i64::from(params.limit),
        i64::from(params.offset),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/api/v1/repos/{repo}/pulls/{number}",
    tag = "pulls",
    params(
        ("repo" = String, Path, description = "Repository name"),
        ("number" = i32, Path, description = "Pull request number"),
    ),
    responses((status = 200, body = PullRequest), (status = 404)),
)]
pub async fn get_pull_request(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath((repo, number)): AxumPath<(String, i32)>,
) -> Result<Json<PullRequest>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repo = crate::repository_catalog::resolve_hosted(pool, &repo)
        .await?
        .storage;
    Ok(Json(get_for_repository(pool, &repo, number).await?))
}

pub(crate) async fn get_for_repository(
    pool: &PgPool,
    repo: &str,
    number: i32,
) -> Result<PullRequest, ApiError> {
    let pr = sqlx::query_as::<_, PullRequest>(
        "SELECT id, repository_id, repository_name, number, title, description, source_branch, target_branch, status, created_by, created_at, updated_at, merged_at, merge_commit_sha, primary_tracker_instance_id, primary_task_id,
                (SELECT avatar.subject FROM forge_identity_alias('username', created_by) avatar
                 JOIN identity_legacy_issuer issuer ON issuer.issuer=avatar.issuer
                 WHERE NOT avatar.unresolved) AS creator_avatar_subject \
         FROM pull_requests WHERE repository_name = $1 AND number = $2",
    )
    .bind(repo)
    .bind(number)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;
    Ok(pr)
}

#[utoipa::path(
    post,
    path = "/api/v1/repos/{repo}/pulls",
    tag = "pulls",
    request_body = CreatePullRequest,
    params(("repo" = String, Path, description = "Repository name")),
    responses((status = 200, body = PullRequest), (status = 400)),
)]
pub(crate) async fn create_pull_request(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    claims: Option<axum::Extension<cicd_app::auth::AccessClaims>>,
    permit: Option<axum::Extension<RepositoryWrite>>,
    identity: Option<axum::Extension<crate::request_identity::VerifiedRequestIdentity>>,
    Json(mut input): Json<CreatePullRequest>,
) -> Result<Json<PullRequest>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let repository = crate::repository_catalog::resolve_hosted(pool, &repo)
        .await?
        .storage;
    let requested = crate::repository_catalog::resolve_hosted(pool, &input.repository_name)
        .await?
        .storage;
    if repository != requested {
        return Err(ApiError::bad_request("repository_identity_mismatch"));
    }
    input.repository_name = repository;
    create_in_repository(
        state,
        claims.map(|v| v.0),
        permit.map(|v| v.0),
        identity.map(|v| v.0),
        input,
    )
    .await
}

pub(crate) async fn create_in_repository(
    state: std::sync::Arc<AppState>,
    claims: Option<cicd_app::auth::AccessClaims>,
    permit: Option<RepositoryWrite>,
    identity: Option<crate::request_identity::VerifiedRequestIdentity>,
    mut input: CreatePullRequest,
) -> Result<Json<PullRequest>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let _namespace_lease =
        crate::repository_catalog::write_lease(&state, &input.repository_name).await?;
    let native = identity
        .as_ref()
        .filter(|i| crate::development_workspaces::machine::principal(i));
    if claims.as_ref().is_some_and(|c| c.role == "service_account") && native.is_none() {
        return Err(ApiError::forbidden());
    }
    let write = if native.is_some() {
        None
    } else {
        RepositoryWrite::for_repository(pool, &input.repository_name, permit).await?
    };
    let mut transaction = pool.begin().await.map_err(ApiError::internal)?;
    let native_clock = if let Some(identity) = native {
        Some(
            crate::development_workspaces::machine::lock_repository(
                &mut transaction,
                &input.repository_name,
                identity,
                true,
            )
            .await?,
        )
    } else {
        None
    };
    let confirmed_author = match write.as_ref() {
        Some(permit) => Some(permit.lock(&mut transaction).await?),
        None => None,
    };
    if input.title.trim().is_empty()
        || input.source_branch.trim().is_empty()
        || input.target_branch.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "title, source_branch and target_branch are required",
        ));
    }
    let (source_name, source_reference) = branch_reference(&input.source_branch).await?;
    let (target_name, target_reference) = branch_reference(&input.target_branch).await?;
    if source_reference == target_reference {
        return Err(ApiError::bad_request(
            "source and target branches must differ",
        ));
    }
    input.source_branch = source_name;
    input.target_branch = target_name;
    let actor = claims.as_ref().ok_or_else(ApiError::forbidden)?.sub;
    let (repository_id, namespace, task_key) =
        crate::task_links::verify_primary_task(pool, &input.repository_name, &input.primary_task)
            .await?;
    if native.is_some() {
        crate::development_workspaces::tracker::require_task_repository(&namespace, &input.primary_task, repository_id).await?;
    }
    let source_sha = crate::pull_comments::resolve_commit(
        &state
            .git
            .root
            .join(format!("{}.git", input.repository_name)),
        &source_reference,
    )
    .await?;
    require_write(write.as_ref())?;
    let next_number: i32 = sqlx::query_scalar(
        "SELECT allocate_repository_pr_number(id) FROM repository_catalog WHERE storage_name=$1",
    )
    .bind(&input.repository_name)
    .fetch_one(&mut *transaction)
    .await
    .map_err(ApiError::internal)?;
    require_write(write.as_ref())?;
    let author = match (confirmed_author, claims.as_ref()) {
        (Some(username), _) => username,
        (None, Some(claims)) if claims.service_account_name.is_some() => {
            claims.service_account_name.clone().unwrap_or_default()
        }
        (None, Some(claims)) => {
            sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = $1")
                .bind(claims.sub)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(ApiError::internal)?
                .unwrap_or_default()
        }
        (None, None) => input.author.clone().unwrap_or_default(),
    };
    let pr = sqlx::query_as::<_, PullRequest>(
        "INSERT INTO pull_requests (id, repository_name, number, title, description, source_branch, target_branch, status, created_by,primary_tracker_instance_id,primary_task_id) VALUES ($1, $2, $3, $4, $5, $6, $7, 'open', $8,$9,$10) RETURNING id,repository_name,repository_id,number,title,description,source_branch,target_branch,status,created_by,created_at,updated_at,merged_at,merge_commit_sha,primary_tracker_instance_id,primary_task_id",
    )
    .bind(Uuid::new_v4())
    .bind(&input.repository_name)
    .bind(next_number)
    .bind(input.title.trim())
    .bind(input.description.unwrap_or_default())
    .bind(input.source_branch.trim())
    .bind(input.target_branch.trim())
    .bind(&author)
    .bind(input.primary_task.tracker_instance_id)
    .bind(input.primary_task.task_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(ApiError::internal)?;
    crate::task_links::insert_link(
        &mut transaction,
        pr.id,
        repository_id,
        &namespace,
        &input.primary_task,
        &task_key,
        &source_sha,
        actor,
    )
    .await?;
    require_write(write.as_ref())?;
    if let Some(clock) = native_clock {
        clock.require()?;
    }
    transaction.commit().await.map_err(ApiError::internal)?;
    Ok(Json(pr))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PrAction {
    pub action: String, // "merge" | "close" | "reopen"
}

#[utoipa::path(
    post,
    path = "/api/v1/repos/{repo}/pulls/{number}/action",
    tag = "pulls",
    request_body = PrAction,
    params(
        ("repo" = String, Path, description = "Repository name"),
        ("number" = i32, Path, description = "Pull request number"),
    ),
    responses((status = 200, body = PullRequest), (status = 400), (status = 404), (status = 409)),
)]
pub async fn pr_action(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath((repo, number)): AxumPath<(String, i32)>,
    extensions: axum::http::Extensions,
    Json(input): Json<PrAction>,
) -> Result<Json<PullRequest>, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let storage = crate::repository_catalog::resolve_hosted(pool, &repo)
        .await?
        .storage;
    act_in_repository(state, storage, number, extensions, input).await
}

pub(crate) async fn act_in_repository(
    state: std::sync::Arc<AppState>,
    repo: String,
    number: i32,
    extensions: axum::http::Extensions,
    input: PrAction,
) -> Result<Json<PullRequest>, ApiError> {
    use crate::development_workspaces::machine;
    let permit = extensions.get::<RepositoryWrite>().cloned();
    let authority = extensions.get::<pdlc_auth_core::http_authority::RequestAuthority>();
    let claims = extensions.get::<cicd_app::auth::AccessClaims>();
    let native = extensions
        .get::<crate::request_identity::VerifiedRequestIdentity>()
        .filter(|identity| machine::principal(identity))
        .cloned();
    if (native.is_some() && input.action != "merge")
        || (claims.is_some_and(|claims| claims.role == "service_account") && native.is_none())
    {
        return Err(ApiError::forbidden());
    }
    let application_clock = match (authority, claims) {
        (Some(authority), Some(claims)) => {
            crate::git_host::GitDeadline::request(authority, claims.exp)?
        }
        _ => None,
    };
    if crate::central_auth::application_policy_required()?
        && claims.is_none_or(|claims| claims.role != "service_account")
        && application_clock.is_none()
    {
        return Err(ApiError::forbidden());
    }
    if let Some(authority) = authority.filter(|_| input.action == "merge") {
        authority.retain_native_owner();
    }
    // An accepted native merge keeps its admission and row lock if the HTTP caller disconnects.
    let effect = crate::quiescence::enter(input.action == "merge")
        .map_err(|_| ApiError::service_unavailable("Forge draining"))?;
    let origin = crate::pipeline_authority::current()?;
    tokio::spawn(crate::pipeline_authority::with_origin(origin, async move {
        let _effect = effect;
        pr_action_owned(
            state,
            repo,
            number,
            permit,
            application_clock,
            native,
            input,
        )
        .await
    }))
    .await
    .map_err(|_| {
        ApiError::service_unavailable(
            "Результат операции PR не подтверждён; перечитайте состояние перед повтором",
        )
    })?
}

async fn pr_action_owned(
    state: std::sync::Arc<AppState>,
    repo: String,
    number: i32,
    permit: Option<RepositoryWrite>,
    application_clock: Option<crate::git_host::GitDeadline>,
    native: Option<crate::request_identity::VerifiedRequestIdentity>,
    input: PrAction,
) -> Result<Json<PullRequest>, ApiError> {
    use crate::development_workspaces::machine;
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let _namespace_lease = crate::repository_catalog::write_lease(&state, &repo).await?;
    let name = crate::git_host::validate_repo_name(&repo).map_err(ApiError::bad_request)?;
    let path = state.git.root.join(format!("{name}.git"));
    let write = if native.is_some() {
        None
    } else {
        RepositoryWrite::for_repository(pool, &repo, permit).await?
    };
    // Merge owns the repository before taking SQL locks, including across the intent commit.
    let mutation_guard = if input.action == "merge" {
        let repository_id: Uuid =
            sqlx::query_scalar("SELECT id FROM repository_catalog WHERE storage_name=$1")
                .bind(&repo)
                .fetch_one(pool)
                .await
                .map_err(ApiError::internal)?;
        Some(
            cicd_infra::sync_git::MutationGuard::acquire(&state.git.root, repository_id)
                .await
                .map_err(crate::api::ApiError::from)?,
        )
    } else {
        None
    };
    let mut transaction = pool.begin().await.map_err(ApiError::internal)?;
    if let Some(clock) = application_clock {
        clock.bind_commit_clock(&mut transaction).await?;
    }
    if let Some(permit) = write.as_ref() {
        permit.lock(&mut transaction).await?;
    }
    let pr = sqlx::query_as::<_, PullRequest>(
        "SELECT id, repository_id, repository_name, number, title, description, source_branch, target_branch, status, created_by, created_at, updated_at, merged_at, merge_commit_sha, primary_tracker_instance_id, primary_task_id FROM pull_requests WHERE repository_name = $1 AND number = $2 FOR UPDATE",
    )
    .bind(&repo)
    .bind(number)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(ApiError::internal)?
    .ok_or_else(ApiError::not_found)?;

    let machine_session = if let Some(identity) = &native {
        Some(machine::lock_merge_session(&mut transaction, &pr, identity, &path).await?)
    } else {
        None
    };
    if machine_session.is_none() {
        require_write(write.as_ref())?;
    }
    if let Some(attempt) = cicd_infra::pull_merge::active(&mut transaction, pr.id)
        .await
        .map_err(ApiError::internal)?
    {
        if input.action == "merge" {
            if let Some(session) = machine_session.as_ref() {
                if session.tested_head(&pr).await? != attempt.source_oid {
                    return Err(merge_unconfirmed());
                }
            }
            let result = recover_merge(
                &state,
                &repo,
                &path,
                transaction,
                pr,
                attempt,
                write.as_ref(),
            )
            .await;
            drop(mutation_guard);
            return result;
        }
        if attempt.state == "prepared" {
            return Err(ApiError::conflict(
                "Сначала подтвердите результат незавершённого merge",
            ));
        }
    }
    match input.action.as_str() {
        "merge" => {
            let owner = crate::pipeline_authority::require_creation(machine_session.is_some())?
                .map(|origin| origin.subject());
            let mutation_guard = mutation_guard.as_ref().ok_or_else(ApiError::forbidden)?;
            let repository_id = pr.repository_id.ok_or_else(merge_unconfirmed)?;
            if pr.status != "open" {
                return Err(ApiError::conflict("pull request is not open"));
            }
            let target = branch_snapshot(&path, &pr.target_branch).await?;
            let source = branch_snapshot(&path, &pr.source_branch).await?;
            let application_clock = match (application_clock, machine_session.as_ref()) {
                (Some(clock), Some(session)) => Some(clock.intersect(session.clock)),
                (None, Some(session)) => Some(session.clock),
                (clock, None) => clock,
            };
            if target.reference == source.reference {
                return Err(ApiError::bad_request(
                    "Исходная и целевая ветки должны различаться",
                ));
            }
            // P0-4 merge gate: when the target branch is protected, require a
            // success pipeline on the PR source branch head (GitLab parity).
            let protected: Option<bool> = sqlx::query_scalar(
                "SELECT COALESCE(BOOL_OR($2 = ANY(p.protected_branches)), FALSE) FROM projects p \
                 WHERE p.repository_id=$1",
            )
            .bind(pr.repository_id)
            .bind(&target.name)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(ApiError::internal)?;
            if protected == Some(true) {
                let green: Option<Uuid> = sqlx::query_scalar(
                    "SELECT pl.id FROM pipelines pl \
                     JOIN projects pr2 ON pr2.id = pl.project_id \
                     WHERE pr2.repository_id=$1 AND pl.git_ref = $2 \
                       AND pl.commit_sha = $3 AND pl.status = 'success' \
                     ORDER BY pl.created_at DESC LIMIT 1",
                )
                .bind(pr.repository_id)
                .bind(&source.name)
                .bind(&source.oid)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(ApiError::internal)?;
                if green.is_none() {
                    return Err(ApiError::conflict(
                        "target branch is protected: a successful pipeline for the PR head commit is required before merge",
                    ));
                }
            }
            // Use git merge-tree for bare repos (no worktree needed)
            let merge_output = crate::git_host::native_output(
                &state,
                &path,
                &["merge-tree", "--write-tree", "-z", &target.oid, &source.oid],
                axum::body::Bytes::new(),
                write.as_ref().map(RepositoryWrite::proof),
                application_clock,
                mutation_guard,
                None,
            )
            .await?;
            if !merge_output.status.success() {
                return Err(ApiError::conflict(
                    String::from_utf8_lossy(&merge_output.stderr).to_string(),
                ));
            }
            let tree_sha = String::from_utf8_lossy(&merge_output.stdout)
                .split('\0')
                .next()
                .unwrap_or("")
                .to_string();
            if machine_session.is_some() {
                let source_tree = crate::git_host::native_output(
                    &state,
                    &path,
                    &["rev-parse", &format!("{}^{{tree}}", source.oid)],
                    axum::body::Bytes::new(),
                    write.as_ref().map(RepositoryWrite::proof),
                    application_clock,
                    mutation_guard,
                    None,
                )
                .await?;
                if !source_tree.status.success()
                    || String::from_utf8_lossy(&source_tree.stdout).trim() != tree_sha
                {
                    return Err(ApiError::conflict(
                        "Результат merge отличается от проверенного дерева кандидата",
                    ));
                }
            }
            // Create merge commit
            let message = format!("Merge PR #{}: {}", pr.number, pr.title);
            let commit_output = crate::git_host::native_output(
                &state,
                &path,
                &[
                    "-c",
                    "user.name=Forge CI/CD",
                    "-c",
                    "user.email=forge@localhost",
                    "commit-tree",
                    &tree_sha,
                    "-p",
                    &target.oid,
                    "-p",
                    &source.oid,
                    "-m",
                    &message,
                ],
                axum::body::Bytes::new(),
                write.as_ref().map(RepositoryWrite::proof),
                application_clock,
                mutation_guard,
                None,
            )
            .await?;
            if !commit_output.status.success() {
                return Err(ApiError::bad_request(
                    String::from_utf8_lossy(&commit_output.stderr).to_string(),
                ));
            }
            let merge_sha = String::from_utf8_lossy(&commit_output.stdout)
                .trim()
                .to_string();
            require_write(write.as_ref())?;
            let attempt = cicd_infra::pull_merge::Attempt {
                id: Uuid::new_v4(),
                repository_id,
                source_ref: source.reference.clone(),
                source_oid: source.oid.clone(),
                target_ref: target.reference.clone(),
                target_oid: target.oid.clone(),
                merge_oid: merge_sha.clone(),
                state: "prepared".into(),
            };
            cicd_infra::pull_merge::prepare(&mut transaction, pr.id, &attempt)
                .await
                .map_err(ApiError::internal)?;
            sqlx::query("UPDATE pull_request_merge_attempts SET owner_subject=$2 WHERE id=$1")
                .bind(attempt.id)
                .bind(owner)
                .execute(&mut *transaction)
                .await
                .map_err(ApiError::internal)?;
            // Capture policy before native publication, using its immutable push receipt.
            let key = crate::git_host::git_push_idempotency_key(
                &repo,
                &attempt.target_ref,
                &attempt.merge_oid,
            );
            cicd_infra::delivery_configs::push_decision(
                pool,
                repository_id,
                Some(&key),
                Some(&attempt.target_ref),
            )
            .await
            .map_err(ApiError::internal)?;
            require_write(write.as_ref())?;
            transaction
                .commit()
                .await
                .map_err(|_| merge_unconfirmed())?;

            // Restore role/lifecycle SQL locks using the original fixed proof before any ref effect.
            let admission = async {
                let mut transaction = pool.begin().await.map_err(ApiError::internal)?;
                if let Some(clock) = application_clock {
                    clock.bind_commit_clock(&mut transaction).await?;
                }
                if let Some(permit) = write.as_ref() {
                    permit.lock(&mut transaction).await?;
                }
                let current: String =
                    sqlx::query_scalar("SELECT status FROM pull_requests WHERE id=$1 FOR UPDATE")
                        .bind(pr.id)
                        .fetch_one(&mut *transaction)
                        .await
                        .map_err(ApiError::internal)?;
                if current != "open" {
                    return Err(ApiError::conflict("pull request is not open"));
                }
                if let Some(identity) = &native {
                    let session =
                        machine::lock_merge_session(&mut transaction, &pr, identity, &path).await?;
                    let current_candidate = session.tested_head(&pr).await?;
                    if current_candidate != source.oid {
                        return Err(ApiError::conflict(
                            "Головной коммит PR отличается от проверенного кандидата",
                        ));
                    }
                }
                require_write(write.as_ref())?;
                Ok(transaction)
            }
            .await;
            let transaction = match admission {
                Ok(transaction) => transaction,
                Err(error) => {
                    reject_merge(pool, attempt.id).await?;
                    return Err(error);
                }
            };
            if let Err(error) = publish_merge(
                &path,
                &source,
                &target,
                &merge_sha,
                Some(mutation_guard),
                if write.is_some() || application_clock.is_some() {
                    Some((
                        &*state,
                        write.as_ref().map(RepositoryWrite::proof),
                        application_clock,
                    ))
                } else {
                    None
                },
            )
            .await
            {
                // Only the native owner's definite pre-publication rejection permits a new attempt.
                if error.status == axum::http::StatusCode::CONFLICT {
                    drop(transaction);
                    reject_merge(pool, attempt.id).await?;
                }
                return Err(error);
            }
            let updated =
                complete_merge(pool, &repo, transaction, pr.id, &attempt, write.as_ref()).await?;
            crate::git_host::notify_repository_change(pool, repository_id).await;
            Ok(Json(updated))
        }
        "close" => {
            if pr.status != "open" {
                return Err(ApiError::conflict("pull request is not open"));
            }
            let updated = sqlx::query_as::<_, PullRequest>(
                "UPDATE pull_requests SET status = 'closed', updated_at = now() WHERE id = $1 RETURNING id, repository_id, repository_name, number, title, description, source_branch, target_branch, status, created_by, created_at, updated_at, merged_at, merge_commit_sha, primary_tracker_instance_id, primary_task_id",
            )
            .bind(pr.id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(ApiError::internal)?;
            require_write(write.as_ref())?;
            transaction.commit().await.map_err(ApiError::internal)?;
            Ok(Json(updated))
        }
        "reopen" => {
            if pr.status != "closed" {
                return Err(ApiError::conflict(
                    "only closed pull requests can be reopened",
                ));
            }
            let updated = sqlx::query_as::<_, PullRequest>(
                "UPDATE pull_requests SET status = 'open', updated_at = now() WHERE id = $1 RETURNING id, repository_id, repository_name, number, title, description, source_branch, target_branch, status, created_by, created_at, updated_at, merged_at, merge_commit_sha, primary_tracker_instance_id, primary_task_id",
            )
            .bind(pr.id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(ApiError::internal)?;
            require_write(write.as_ref())?;
            transaction.commit().await.map_err(ApiError::internal)?;
            Ok(Json(updated))
        }
        _ => Err(ApiError::bad_request(
            "action must be merge, close or reopen",
        )),
    }
}

async fn complete_merge(
    pool: &PgPool,
    storage: &str,
    mut transaction: sqlx::Transaction<'_, sqlx::Postgres>,
    pull: Uuid,
    attempt: &cicd_infra::pull_merge::Attempt,
    write: Option<&RepositoryWrite>,
) -> Result<PullRequest, ApiError> {
    let updated = sqlx::query_as::<_, PullRequest>(
        "UPDATE pull_requests SET status='merged',merged_at=now(),updated_at=now(),merge_commit_sha=$2 \
         WHERE id=$1 AND status='open' RETURNING id,repository_id,repository_name,number,title,description,source_branch,target_branch,status,created_by,created_at,updated_at,merged_at,merge_commit_sha,primary_tracker_instance_id,primary_task_id",
    )
    .bind(pull)
    .bind(&attempt.merge_oid)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| merge_unconfirmed())?;
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT owner_subject FROM pull_request_merge_attempts WHERE id=$1")
            .bind(attempt.id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| merge_unconfirmed())?;
    crate::outbox::enqueue_merge_ci(
        &mut transaction,
        pool,
        attempt.repository_id,
        storage,
        pull,
        &attempt.target_ref,
        &attempt.merge_oid,
        Some(attempt.id),
        owner,
    )
    .await?;
    cicd_infra::pull_merge::finish(&mut transaction, attempt.id, true)
        .await
        .map_err(|_| merge_unconfirmed())?;
    require_write(write).map_err(|_| merge_unconfirmed())?;
    transaction
        .commit()
        .await
        .map_err(|_| merge_unconfirmed())?;
    Ok(updated)
}

#[allow(clippy::too_many_arguments)]
async fn recover_merge(
    state: &AppState,
    storage: &str,
    path: &std::path::Path,
    transaction: sqlx::Transaction<'_, sqlx::Postgres>,
    pr: PullRequest,
    attempt: cicd_infra::pull_merge::Attempt,
    write: Option<&RepositoryWrite>,
) -> Result<Json<PullRequest>, ApiError> {
    if pr.repository_id != Some(attempt.repository_id)
        || branch_reference(&pr.source_branch).await?.1 != attempt.source_ref
        || branch_reference(&pr.target_branch).await?.1 != attempt.target_ref
    {
        return Err(merge_unconfirmed());
    }
    require_write(write)?;
    if attempt.state == "confirmed" {
        if pr.status != "merged" || pr.merge_commit_sha.as_deref() != Some(&attempt.merge_oid) {
            return Err(merge_unconfirmed());
        }
        transaction
            .commit()
            .await
            .map_err(|_| merge_unconfirmed())?;
        return Ok(Json(pr));
    }
    if pr.status != "open" {
        return Err(merge_unconfirmed());
    }
    // Exact refs only: ancestry and PR status cannot identify an interrupted publication.
    let source = branch_snapshot(path, &pr.source_branch)
        .await
        .map_err(|_| merge_unconfirmed())?;
    let target = branch_snapshot(path, &pr.target_branch)
        .await
        .map_err(|_| merge_unconfirmed())?;
    require_write(write)?;
    if source.oid != attempt.source_oid {
        return Err(merge_unconfirmed());
    }
    if target.oid == attempt.merge_oid {
        let updated = complete_merge(
            state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
            storage,
            transaction,
            pr.id,
            &attempt,
            write,
        )
        .await?;
        crate::git_host::notify_repository_change(
            state.pool.as_ref().ok_or_else(ApiError::unavailable)?,
            attempt.repository_id,
        )
        .await;
        return Ok(Json(updated));
    }
    Err(merge_unconfirmed())
}

// ─── helpers ───

#[derive(Debug)]
pub(crate) struct BranchSnapshot {
    name: String,
    pub(crate) reference: String,
    pub(crate) oid: String,
}

async fn branch_reference(branch: &str) -> Result<(String, String), ApiError> {
    let branch = branch.trim();
    let name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    if name.is_empty()
        || name == "HEAD"
        || name.starts_with("refs/")
        || name.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request("Требуется имя ветки Git"));
    }
    let reference = format!("refs/heads/{name}");
    let checked = tokio::process::Command::new("git")
        .args(["check-ref-format", &reference])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !checked.status.success() {
        return Err(ApiError::bad_request("Недопустимое имя ветки Git"));
    }
    Ok((name.into(), reference))
}

pub(crate) async fn branch_snapshot(
    path: &std::path::Path,
    branch: &str,
) -> Result<BranchSnapshot, ApiError> {
    let (name, reference) = branch_reference(branch).await?;
    let observed = tokio::process::Command::new("git")
        .kill_on_drop(true)
        .arg("--git-dir")
        .arg(path)
        .args(["show-ref", "--verify", "--hash", &reference])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !observed.status.success() {
        return Err(ApiError::conflict("Ветка недоступна"));
    }
    let oid = String::from_utf8_lossy(&observed.stdout).trim().to_string();
    if !matches!(oid.len(), 40 | 64)
        || !oid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ApiError::service_unavailable(
            "Не удалось определить SHA ветки Git",
        ));
    }
    Ok(BranchSnapshot {
        name,
        reference,
        oid,
    })
}

async fn reject_merge(pool: &sqlx::PgPool, attempt: Uuid) -> Result<(), ApiError> {
    // The repository guard still belongs to the caller. Settling its intent does not require
    // an actor proof that may have expired or been revoked before publication.
    let mut connection = pool.acquire().await.map_err(|_| merge_unconfirmed())?;
    cicd_infra::pull_merge::finish(&mut connection, attempt, false)
        .await
        .map_err(|_| merge_unconfirmed())
}

fn merge_unconfirmed() -> ApiError {
    ApiError::service_unavailable(
        "Публикация merge не подтверждена; перечитайте состояние веток перед повтором",
    )
}

async fn publish_merge(
    path: &std::path::Path,
    source: &BranchSnapshot,
    target: &BranchSnapshot,
    merged: &str,
    guard: Option<&cicd_infra::sync_git::MutationGuard>,
    permit: Option<(
        &AppState,
        Option<&pdlc_auth_core::service_bridge::ConfirmedSpaceRead>,
        Option<crate::git_host::GitDeadline>,
    )>,
) -> Result<(), ApiError> {
    // Git locks/verifies both refs in one transaction; no stale source or target can be published.
    let plan = format!(
        "start\nverify {} {}\nupdate {} {} {}\nprepare\ncommit\n",
        source.reference, source.oid, target.reference, merged, target.oid
    );
    let (written, observed) = if let Some((state, proof, application_clock)) = permit {
        let observed = crate::git_host::native_output(
            state,
            path,
            &["update-ref", "--stdin"],
            axum::body::Bytes::from(plan),
            proof,
            application_clock,
            guard.ok_or_else(ApiError::forbidden)?,
            None,
        )
        .await?;
        (Ok::<(), std::io::Error>(()), observed)
    } else {
        let mut command = tokio::process::Command::new("git");
        command
            .arg("--git-dir")
            .arg(path)
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(guard) = guard {
            guard
                .inherit(&mut command)
                .map_err(crate::api::ApiError::from)?;
        }
        let mut child = command
            .spawn()
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| ApiError::service_unavailable("Ввод Git-транзакции недоступен"))?;
        let written = input.write_all(plan.as_bytes()).await;
        drop(input);
        let observed = child.wait_with_output().await.map_err(|_| {
            ApiError::service_unavailable(
                "Публикация merge не подтверждена; перечитайте состояние веток перед повтором",
            )
        })?;
        (written, observed)
    };
    if written.is_ok() && observed.status.success() && observed.stdout.ends_with(b"commit: ok\n") {
        return Ok(());
    }
    if written.is_ok() && !observed.status.success() && observed.stdout == b"start: ok\n" {
        return Err(ApiError::conflict(
            "Ветки изменились или Git-транзакция не подготовлена; перечитайте состояние перед повтором",
        ));
    }
    Err(ApiError::service_unavailable(
        "Публикация merge не подтверждена; перечитайте состояние веток перед повтором",
    ))
}

async fn resolve_repo_path(state: &AppState, raw: &str) -> Result<PathBuf, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let storage = crate::repository_catalog::resolve_hosted(pool, raw)
        .await?
        .storage;
    let name = crate::git_host::validate_repo_name(&storage).map_err(ApiError::bad_request)?;
    Ok(state.git.root.join(format!("{name}.git")))
}

// ---- Code browsing: tree + blob (P0 git-server parity) ----

#[utoipa::path(get, path = "/api/v1/repos/{repo}/tree", tag = "git", params(("repo" = String, Path), ("ref" = Option<String>, Query), ("path" = Option<String>, Query), ("limit" = Option<usize>, Query), ("offset" = Option<usize>, Query), ("search" = Option<String>, Query)), responses((status = 200, body = GitPage<TreeEntry>), (status = 404, description = "Repository, ref or object not found")))]
pub async fn list_tree(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    axum::extract::Query(params): axum::extract::Query<TreeQuery>,
) -> Result<Json<GitPage<TreeEntry>>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let git_ref = params
        .git_ref
        .as_deref()
        .filter(|r| !r.is_empty())
        .unwrap_or("HEAD");
    let subpath = params.path.as_deref().unwrap_or("");
    Ok(Json(
        read_tree_page(GitRead::Browsing(&path), git_ref, subpath, params.page()).await?,
    ))
}

const DEFAULT_TREE_LIMIT: usize = 100;
const MAX_TREE_LIMIT: usize = 200;

async fn read_tree_page(
    source: GitRead<'_>,
    git_ref: &str,
    subpath: &str,
    page: GitListPage<'_>,
) -> Result<GitPage<TreeEntry>, ApiError> {
    let root = resolve_revision(source, &format!("{git_ref}^{{tree}}"))
        .await?
        .ok_or_else(|| ApiError::not_found_named("tree not found"))?;
    let spec = if subpath.is_empty() {
        root
    } else {
        format!("{root}:{subpath}")
    };
    let search = page.search.map(str::to_lowercase);
    let page = GitListPage {
        search: search.as_deref(),
        ..page
    };
    let mut result = GitPage {
        items: Vec::with_capacity(page.limit),
        total: 0,
    };
    for directories_only in [true, false] {
        collect_tree_entries(source, &spec, subpath, directories_only, page, &mut result).await?;
    }
    Ok(result)
}

#[derive(Clone, Copy)]
pub(crate) enum GitRead<'a> {
    Browsing(&'a std::path::Path),
    Pinned(&'a std::path::Path),
}

impl GitRead<'_> {
    fn command(self) -> tokio::process::Command {
        let path = match self {
            Self::Browsing(path) | Self::Pinned(path) => path,
        };
        let mut command = tokio::process::Command::new("git");
        command.kill_on_drop(true).arg("--git-dir").arg(path);
        if matches!(self, Self::Pinned(_)) {
            command.env("GIT_NO_REPLACE_OBJECTS", "1");
        }
        command
    }
}

async fn resolve_revision(source: GitRead<'_>, spec: &str) -> Result<Option<String>, ApiError> {
    let result = source
        .command()
        .args(["rev-parse", "--verify", "--end-of-options", spec])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    Ok(result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned()))
}

pub(crate) async fn read_committed_tree(
    repository: &std::path::Path,
    commit: &str,
    subpath: &str,
    limit: usize,
    offset: usize,
) -> Result<GitPage<TreeEntry>, ApiError> {
    read_tree_page(
        GitRead::Pinned(repository),
        commit,
        subpath,
        GitListPage {
            limit,
            offset,
            search: None,
        },
    )
    .await
}

async fn collect_tree_entries(
    source: GitRead<'_>,
    spec: &str,
    subpath: &str,
    directories_only: bool,
    page: GitListPage<'_>,
    result: &mut GitPage<TreeEntry>,
) -> Result<(), ApiError> {
    let mut command = source.command();
    command.args(["ls-tree", "-l", "-z"]);
    if directories_only {
        command.arg("-d");
    }
    let mut child = command
        .args(["--", spec])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        ApiError::internal(sqlx::Error::Io(std::io::Error::other(
            "git ls-tree stdout is unavailable",
        )))
    })?;
    let mut reader = BufReader::new(stdout);
    let mut record = Vec::new();

    loop {
        record.clear();
        let read = reader
            .read_until(0, &mut record)
            .await
            .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
        if read == 0 {
            break;
        }
        if record.last() == Some(&0) {
            record.pop();
        }
        let Some(entry) = parse_tree_entry(&record, subpath) else {
            continue;
        };
        if (entry.kind == "tree") != directories_only {
            continue;
        }
        if page
            .search
            .is_some_and(|needle| !entry.name.to_lowercase().contains(needle))
        {
            continue;
        }
        if result.total >= page.offset && result.items.len() < page.limit {
            result.items.push(entry);
        }
        result.total += 1;
    }
    let status = child
        .wait()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !status.success() {
        return Err(ApiError::not_found_named("tree not found"));
    }
    Ok(())
}

fn parse_tree_entry(record: &[u8], subpath: &str) -> Option<TreeEntry> {
    // "<mode> <type> <sha> <size>\t<path>\0"
    let separator = record.iter().position(|byte| *byte == b'\t')?;
    let meta = String::from_utf8_lossy(&record[..separator]);
    let name = String::from_utf8_lossy(&record[separator + 1..]).into_owned();
    let mut parts = meta.split_whitespace();
    let _mode = parts.next()?;
    let kind = parts.next()?;
    let sha = parts.next()?.to_string();
    let size = match parts.next()? {
        "-" => None,
        value => value.parse().ok(),
    };
    Some(TreeEntry {
        path: tree_entry_path(subpath, &name),
        name: name.rsplit('/').next().unwrap_or(&name).to_string(),
        kind: kind.to_string(),
        size,
        sha,
    })
}

fn tree_entry_path(subpath: &str, name: &str) -> String {
    if subpath.is_empty() {
        name.to_string()
    } else {
        format!("{subpath}/{name}")
    }
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct TreeQuery {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    path: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    search: Option<String>,
}

impl TreeQuery {
    fn page(&self) -> GitListPage<'_> {
        GitListPage {
            limit: self
                .limit
                .unwrap_or(DEFAULT_TREE_LIMIT)
                .clamp(1, MAX_TREE_LIMIT),
            offset: self.offset.unwrap_or(0),
            search: normalized_search(self.search.as_deref()),
        }
    }
}

#[utoipa::path(get, path = "/api/v1/repos/{repo}/blob", tag = "git", params(("repo" = String, Path), ("ref" = Option<String>, Query), ("path" = String, Query)), responses((status = 200, body = BlobContent), (status = 404, description = "Repository, ref or object not found")))]
pub async fn get_blob(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    axum::extract::Query(params): axum::extract::Query<BlobQuery>,
) -> Result<Json<BlobContent>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    let git_ref = params
        .git_ref
        .as_deref()
        .filter(|r| !r.is_empty())
        .unwrap_or("HEAD");
    Ok(Json(
        read_blob_content(GitRead::Browsing(&path), git_ref, params.path).await?,
    ))
}

pub(crate) async fn read_blob_content(
    source: GitRead<'_>,
    git_ref: &str,
    file: String,
) -> Result<BlobContent, ApiError> {
    let spec = format!("{git_ref}:{file}");
    let (bytes, size, truncated) = read_blob(source, &spec).await?;
    let binary = bytes.iter().take(8000).any(|b| *b == 0);
    let content = if binary {
        String::new()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    // Resolve blob sha for the response.
    let sha_output = source
        .command()
        .args(["rev-parse", &spec])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    let sha = String::from_utf8_lossy(&sha_output.stdout)
        .trim()
        .to_string();
    Ok(BlobContent {
        path: file,
        sha,
        size,
        content,
        binary,
        truncated,
    })
}

pub(crate) const MAX_BLOB_LEN: usize = 512 * 1024;

async fn read_blob(source: GitRead<'_>, spec: &str) -> Result<(Vec<u8>, i64, bool), ApiError> {
    let size_output = source
        .command()
        .args(["cat-file", "-s", spec])
        .output()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !size_output.status.success() {
        return Err(ApiError::not_found_named("blob not found"));
    }
    let size = String::from_utf8_lossy(&size_output.stdout)
        .trim()
        .parse::<i64>()
        .map_err(|_| ApiError::bad_request("git returned an invalid blob size"))?;
    if size < 0 {
        return Err(ApiError::bad_request("git returned an invalid blob size"));
    }

    let mut child = source
        .command()
        .args(["cat-file", "blob", spec])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        ApiError::internal(sqlx::Error::Io(std::io::Error::other(
            "git cat-file stdout is unavailable",
        )))
    })?;
    let mut bytes = Vec::with_capacity(MAX_BLOB_LEN + 1);
    let mut bounded = stdout.take((MAX_BLOB_LEN + 1) as u64);
    bounded
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    drop(bounded);

    let truncated = size > MAX_BLOB_LEN as i64 || bytes.len() > MAX_BLOB_LEN;
    if bytes.len() > MAX_BLOB_LEN {
        bytes.truncate(MAX_BLOB_LEN);
    }
    if truncated {
        let _ = child.start_kill();
    }
    let status = child
        .wait()
        .await
        .map_err(|e| ApiError::internal(sqlx::Error::Io(e)))?;
    if !truncated && !status.success() {
        return Err(ApiError::not_found_named("blob not found"));
    }
    Ok((bytes, size, truncated))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct BlobQuery {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    path: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct TagsQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    search: Option<String>,
}

impl TagsQuery {
    fn page(&self) -> GitListPage<'_> {
        GitListPage {
            limit: self
                .limit
                .unwrap_or(DEFAULT_REF_LIMIT)
                .clamp(1, MAX_REF_LIMIT),
            offset: self.offset.unwrap_or(0),
            search: normalized_search(self.search.as_deref()),
        }
    }
}

#[utoipa::path(get, path = "/api/v1/repos/{repo}/tags", tag = "git", params(("repo" = String, Path), ("limit" = Option<usize>, Query), ("offset" = Option<usize>, Query), ("search" = Option<String>, Query)), responses((status = 200, body = GitPage<TagInfo>), (status = 404)))]
pub async fn list_tags(
    State(state): State<std::sync::Arc<AppState>>,
    AxumPath(repo): AxumPath<String>,
    Query(params): Query<TagsQuery>,
) -> Result<Json<GitPage<TagInfo>>, ApiError> {
    let path = resolve_repo_path(&state, &repo).await?;
    Ok(Json(read_tags_page(&path, params.page()).await?))
}

async fn read_tags_page(
    path: &std::path::Path,
    page: GitListPage<'_>,
) -> Result<GitPage<TagInfo>, ApiError> {
    stream_for_each_ref(
        path,
        &[
            "--sort=refname",
            "--sort=-creatordate",
            "--format=%(refname:strip=2) %(objectname) %(contents:subject)",
            "refs/tags",
        ],
        page,
        |line| {
            let tag = parse_tag_line(line)?;
            Some((tag.name.clone(), tag))
        },
    )
    .await
}

fn parse_tag_line(line: &str) -> Option<TagInfo> {
    let mut parts = line.splitn(3, ' ');
    let name = parts.next()?.to_string();
    let sha = parts.next()?.to_string();
    let message = parts.next().unwrap_or("").to_string();
    Some(TagInfo { name, sha, message })
}

#[cfg(all(test, unix))]
#[path = "pulls/merge_fencing_tests.rs"]
mod merge_fencing_tests;

#[cfg(test)]
mod tests {
    use super::{
        CommitParams, GitListPage, GitRead, MAX_BLOB_LEN, MAX_PATCH_LEN, MAX_REF_LIMIT,
        MAX_TREE_LIMIT, PullRequestListParams, PullRequestStatusFilter, RefsQuery, TagsQuery,
        TreeQuery, classify_ref, parse_diff_files, parse_tree_entry, read_blob, read_commits,
        read_patch, read_refs_page, read_tags_page, read_tree_page, tree_entry_path,
    };
    use uuid::Uuid;

    #[tokio::test]
    async fn browsing_honors_replacement_objects_while_background_reads_the_pinned_commit() {
        let fixture = tempfile::tempdir().unwrap();
        let directory = fixture.path();
        run_git(directory, &["init", "--quiet"]).await;
        run_git(directory, &["config", "user.name", "Forge Test"]).await;
        run_git(directory, &["config", "user.email", "forge@example.test"]).await;
        tokio::fs::write(directory.join("file.txt"), "original")
            .await
            .unwrap();
        run_git(directory, &["add", "."]).await;
        run_git(directory, &["commit", "-qm", "Original"]).await;
        tokio::fs::write(directory.join("file.txt"), "replacement")
            .await
            .unwrap();
        tokio::fs::write(directory.join("added.txt"), "replacement")
            .await
            .unwrap();
        run_git(directory, &["add", "."]).await;
        run_git(directory, &["commit", "-qm", "Replacement"]).await;
        let git_dir = directory.join(".git");
        let original = read_commits(&git_dir, "HEAD^", 1, 0)
            .await
            .unwrap()
            .items
            .remove(0);
        run_git(directory, &["replace", &original.sha, "HEAD"]).await;

        let browse = GitRead::Browsing(&git_dir);
        let ordinary = read_commits(&git_dir, &original.sha, 1, 0).await.unwrap();
        assert_eq!(ordinary.items[0].message, "Replacement");
        let page = GitListPage {
            limit: 2,
            offset: 0,
            search: None,
        };
        let tree = read_tree_page(browse, &original.sha, "", page)
            .await
            .unwrap();
        assert!(tree.items.iter().any(|entry| entry.name == "added.txt"));
        assert_eq!(tree.total, 2);
        let tree = super::read_committed_tree(&git_dir, &original.sha, "", 2, 0)
            .await
            .unwrap();
        assert_eq!(tree.total, 1);
        assert_eq!(tree.items[0].name, "file.txt");

        for (source, expected) in [
            (browse, "replacement"),
            (GitRead::Pinned(&git_dir), "original"),
        ] {
            let blob = super::read_blob_content(source, &original.sha, "file.txt".into())
                .await
                .unwrap();
            assert_eq!(blob.content, expected);
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_commit_reader_terminates_its_git_child() {
        let repository = tempfile::tempdir().unwrap();
        let mut child = GitRead::Pinned(repository.path())
            .command()
            .args(["hash-object", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let process = format!("/proc/{}", child.id().unwrap());
        let _input = child.stdin.take().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(
            child.try_wait().unwrap().is_none(),
            "git must still be waiting for its input"
        );
        drop(child);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while std::path::Path::new(&process).exists() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("git child must exit while its input is still open");
    }

    #[test]
    fn refs_keep_branch_and_tag_identity() {
        assert_eq!(
            classify_ref("refs/heads/release/v1"),
            ("release/v1", "branch")
        );
        assert_eq!(classify_ref("refs/tags/v1"), ("v1", "tag"));
        assert_eq!(
            classify_ref("refs/notes/review"),
            ("refs/notes/review", "other")
        );
    }

    #[test]
    fn ref_page_parameters_are_optional_bounded_and_validated() {
        let defaults = RefsQuery {
            limit: None,
            offset: None,
            search: Some("  ".to_string()),
            kind: None,
        };
        let (page, kind) = defaults.page().expect("default params");
        assert_eq!(page.limit, 100);
        assert_eq!(page.offset, 0);
        assert_eq!(page.search, None);
        assert_eq!(kind, None);

        let paged = RefsQuery {
            limit: Some(usize::MAX),
            offset: Some(25),
            search: Some("  release  ".to_string()),
            kind: Some("branch".to_string()),
        };
        let (page, kind) = paged.page().expect("valid params");
        assert_eq!(page.limit, MAX_REF_LIMIT);
        assert_eq!(page.offset, 25);
        assert_eq!(page.search, Some("release"));
        assert_eq!(kind, Some("branch"));

        let invalid = RefsQuery {
            limit: None,
            offset: None,
            search: None,
            kind: Some("commit".to_string()),
        };
        assert!(invalid.page().is_err());

        let tags = TagsQuery {
            limit: Some(0),
            offset: None,
            search: None,
        };
        assert_eq!(tags.page().limit, 1);
    }

    #[tokio::test]
    async fn ref_pages_stream_kind_search_and_offset() {
        let directory = std::env::temp_dir().join(format!("forge-many-refs-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&directory)
            .await
            .expect("create repository directory");
        run_git(&directory, &["init", "--quiet", "--initial-branch=primary"]).await;
        run_git(&directory, &["config", "user.name", "Forge Test"]).await;
        run_git(&directory, &["config", "user.email", "forge@example.test"]).await;
        tokio::fs::write(directory.join("README.md"), b"fixture\n")
            .await
            .expect("write repository fixture");
        run_git(&directory, &["add", "."]).await;
        run_git(&directory, &["commit", "--quiet", "-m", "Fixture"]).await;

        for index in 1..=12 {
            run_git(
                &directory,
                &[
                    "update-ref",
                    &format!("refs/heads/feature/ref-{index:04}"),
                    "HEAD",
                ],
            )
            .await;
        }
        for index in 1..=5 {
            run_git(
                &directory,
                &["update-ref", &format!("refs/tags/v1.0.{index:04}"), "HEAD"],
            )
            .await;
        }
        run_git(&directory, &["update-ref", "refs/notes/review", "HEAD"]).await;

        let git_dir = directory.join(".git");
        let branches = read_refs_page(
            &git_dir,
            GitListPage {
                limit: 5,
                offset: 10,
                search: None,
            },
            Some("branch"),
        )
        .await
        .expect("read branch page");
        assert_eq!(
            branches
                .items
                .iter()
                .map(|reference| reference.name.as_str())
                .collect::<Vec<_>>(),
            ["feature/ref-0011", "feature/ref-0012", "primary"]
        );
        assert_eq!(branches.total, 13);
        assert!(
            branches
                .items
                .iter()
                .all(|reference| reference.kind == "branch")
        );

        let matches = read_refs_page(
            &git_dir,
            GitListPage {
                limit: 10,
                offset: 0,
                search: Some("REF-001"),
            },
            Some("branch"),
        )
        .await
        .expect("search branch page");
        assert_eq!(matches.items.len(), 3);
        assert_eq!(matches.total, 3);

        let beyond_search = read_refs_page(
            &git_dir,
            GitListPage {
                limit: 10,
                offset: 3,
                search: Some("REF-001"),
            },
            Some("branch"),
        )
        .await
        .expect("search beyond the last branch");
        assert!(beyond_search.items.is_empty());
        assert_eq!(beyond_search.total, matches.total);

        let other = read_refs_page(
            &git_dir,
            GitListPage {
                limit: 10,
                offset: 0,
                search: None,
            },
            Some("other"),
        )
        .await
        .expect("read other refs");
        assert_eq!(other.total, 1);
        assert_eq!(other.items[0].name, "refs/notes/review");

        run_git(&directory, &["update-ref", "refs/heads/v1.0.0002", "HEAD"]).await;

        let tags = read_tags_page(
            &git_dir,
            GitListPage {
                limit: 3,
                offset: 1,
                search: Some("V1.0"),
            },
        )
        .await
        .expect("read tag page");
        assert_eq!(tags.total, 5);
        assert_eq!(
            tags.items
                .iter()
                .map(|tag| tag.name.as_str())
                .collect::<Vec<_>>(),
            ["v1.0.0002", "v1.0.0003", "v1.0.0004"]
        );

        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[test]
    fn tree_entries_keep_their_full_path() {
        assert_eq!(tree_entry_path("", "src"), "src");
        assert_eq!(
            tree_entry_path("src/pages", "index.tsx"),
            "src/pages/index.tsx"
        );
        let entry = parse_tree_entry(b"100644 blob abc123 12\tline\tbreak\n.txt", "src/pages")
            .expect("parse NUL-safe tree record");
        assert_eq!(entry.name, "line\tbreak\n.txt");
        assert_eq!(entry.path, "src/pages/line\tbreak\n.txt");
    }

    #[test]
    fn tree_page_parameters_are_optional_and_bounded() {
        let defaults = TreeQuery {
            git_ref: None,
            path: None,
            limit: None,
            offset: None,
            search: Some("  ".to_string()),
        };
        let page = defaults.page();
        assert_eq!(page.limit, 100);
        assert_eq!(page.offset, 0);
        assert_eq!(page.search, None);

        let paged = TreeQuery {
            git_ref: None,
            path: None,
            limit: Some(usize::MAX),
            offset: Some(25),
            search: Some("  FILE  ".to_string()),
        };
        let page = paged.page();
        assert_eq!(page.limit, MAX_TREE_LIMIT);
        assert_eq!(page.offset, 25);
        assert_eq!(page.search, Some("FILE"));
    }

    #[tokio::test]
    async fn tree_page_streams_directories_before_files_and_filters_names() {
        let directory = std::env::temp_dir().join(format!("forge-large-tree-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&directory)
            .await
            .expect("create repository directory");
        run_git(&directory, &["init", "--quiet"]).await;
        run_git(&directory, &["config", "user.name", "Forge Test"]).await;
        run_git(&directory, &["config", "user.email", "forge@example.test"]).await;

        for index in 1..=12 {
            let path = directory.join(format!("dir-{index:04}"));
            tokio::fs::create_dir_all(&path)
                .await
                .expect("create tree fixture directory");
            tokio::fs::write(path.join("README.txt"), b"directory\n")
                .await
                .expect("write tree fixture directory file");
        }
        for index in 1..=20 {
            tokio::fs::write(directory.join(format!("file-{index:04}.txt")), b"file\n")
                .await
                .expect("write tree fixture file");
        }
        run_git(&directory, &["add", "."]).await;
        run_git(&directory, &["commit", "--quiet", "-m", "Large tree"]).await;

        let git_dir = directory.join(".git");
        let head = super::resolve_revision(GitRead::Browsing(&git_dir), "HEAD")
            .await
            .unwrap()
            .unwrap();
        run_git(
            &directory,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{head},submodule"),
            ],
        )
        .await;
        run_git(&directory, &["commit", "--quiet", "-m", "Add gitlink"]).await;
        let page = read_tree_page(
            GitRead::Browsing(&git_dir),
            "HEAD",
            "",
            GitListPage {
                limit: 5,
                offset: 10,
                search: None,
            },
        )
        .await
        .expect("read bounded tree page");
        assert_eq!(
            page.items
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            [
                "dir-0011",
                "dir-0012",
                "file-0001.txt",
                "file-0002.txt",
                "file-0003.txt",
            ]
        );
        assert_eq!(page.total, 33);

        let matches = read_tree_page(
            GitRead::Browsing(&git_dir),
            "HEAD",
            "",
            GitListPage {
                limit: 20,
                offset: 0,
                search: Some("FILE-001"),
            },
        )
        .await
        .expect("search bounded tree page");
        assert_eq!(matches.total, 10);
        assert!(
            matches
                .items
                .iter()
                .all(|entry| entry.name.starts_with("file-001"))
        );

        let beyond = read_tree_page(
            GitRead::Browsing(&git_dir),
            "HEAD",
            "dir-0011",
            GitListPage {
                limit: 5,
                offset: 50,
                search: Some("readme"),
            },
        )
        .await
        .expect("read beyond the last entry in the selected folder");
        assert!(beyond.items.is_empty());
        assert_eq!(beyond.total, 1);

        let gitlink = read_tree_page(
            GitRead::Browsing(&git_dir),
            "HEAD",
            "",
            GitListPage {
                limit: 5,
                offset: 0,
                search: Some("submodule"),
            },
        )
        .await
        .expect("count a gitlink exactly once");
        assert_eq!(gitlink.total, 1);
        assert_eq!(gitlink.items[0].kind, "commit");

        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[test]
    fn parses_added_modified_and_deleted_files() {
        let numstat = [
            b"3\t0\tnew.txt\0".as_slice(),
            b"1\t2\tsrc/a\tb.txt\0",
            b"0\t4\told.txt\0",
        ]
        .concat();
        let names = b"A\0new.txt\0M\0src/a\tb.txt\0D\0old.txt\0";
        let files = parse_diff_files(&numstat, names).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, "added");
        assert_eq!(files[0].additions, 3);
        assert_eq!(files[1].path, "src/a\tb.txt");
        assert_eq!(files[1].status, "modified");
        assert_eq!(files[1].deletions, 2);
        assert_eq!(files[2].status, "deleted");
        assert_eq!(files[2].deletions, 4);
    }

    #[test]
    fn retains_binary_files_without_inventing_line_counts() {
        let files = parse_diff_files(b"-\t-\timage.png\0", b"A\0image.png\0").unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].binary);
        assert_eq!(files[0].additions, 0);
        assert_eq!(files[0].deletions, 0);
    }

    #[test]
    fn rejects_mismatched_git_outputs() {
        assert!(parse_diff_files(b"1\t0\tnew.txt\0", b"A\0other.txt\0").is_err());
        assert!(parse_diff_files(b"1\t0\tnew.txt\0", b"A\0new.txt\0D\0old.txt\0").is_err());
    }

    #[tokio::test]
    async fn compare_pages_share_one_diff_for_the_same_repository_and_commit_pair() {
        use super::{CompareFilesCache, DiffFile};
        use std::{
            path::Path,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };

        let cache = CompareFilesCache::default();
        let reads = AtomicUsize::new(0);
        let load = || async {
            reads.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            let directory = "subdirectory/".repeat(9);
            Ok((0..16_000)
                .map(|index| DiffFile {
                    path: format!("{directory}{index:05}.txt"),
                    status: "M".into(),
                    additions: 1,
                    deletions: 0,
                    binary: false,
                })
                .collect())
        };
        let repo = Path::new("first.git");
        let (summary, page) = tokio::join!(
            cache.read_or_insert(repo, "base", "head", load()),
            cache.read_or_insert(repo, "base", "head", load()),
        );
        let next = cache
            .read_or_insert(repo, "base", "head", load())
            .await
            .unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert!(Arc::ptr_eq(&summary.unwrap(), &page.unwrap()));
        assert_eq!(next.len(), 16_000);
        assert!(next[8_000].path.ends_with("08000.txt"));

        cache
            .read_or_insert(repo, "base", "other", load())
            .await
            .unwrap();
        cache
            .read_or_insert(Path::new("second.git"), "base", "head", load())
            .await
            .unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 3);
    }
    async fn run_git(directory: &std::path::Path, args: &[&str]) {
        let status = tokio::process::Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .status()
            .await
            .expect("run git command");
        assert!(status.success(), "git command failed: {args:?}");
    }
    #[tokio::test]
    async fn blob_read_stops_after_the_response_limit() {
        let directory = std::env::temp_dir().join(format!("forge-large-blob-{}", Uuid::new_v4()));

        tokio::fs::create_dir_all(&directory)
            .await
            .expect("create repository directory");

        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.name", "Forge Test"],
            vec!["config", "user.email", "forge@example.test"],
        ] {
            let status = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .await
                .expect("run git setup command");
            assert!(status.success());
        }

        let full_size = MAX_BLOB_LEN + 4096;
        tokio::fs::write(directory.join("large.txt"), vec![b'x'; full_size])
            .await
            .expect("write large fixture");
        for args in [
            vec!["add", "large.txt"],
            vec!["commit", "--quiet", "-m", "Large blob"],
        ] {
            let status = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .await
                .expect("create blob commit");
            assert!(status.success());
        }

        let (bytes, size, truncated) =
            read_blob(GitRead::Browsing(&directory.join(".git")), "HEAD:large.txt")
                .await
                .expect("read bounded blob");
        assert!(truncated);
        assert_eq!(size, full_size as i64);
        assert_eq!(bytes.len(), MAX_BLOB_LEN);

        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[tokio::test]
    async fn compare_patch_stops_after_the_response_limit() {
        let directory = std::env::temp_dir().join(format!("forge-large-patch-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&directory)
            .await
            .expect("create repository directory");

        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.name", "Forge Test"],
            vec!["config", "user.email", "forge@example.test"],
        ] {
            let status = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .await
                .expect("run git setup command");
            assert!(status.success());
        }

        tokio::fs::write(directory.join("large.txt"), "base\n")
            .await
            .expect("write base fixture");
        for args in [
            vec!["add", "large.txt"],
            vec!["commit", "--quiet", "-m", "Base"],
        ] {
            let status = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .await
                .expect("create base commit");
            assert!(status.success());
        }

        tokio::fs::write(
            directory.join("large.txt"),
            vec![b'x'; MAX_PATCH_LEN + 4096],
        )
        .await
        .expect("write large fixture");
        for args in [
            vec!["add", "large.txt"],
            vec!["commit", "--quiet", "-m", "Large change"],
        ] {
            let status = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .await
                .expect("create large commit");
            assert!(status.success());
        }

        let (patch, truncated) = read_patch(&directory.join(".git"), "HEAD~1", "HEAD")
            .await
            .expect("read bounded patch");
        assert!(truncated);
        assert_eq!(patch.len(), MAX_PATCH_LEN);

        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[test]
    fn commit_pages_keep_the_requested_offset_and_bound_the_limit() {
        assert_eq!(
            CommitParams {
                branch: Some("main".to_string()),
                limit: Some(51),
                offset: Some(100),
            }
            .page(),
            (51, 100)
        );
        assert_eq!(
            CommitParams {
                branch: None,
                limit: Some(500),
                offset: None,
            }
            .page(),
            (200, 0)
        );
        assert_eq!(
            CommitParams {
                branch: None,
                limit: Some(0),
                offset: Some(50),
            }
            .page(),
            (1, 50)
        );
    }

    #[tokio::test]
    async fn commit_pages_read_history_after_the_first_window() {
        let directory = std::env::temp_dir().join(format!("forge-commit-page-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&directory)
            .await
            .expect("create repository directory");

        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.name", "Forge Test"],
            vec!["config", "user.email", "forge@example.test"],
        ] {
            let status = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .await
                .expect("run git setup command");
            assert!(status.success());
        }

        for number in 1..=3 {
            tokio::fs::write(directory.join("history.txt"), number.to_string())
                .await
                .expect("write commit fixture");
            let add = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(["add", "history.txt"])
                .status()
                .await
                .expect("stage commit fixture");
            assert!(add.success());
            let commit = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(["commit", "--quiet", "-m", &format!("Commit {number}")])
                .status()
                .await
                .expect("create commit fixture");
            assert!(commit.success());
        }

        let commits = read_commits(&directory.join(".git"), "HEAD", 2, 1)
            .await
            .expect("read second commit page");
        assert_eq!(commits.total, 3);
        assert_eq!(commits.items.len(), 2);
        assert_eq!(commits.items[0].message, "Commit 2");
        assert_eq!(commits.items[1].message, "Commit 1");

        let beyond = read_commits(&directory.join(".git"), "HEAD", 2, 30)
            .await
            .expect("read beyond the last commit");
        assert!(beyond.items.is_empty());
        assert_eq!(beyond.total, 3);

        let _ = tokio::fs::remove_dir_all(directory).await;
    }

    #[test]
    fn pull_request_list_params_are_normalized() {
        let params = PullRequestListParams {
            limit: Some(50),
            offset: Some(100),
            status: Some(PullRequestStatusFilter::Open),
            search: Some("  release branch  ".to_string()),
        }
        .normalize()
        .unwrap();

        assert_eq!(params.limit, 50);
        assert_eq!(params.offset, 100);
        assert_eq!(params.status.as_deref(), Some("open"));
        assert_eq!(params.search.as_deref(), Some("release branch"));
    }

    #[test]
    fn pull_request_list_params_reject_invalid_bounds_and_search() {
        assert!(
            PullRequestListParams {
                limit: Some(0),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
        assert!(
            PullRequestListParams {
                search: Some("x".repeat(201)),
                ..Default::default()
            }
            .normalize()
            .is_err()
        );
    }
}
