//! Narrow, workspace-free source reads for a Fleet-owned research run.
use crate::api::{ApiError, AppState};
use crate::pulls::GitRead;
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, header},
    routing::get,
};
use pdlc_auth_core::{
    http_authority::RequestAuthority,
    service_bridge::{VerifiedBridgeError, VerifiedCentralToken, VerifiedSubjectKind},
};
use pdlc_shared::resource_context::NamespaceRef;
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc, time::Duration};
use uuid::Uuid;

pub(crate) mod architecture;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v1/background/runs/{run}/repositories/{repository}/tree",
            get(tree),
        )
        .route(
            "/api/v1/background/runs/{run}/repositories/{repository}/blob",
            get(blob),
        )
        .route(
            "/api/v1/background/runs/{run}/architecture",
            get(architecture::evidence),
        )
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
struct Source {
    repository: Uuid,
    branch: String,
    sha: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SourceObservation {
    source: Source,
    content_read: bool,
}
#[derive(Deserialize)]
struct Grant {
    repository: Uuid,
    forge_instance_id: Uuid,
    branch: String,
    namespace: NamespaceRef,
}
#[derive(Deserialize)]
struct Context {
    machine_subject: Uuid,
    owner_subject: Uuid,
    owner_issuer: String,
    repositories: Vec<Grant>,
    architecture_snapshot: Option<architecture::SnapshotReference>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Admission {
    run_id: Uuid,
    project_id: Uuid,
    process_id: Uuid,
    session_id: Uuid,
    agent_id: Uuid,
    state: String,
    workflow_revision: String,
    context: Context,
    sources: Vec<SourceObservation>,
}

fn unavailable() -> ApiError {
    ApiError::service_unavailable("Фоновое чтение исходников недоступно")
}

struct FleetReader {
    client: reqwest::Client,
    root: reqwest::Url,
    token: String,
}
impl FleetReader {
    async fn shared() -> Result<&'static Self, ApiError> {
        static READER: tokio::sync::OnceCell<FleetReader> = tokio::sync::OnceCell::const_new();
        READER
            .get_or_try_init(|| async { Self::configured() })
            .await
    }

    fn configured() -> Result<Self, ApiError> {
        let raw = std::env::var("CICD_BACKGROUND__FLEET_URL").map_err(|_| unavailable())?;
        let root = reqwest::Url::parse(&raw).map_err(|_| unavailable())?;
        let token =
            std::env::var("CICD_BACKGROUND__FLEET_READER_TOKEN").map_err(|_| unavailable())?;
        if !matches!(root.scheme(), "http" | "https")
            || root.host_str().is_none()
            || !root.username().is_empty()
            || root.password().is_some()
            || root.path() != "/"
            || root.query().is_some()
            || root.fragment().is_some()
            || raw.chars().any(char::is_whitespace)
            || token.is_empty()
            || token.chars().any(char::is_whitespace)
        {
            return Err(unavailable());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| unavailable())?;
        Ok(Self {
            client,
            root,
            token,
        })
    }
    async fn admission(&self, run: Uuid) -> Result<Admission, ApiError> {
        let url = self
            .root
            .join(&format!("internal/background/v1/runs/{run}"))
            .map_err(|_| unavailable())?;
        let response = self
            .client
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| unavailable())?;
        if matches!(
            response.status(),
            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
        ) {
            return Err(ApiError::forbidden());
        }
        if !response.status().is_success() {
            return Err(unavailable());
        }
        response.json().await.map_err(|_| unavailable())
    }
    async fn record(
        &self,
        run: Uuid,
        source: &Source,
        content: Option<&str>,
    ) -> Result<(), ApiError> {
        let read = SourceObservation {
            source: source.clone(),
            content_read: content.is_some_and(|text| !text.is_empty()),
        };
        self.record_read(run, &read).await
    }

    async fn record_read(&self, run: Uuid, read: &impl Serialize) -> Result<(), ApiError> {
        let url = self
            .root
            .join(&format!("internal/background/v1/runs/{run}/sources"))
            .map_err(|_| unavailable())?;
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.token)
            .json(read)
            .send()
            .await
            .map_err(|_| unavailable())?;
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            return Err(ApiError::forbidden());
        }
        if !response.status().is_success() {
            return Err(unavailable());
        }
        Ok(())
    }
}

async fn credential(
    headers: &HeaderMap,
    authority: &RequestAuthority,
) -> Result<VerifiedCentralToken, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(ApiError::unauthorized)?;
    let credential = crate::central_auth::BRIDGE
        .try_verified_token(token)
        .await
        .map_err(|error| match error {
            VerifiedBridgeError::Unavailable | VerifiedBridgeError::NotConfigured => unavailable(),
            _ => ApiError::unauthorized(),
        })?;
    if credential.context.session_id.is_some()
        || credential.subject_kind != VerifiedSubjectKind::Agent
        || !credential.context.has_scope("ci-cd:background:read")
    {
        return Err(ApiError::forbidden());
    }
    if !credential.lifetime.is_current() {
        return Err(ApiError::unauthorized());
    }
    if let Some(deadline) = credential.lifetime.monotonic_deadline() {
        authority.restrict_to(deadline);
    }
    Ok(credential)
}
fn require_active_run(admission: &Admission, run: Uuid, subject: &str) -> Result<(), ApiError> {
    if admission.run_id != run
        || admission.context.machine_subject.to_string() != subject
        || admission.project_id.is_nil()
        || admission.process_id.is_nil()
        || admission.session_id.is_nil()
        || admission.agent_id.is_nil()
        || admission.workflow_revision.len() != 64
        || !admission
            .workflow_revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || !matches!(admission.state.as_str(), "queued" | "running")
    {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

fn grant<'a>(
    admission: &'a Admission,
    run: Uuid,
    subject: &str,
    repository: Uuid,
    branch: &str,
) -> Result<&'a Grant, ApiError> {
    require_active_run(admission, run, subject)?;
    if admission.context.architecture_snapshot.is_some()
        || !crate::registered_source::full_branch(branch)
    {
        return Err(ApiError::forbidden());
    }
    let selected = admission
        .context
        .repositories
        .iter()
        .filter(|item| item.repository == repository && item.branch == branch)
        .collect::<Vec<_>>();
    if selected.len() != 1 {
        return Err(ApiError::forbidden());
    }
    Ok(selected[0])
}

async fn repository_path(
    state: &AppState,
    connection: &mut sqlx::PgConnection,
    grant: &Grant,
) -> Result<PathBuf, ApiError> {
    let (_, instance, row) = crate::registered_source::registered_repository(
        connection,
        grant.repository,
        &grant.namespace,
    )
    .await?;
    if grant.forge_instance_id != instance {
        return Err(ApiError::forbidden());
    }
    crate::registered_source::registered_repository_path(state, &row).await
}

async fn pinned_repository(
    state: &AppState,
    admission: &Admission,
    grant: &Grant,
) -> Result<(PathBuf, Source), ApiError> {
    let mut lease = crate::repository_catalog::catalog_write_lease(state, grant.repository).await?;
    let path = repository_path(state, &mut lease, grant).await?;
    let source = source(&path, admission, grant).await?;
    // Object reads use the admitted immutable commit and need no catalog connection.
    lease.commit().await.map_err(ApiError::internal)?;
    Ok((path, source))
}
fn valid_commit(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
async fn source(
    path: &std::path::Path,
    admission: &Admission,
    grant: &Grant,
) -> Result<Source, ApiError> {
    let saved = admission
        .sources
        .iter()
        .map(|item| &item.source)
        .filter(|item| item.repository == grant.repository && item.branch == grant.branch)
        .collect::<Vec<_>>();
    if saved.len() > 1 {
        return Err(unavailable());
    }
    let sha = if let Some(saved) = saved.first() {
        saved.sha.clone()
    } else {
        crate::pulls::branch_snapshot(path, &grant.branch)
            .await?
            .oid
    };
    if !valid_commit(&sha) {
        return Err(unavailable());
    }
    Ok(Source {
        repository: grant.repository,
        branch: grant.branch.clone(),
        sha,
    })
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct TreeQuery {
    branch: String,
    path: Option<String>,
    #[param(default = 0, minimum = 0)]
    offset: Option<usize>,
    #[param(default = 100, minimum = 1, maximum = 200)]
    limit: Option<usize>,
}
#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct BlobQuery {
    branch: String,
    path: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SourceTree {
    source: Source,
    items: Vec<crate::pulls::TreeEntry>,
    #[schema(required = true, nullable = true)]
    next_offset: Option<usize>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SourceBlob {
    source: Source,
    blob: crate::pulls::BlobContent,
}

#[utoipa::path(get, operation_id="background_source_tree", path="/api/v1/background/runs/{run}/repositories/{repository}/tree",
    params(("run"=Uuid, Path), ("repository"=Uuid, Path), TreeQuery),
    responses((status=200, body=SourceTree), (status=400), (status=401), (status=403), (status=404), (status=503)),
    security(("bearer_auth"=[])), tag="background")]
pub async fn tree(
    State(state): State<Arc<AppState>>,
    Path((run, repository)): Path<(Uuid, Uuid)>,
    Query(query): Query<TreeQuery>,
    Extension(authority): Extension<RequestAuthority>,
    headers: HeaderMap,
) -> Result<Json<SourceTree>, ApiError> {
    let credential = credential(&headers, &authority).await?;
    let reader = FleetReader::shared().await?;
    let admission = reader.admission(run).await?;
    let grant = grant(
        &admission,
        run,
        &credential.context.user_id,
        repository,
        &query.branch,
    )?;
    let limit = query.limit.unwrap_or(100);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::bad_request("invalid_tree_limit"));
    }
    let offset = query.offset.unwrap_or(0);
    let (path, source) = pinned_repository(&state, &admission, grant).await?;
    let page = crate::pulls::read_committed_tree(
        &path,
        &source.sha,
        query.path.as_deref().unwrap_or(""),
        limit,
        offset,
    )
    .await?;
    let next = offset + page.items.len();
    let next_offset = (next < page.total).then_some(next);
    reader.record(run, &source, None).await?;
    Ok(Json(SourceTree {
        source,
        items: page.items,
        next_offset,
    }))
}

#[utoipa::path(get, operation_id="background_source_blob", path="/api/v1/background/runs/{run}/repositories/{repository}/blob",
    params(("run"=Uuid, Path), ("repository"=Uuid, Path), BlobQuery),
    responses((status=200, body=SourceBlob), (status=400), (status=401), (status=403), (status=404), (status=503)),
    security(("bearer_auth"=[])), tag="background")]
pub async fn blob(
    State(state): State<Arc<AppState>>,
    Path((run, repository)): Path<(Uuid, Uuid)>,
    Query(query): Query<BlobQuery>,
    Extension(authority): Extension<RequestAuthority>,
    headers: HeaderMap,
) -> Result<Json<SourceBlob>, ApiError> {
    let credential = credential(&headers, &authority).await?;
    let reader = FleetReader::shared().await?;
    let admission = reader.admission(run).await?;
    let grant = grant(
        &admission,
        run,
        &credential.context.user_id,
        repository,
        &query.branch,
    )?;
    if query.path.is_empty() {
        return Err(ApiError::bad_request("source_path_required"));
    }
    let (path, source) = pinned_repository(&state, &admission, grant).await?;
    let result =
        crate::pulls::read_blob_content(GitRead::Pinned(&path), &source.sha, query.path).await?;
    reader.record(run, &source, Some(&result.content)).await?;
    Ok(Json(SourceBlob {
        source,
        blob: result,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use serde_json::json;

    #[tokio::test]
    async fn source_admission_preserves_access_denials() {
        let cases = [
            (Uuid::new_v4(), StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
            (Uuid::new_v4(), StatusCode::NOT_FOUND, StatusCode::FORBIDDEN),
            (
                Uuid::new_v4(),
                StatusCode::UNAUTHORIZED,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Uuid::new_v4(),
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ];
        let router = Router::new().route(
            "/internal/background/v1/runs/{run}",
            get(move |Path(run): Path<Uuid>| async move {
                cases
                    .iter()
                    .find_map(|(id, status, _)| (*id == run).then_some(*status))
                    .expect("unknown test run")
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root =
            reqwest::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let reader = FleetReader {
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            root,
            token: "fixture-reader".into(),
        };
        for (run, _, expected) in cases {
            let error = reader
                .admission(run)
                .await
                .err()
                .expect("admission should fail");
            assert_eq!(error.status, expected);
        }
        server.abort();
    }

    #[tokio::test]
    async fn source_observation_carries_only_the_pinned_source_and_content_flag() {
        use axum::routing::post;
        let (received, mut observations) = tokio::sync::mpsc::channel(3);
        let router = Router::new().route(
            "/internal/background/v1/runs/{run}/sources",
            post(
                move |Path(run): Path<Uuid>, Json(read): Json<SourceObservation>| {
                    let received = received.clone();
                    async move {
                        received.send((run, read)).await.unwrap();
                        StatusCode::OK
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root =
            reqwest::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let reader = FleetReader {
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            root,
            token: "fixture-reader".into(),
        };
        let run_id = Uuid::new_v4();
        let source = Source {
            repository: Uuid::new_v4(),
            branch: "refs/heads/main".into(),
            sha: "a".repeat(40),
        };
        for (content, expected) in [
            (None, false),
            (Some(""), false),
            (Some("source bytes"), true),
        ] {
            reader.record(run_id, &source, content).await.unwrap();
            let (run, read) = observations.recv().await.unwrap();
            assert_eq!(run, run_id);
            assert!(read.source == source);
            assert_eq!(read.content_read, expected);
        }
        server.abort();
    }

    fn fixture() -> Admission {
        serde_json::from_value(json!({"run_id":Uuid::new_v4(),"project_id":Uuid::new_v4(),"process_id":Uuid::new_v4(),
            "session_id":Uuid::new_v4(),"agent_id":Uuid::new_v4(),"state":"running","workflow_revision":"a".repeat(64),
            "context":{"machine_subject":Uuid::new_v4(),"owner_subject":Uuid::new_v4(),"owner_issuer":"https://auth.example.test",
                "repositories":[{"repository":Uuid::new_v4(),"forge_instance_id":Uuid::new_v4(),
                "branch":"refs/heads/fixture","namespace":{"registry_instance_id":Uuid::new_v4(),"namespace_id":Uuid::new_v4()}}]},"sources":[]})).unwrap()
    }

    #[test]
    fn snapshot_runs_are_bound_to_their_own_machine_and_cannot_read_raw_git() {
        let mut admission = fixture();
        let agent = admission.context.machine_subject.to_string();
        let repository = admission.context.repositories[0].repository;
        assert!(architecture::reference(&admission, admission.run_id, &agent).is_err());
        admission.context.architecture_snapshot = Some(architecture::SnapshotReference {
            configuration_id: Uuid::new_v4(),
            scan_id: Uuid::new_v4(),
            content_sha256: "b".repeat(64),
        });
        assert!(architecture::reference(&admission, admission.run_id, &agent).is_ok());
        assert!(architecture::reference(&admission, Uuid::new_v4(), &agent).is_err());
        assert!(
            architecture::reference(&admission, admission.run_id, &Uuid::new_v4().to_string())
                .is_err()
        );
        assert!(
            grant(
                &admission,
                admission.run_id,
                &agent,
                repository,
                "refs/heads/fixture"
            )
            .is_err()
        );
        admission.state = "completed".into();
        assert!(architecture::reference(&admission, admission.run_id, &agent).is_err());
    }

    #[test]
    fn exact_launch_subject_repository_and_branch_are_required() {
        let mut admission = fixture();
        let subject = admission.context.machine_subject.to_string();
        let repository = admission.context.repositories[0].repository;
        assert!(
            grant(
                &admission,
                admission.run_id,
                &subject,
                repository,
                "refs/heads/fixture"
            )
            .is_ok()
        );
        assert!(
            grant(
                &admission,
                Uuid::new_v4(),
                &subject,
                repository,
                "refs/heads/fixture"
            )
            .is_err()
        );
        assert!(
            grant(
                &admission,
                admission.run_id,
                &Uuid::new_v4().to_string(),
                repository,
                "refs/heads/fixture"
            )
            .is_err()
        );
        assert!(
            grant(
                &admission,
                admission.run_id,
                &subject,
                Uuid::new_v4(),
                "refs/heads/fixture"
            )
            .is_err()
        );
        for branch in ["HEAD", "main", "refs/tags/fixture", "refs/heads/other"] {
            assert!(grant(&admission, admission.run_id, &subject, repository, branch).is_err());
        }
        for state in [
            "completed",
            "incomplete",
            "cancelled",
            "failed",
            "preparing",
        ] {
            admission.state = state.into();
            assert!(
                grant(
                    &admission,
                    admission.run_id,
                    &subject,
                    repository,
                    "refs/heads/fixture"
                )
                .is_err()
            );
        }
    }

    fn git(path: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
    #[tokio::test]
    async fn bare_reads_keep_the_recorded_commit_after_branch_moves() {
        let directory = tempfile::tempdir().unwrap();
        let work = directory.path().join("work");
        std::fs::create_dir(&work).unwrap();
        git(&work, &["init", "--quiet"]);
        git(&work, &["symbolic-ref", "HEAD", "refs/heads/fixture"]);
        git(&work, &["config", "user.name", "Source Fixture"]);
        git(&work, &["config", "user.email", "fixture@example.invalid"]);
        std::fs::write(work.join("example.txt"), "original committed source").unwrap();
        git(&work, &["add", "example.txt"]);
        git(&work, &["commit", "--quiet", "-m", "fixture source"]);
        let original = git(&work, &["rev-parse", "HEAD"]);
        std::fs::write(work.join("example.txt"), "later source").unwrap();
        git(&work, &["commit", "--quiet", "-am", "next fixture source"]);
        let current = git(&work, &["rev-parse", "HEAD"]);
        let bare = directory.path().join("source.git");
        git(
            directory.path(),
            &[
                "clone",
                "--quiet",
                "--bare",
                work.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        let mut admission = fixture();
        let selected = &admission.context.repositories[0];
        let initial = source(&bare, &admission, selected).await.unwrap();
        assert_eq!(initial.sha, current);
        admission.sources.push(SourceObservation {
            source: Source {
                repository: initial.repository,
                branch: initial.branch,
                sha: original.clone(),
            },
            content_read: false,
        });
        let pinned = source(&bare, &admission, &admission.context.repositories[0])
            .await
            .unwrap();
        assert_eq!(pinned.sha, original);
        let content = crate::pulls::read_blob_content(
            GitRead::Pinned(&bare),
            &pinned.sha,
            "example.txt".into(),
        )
        .await
        .unwrap();
        let content = serde_json::to_value(content).unwrap();
        assert_eq!(content["content"], "original committed source");
        assert_eq!(content["truncated"], false);
        let entries = crate::pulls::read_committed_tree(&bare, &pinned.sha, "", 2, 0)
            .await
            .unwrap();
        assert_eq!(entries.items.len(), 1);
        assert_eq!(entries.total, 1);
        let original_tree = serde_json::to_value(&entries).unwrap();
        git(&bare, &["replace", &original, &current]);
        let still_original = crate::pulls::read_blob_content(
            GitRead::Pinned(&bare),
            &pinned.sha,
            "example.txt".into(),
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(still_original).unwrap()["content"],
            "original committed source"
        );
        let still_original_tree = crate::pulls::read_committed_tree(&bare, &pinned.sha, "", 2, 0)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(still_original_tree).unwrap(),
            original_tree
        );
    }

    #[tokio::test]
    #[ignore = "requires the isolated forge_background_test database and fixture namespace IDs"]
    async fn parked_background_reads_leave_the_merge_admission_pool_free() {
        let url = std::env::var("FORGE_BACKGROUND_TEST_DATABASE_URL").unwrap();
        assert!(url.ends_with("/forge_background_test"));
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .unwrap();
        let registry =
            crate::space_owner::configured("CICD_NAMESPACE__REGISTRY_INSTANCE_ID").unwrap();
        let forge = crate::space_owner::configured("CICD_NAMESPACE__INSTANCE_ID").unwrap();
        sqlx::raw_sql(
            "CREATE TABLE git_groups(id uuid PRIMARY KEY, slug text NOT NULL, namespace_managed bool NOT NULL);
             CREATE TABLE repository_catalog(id uuid PRIMARY KEY, group_id uuid NOT NULL, kind text NOT NULL,
               ready bool NOT NULL, storage_name text NOT NULL, slug text NOT NULL);
             CREATE TABLE forge_space_catalog(group_id uuid PRIMARY KEY, registry_instance_id uuid NOT NULL,
               space_id uuid NOT NULL, state text NOT NULL, command jsonb NOT NULL);
             CREATE FUNCTION forge_effective_group_state(id uuid) RETURNS text LANGUAGE sql
               AS 'SELECT state FROM forge_space_catalog WHERE group_id=$1';",
        ).execute(&pool).await.unwrap();
        let mut admission = fixture();
        let grant = &mut admission.context.repositories[0];
        grant.namespace.registry_instance_id = registry;
        grant.forge_instance_id = forge;
        let group = Uuid::new_v4();
        sqlx::query("INSERT INTO git_groups VALUES($1,'fixture',true)")
            .bind(group)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO repository_catalog VALUES($1,$2,'hosted',true,'fixture','repo')")
            .bind(grant.repository)
            .bind(group)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO forge_space_catalog VALUES($1,$2,$3,'active',$4)")
            .bind(group)
            .bind(registry)
            .bind(grant.namespace.namespace_id)
            .bind(json!({"participant_instance_id":forge}))
            .execute(&pool)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        git(
            directory.path(),
            &["init", "--quiet", "--bare", "fixture.git"],
        );
        admission.sources.push(SourceObservation {
            source: Source {
                repository: grant.repository,
                branch: grant.branch.clone(),
                sha: "a".repeat(40),
            },
            content_read: false,
        });
        let state = AppState {
            pool: Some(pool.clone()),
            namespace_admission_pool: Some(pool),
            auth_secret: None,
            git: crate::git_host::GitConfig {
                root: directory.path().into(),
                ..Default::default()
            },
            config: crate::config::RuntimeConfig::from_env_source(|_| None, false).unwrap(),
            running_jobs: None,
            rate_limiter: Arc::new(crate::rate_limit::RateLimiter::default()),
        };
        let grant = &admission.context.repositories[0];
        let reads_started = tokio::sync::Barrier::new(3);
        let reads_finished = tokio::sync::Barrier::new(3);
        let slow_read = || async {
            let pinned = pinned_repository(&state, &admission, grant).await.unwrap();
            reads_started.wait().await;
            reads_finished.wait().await;
            pinned
        };
        let merge = async {
            reads_started.wait().await;
            let lease = tokio::time::timeout(
                Duration::from_secs(2),
                crate::repository_catalog::write_lease(&state, "fixture"),
            )
            .await;
            reads_finished.wait().await;
            lease
                .expect("background object reads occupied the merge pool")
                .unwrap()
        };
        let (first, second, merge) = tokio::join!(slow_read(), slow_read(), merge);
        assert_eq!(first.0, second.0);
        assert_eq!(first.1.sha, "a".repeat(40));
        assert_eq!(second.1.sha, first.1.sha);
        merge.rollback().await.unwrap();
        sqlx::query("UPDATE forge_space_catalog SET state='archived' WHERE group_id=$1")
            .bind(group)
            .execute(state.pool.as_ref().unwrap())
            .await
            .unwrap();
        assert!(pinned_repository(&state, &admission, grant).await.is_err());
    }
}
