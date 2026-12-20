//! Save a manual architecture document as a single-file Git proposal.
use super::*;
use crate::space_admission::RepositoryWrite;
use axum::Json;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[schema(example = json!({"operation_id":"11111111-1111-4111-8111-111111111111","branch":"main","base":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","path":"docs/architecture/system.drawio","expected_blob":null,"content":"<mxfile><diagram><mxGraphModel><root/></mxGraphModel></diagram></mxfile>"}))]
pub(crate) struct DiagramProposal {
    operation_id: Uuid,
    branch: String,
    base: String,
    path: String,
    expected_blob: Option<String>,
    content: String,
}

#[derive(Serialize, utoipa::ToSchema)]
#[schema(example = json!({"repository":"22222222-2222-4222-8222-222222222222","branch":"diagrams/actor/operation","target":"main","commit":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","blob":"cccccccccccccccccccccccccccccccccccccccc"}))]
pub(crate) struct ProposalReceipt {
    repository: Uuid,
    branch: String,
    target: String,
    commit: String,
    blob: String,
}

fn sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate(input: &DiagramProposal) -> Result<(), ApiError> {
    let filename = input
        .path
        .strip_prefix("docs/architecture/")
        .and_then(|path| path.strip_suffix(".drawio"));
    if input.operation_id.is_nil()
        || !sha(&input.base)
        || input
            .expected_blob
            .as_deref()
            .is_some_and(|blob| !sha(blob))
        || filename.is_none_or(|name| {
            name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
        || input.content.trim().is_empty()
        || input.content.contains('\0')
        || input.content.len() > crate::pulls::MAX_BLOB_LEN
    {
        return Err(ApiError::bad_request("Invalid diagram proposal"));
    }
    Ok(())
}

#[utoipa::path(post, operation_id = "forge_repository_diagram_proposal", path = "/api/v1/catalog/repositories/{id}/diagram-proposals", tag = "git",
    security(("bearer_auth" = [])),
    params(("id" = Uuid, Path, description = "Repository identity")), request_body = DiagramProposal,
    responses((status = 200, body = ProposalReceipt),
        (status = 400, description = "Invalid proposal", body = crate::api::ApiErrorEnvelope),
        (status = 401, description = "Authentication required", body = crate::api::ApiErrorEnvelope),
        (status = 403, description = "Repository write denied", body = crate::api::ApiErrorEnvelope),
        (status = 404, description = "Repository unavailable", body = crate::api::ApiErrorEnvelope),
        (status = 409, description = "Source changed or conflicting proposal", body = crate::api::ApiErrorEnvelope),
        (status = 503, description = "Proposal result unconfirmed", body = crate::api::ApiErrorEnvelope)))]
pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<Uuid>,
    extensions: axum::http::Extensions,
    Json(input): Json<DiagramProposal>,
) -> Result<Json<ProposalReceipt>, ApiError> {
    validate(&input)?;
    let claims = extensions
        .get::<cicd_app::auth::AccessClaims>()
        .ok_or_else(ApiError::unauthorized)?;
    if claims.role == "service_account" || claims.service_account_name.is_some() {
        return Err(ApiError::forbidden());
    }
    let actor = claims.sub;
    let authority = extensions.get::<pdlc_auth_core::http_authority::RequestAuthority>();
    let clock = match authority {
        Some(authority) => GitDeadline::request(authority, claims.exp)?,
        None => None,
    };
    if crate::central_auth::application_policy_required()? && clock.is_none() {
        return Err(ApiError::forbidden());
    }
    if let Some(authority) = authority {
        authority.retain_native_owner();
    }
    let permit = extensions.get::<RepositoryWrite>().cloned();
    let effect = crate::quiescence::enter(true)
        .map_err(|_| ApiError::service_unavailable("Forge draining"))?;
    let origin = crate::pipeline_authority::current()?;
    tokio::spawn(crate::pipeline_authority::with_origin(origin, async move {
        let _effect = effect;
        save(&state, id, actor, permit, clock, input)
            .await
            .map(Json)
    }))
    .await
    .map_err(|_| {
        ApiError::service_unavailable("Proposal result unconfirmed; retry the same operation")
    })?
}

async fn save(
    state: &AppState,
    id: Uuid,
    actor: Uuid,
    permit: Option<RepositoryWrite>,
    clock: Option<GitDeadline>,
    input: DiagramProposal,
) -> Result<ProposalReceipt, ApiError> {
    let pool = state.pool.as_ref().ok_or_else(ApiError::unavailable)?;
    let _lease = catalog_write_lease(state, id).await?;
    let repository = crate::repository_catalog::resolve_hosted_id(pool, id).await?;
    let path = repo_path(
        &state.git.root,
        &validate_repo_name(&repository.storage).map_err(ApiError::bad_request)?,
    );
    let permit = RepositoryWrite::for_repository(pool, &repository.storage, permit).await?;
    let guard = cicd_infra::sync_git::MutationGuard::acquire(&state.git.root, id)
        .await
        .map_err(ApiError::from)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    let username = if let Some(permit) = &permit {
        permit.lock(&mut tx).await?
    } else {
        sqlx::query_scalar("SELECT username FROM users WHERE id=$1 AND enabled FOR SHARE")
            .bind(actor)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::forbidden)?
    };
    let branch = format!(
        "diagrams/{}/{}",
        actor.simple(),
        input.operation_id.simple()
    );
    let protected = sqlx::query_as::<_, (String, Vec<String>)>(
        "SELECT default_branch,protected_branches FROM projects WHERE repository_id=$1 FOR SHARE",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(ApiError::internal)?;
    if protected
        .iter()
        .any(|(default, refs)| default == &branch || refs.contains(&branch))
    {
        return Err(ApiError::forbidden());
    }
    let index =
        tempfile::tempdir_in(&path).map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let index_path = index.path().join("index");
    let git = ProposalGit {
        state,
        path: &path,
        index: &index_path,
        guard: &guard,
        permit: permit.as_ref(),
        clock,
    };
    let result = git.write(&input, &branch, actor, &username).await?;
    crate::platform::audit_with_refs(
        &mut *tx,
        "git.diagram_proposal",
        "repository",
        id,
        Some(&username),
        Some(serde_json::json!([{"kind":"local_principal_id","alias":actor}])),
    )
    .await?;
    // The original admission and branch policy remain locked through publication and audit.
    tx.commit().await.map_err(ApiError::internal)?;
    notify_repository_change(pool, id).await;
    Ok(ProposalReceipt {
        repository: id,
        branch,
        target: input.branch,
        commit: result.0,
        blob: result.1,
    })
}

struct ProposalGit<'a> {
    state: &'a AppState,
    path: &'a Path,
    index: &'a Path,
    guard: &'a cicd_infra::sync_git::MutationGuard,
    permit: Option<&'a RepositoryWrite>,
    clock: Option<GitDeadline>,
}

impl ProposalGit<'_> {
    async fn output(&self, args: &[&str], input: Bytes) -> Result<std::process::Output, ApiError> {
        native_output(
            self.state,
            self.path,
            args,
            input,
            self.permit.map(RepositoryWrite::proof),
            self.clock,
            self.guard,
            Some(self.index),
        )
        .await
    }

    async fn run(&self, args: &[&str], input: Bytes) -> Result<String, ApiError> {
        let output = self.output(args, input).await?;
        if !output.status.success() {
            return Err(ApiError::conflict(
                "Git could not prepare the diagram proposal",
            ));
        }
        String::from_utf8(output.stdout).map_err(|_| ApiError::conflict("Unexpected Git output"))
    }

    async fn write(
        &self,
        input: &DiagramProposal,
        branch: &str,
        actor: Uuid,
        username: &str,
    ) -> Result<(String, String), ApiError> {
        let target = format!("refs/heads/{}", input.branch);
        let candidate = format!("refs/heads/{branch}");
        if target == candidate
            || !self
                .output(&["check-ref-format", &target], Bytes::new())
                .await?
                .status
                .success()
        {
            return Err(ApiError::bad_request("Invalid target branch"));
        }
        // Inspect the exact original path and preserve the mode of a regular file.
        let source = self
            .run(
                &["ls-tree", "-z", &input.base, "--", &input.path],
                Bytes::new(),
            )
            .await?;
        let mode = original_mode(&source, &input.path, input.expected_blob.as_deref())?;
        let blob = self
            .run(
                &["hash-object", "-w", "--stdin"],
                Bytes::copy_from_slice(input.content.as_bytes()),
            )
            .await?
            .trim()
            .to_owned();
        if !sha(&blob) || input.expected_blob.as_deref() == Some(&blob) {
            return Err(ApiError::conflict("Diagram content has not changed"));
        }
        self.run(&["read-tree", &input.base], Bytes::new()).await?;
        let entry = format!("{mode},{blob},{}", input.path);
        self.run(
            &["update-index", "--add", "--cacheinfo", &entry],
            Bytes::new(),
        )
        .await?;
        let tree = self
            .run(&["write-tree"], Bytes::new())
            .await?
            .trim()
            .to_owned();
        let changed = self
            .run(
                &[
                    "diff-tree",
                    "--no-renames",
                    "--name-only",
                    "--no-commit-id",
                    "-r",
                    "-z",
                    &input.base,
                    &tree,
                ],
                Bytes::new(),
            )
            .await?;
        if changed != format!("{}\0", input.path) {
            return Err(ApiError::conflict(
                "A diagram proposal must change exactly one file",
            ));
        }
        let fingerprint = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(input).map_err(|_| ApiError::bad_request("Invalid proposal"))?
            )
        );
        let message = format!("Update {}\n\nDiagrams proposal: {fingerprint}", input.path);
        let observed = self
            .output(
                &["rev-parse", "--verify", "--quiet", &candidate],
                Bytes::new(),
            )
            .await?;
        if observed.status.success() {
            let commit = String::from_utf8_lossy(&observed.stdout).trim().to_owned();
            let previous = self
                .run(
                    &["show", "-s", "--format=%P%n%T%n%B", &commit],
                    Bytes::new(),
                )
                .await?;
            if previous.trim_end() != format!("{}\n{tree}\n{message}", input.base) {
                return Err(ApiError::conflict(
                    "Operation ID already belongs to a different proposal",
                ));
            }
            return Ok((commit, blob));
        }
        if observed.status.code() != Some(1) {
            return Err(ApiError::service_unavailable(
                "Candidate ref could not be verified",
            ));
        }
        let current = self
            .run(&["rev-parse", "--verify", &target], Bytes::new())
            .await?;
        if current.trim() != input.base {
            return Err(ApiError::conflict(
                "Target branch changed; reopen the current revision",
            ));
        }
        let author = format!("user.name={username}");
        let email = format!("user.email={actor}@users.forge.local");
        let commit = self
            .run(
                &[
                    "-c",
                    &author,
                    "-c",
                    &email,
                    "commit-tree",
                    &tree,
                    "-p",
                    &input.base,
                    "-m",
                    &message,
                ],
                Bytes::new(),
            )
            .await?
            .trim()
            .to_owned();
        // Verify the source and create the candidate in a single native ref transaction.
        let plan = format!(
            "start\nverify {target} {}\ncreate {candidate} {commit}\nprepare\ncommit\n",
            input.base
        );
        self.run(&["update-ref", "--stdin"], Bytes::from(plan))
            .await?;
        Ok((commit, blob))
    }
}

fn original_mode<'a>(
    entry: &'a str,
    path: &str,
    expected: Option<&str>,
) -> Result<&'a str, ApiError> {
    if entry.is_empty() && expected.is_none() {
        return Ok("100644");
    }
    let (meta, name) = entry
        .strip_suffix('\0')
        .and_then(|entry| entry.split_once('\t'))
        .ok_or_else(|| ApiError::conflict("Original diagram is missing or changed"))?;
    let parts: Vec<_> = meta.split(' ').collect();
    if parts.len() != 3
        || !matches!(parts[0], "100644" | "100755")
        || parts[1] != "blob"
        || Some(parts[2]) != expected
        || name != path
    {
        return Err(ApiError::conflict("Original diagram is missing or changed"));
    }
    Ok(parts[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_blob_must_match_and_be_regular() {
        let path = "docs/architecture/system.drawio";
        let blob = "a".repeat(40);
        let entry = format!("100644 blob {blob}\t{path}\0");
        assert_eq!(original_mode(&entry, path, Some(&blob)).unwrap(), "100644");
        assert!(original_mode(&entry, path, None).is_err());
        assert!(original_mode(&entry.replace("100644", "120000"), path, Some(&blob)).is_err());
        assert!(original_mode("", path, Some(&blob)).is_err());
        assert_eq!(original_mode("", path, None).unwrap(), "100644");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn proposal_changes_one_file_and_recovers_the_same_commit() {
        fn git(path: &Path, args: &[&str]) -> String {
            let output = std::process::Command::new("git")
                .current_dir(path)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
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
        let fixture = tempfile::tempdir().unwrap();
        let work = fixture.path().join("work");
        std::fs::create_dir(&work).unwrap();
        git(&work, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::create_dir_all(work.join("docs/architecture")).unwrap();
        let file = "docs/architecture/manual.drawio";
        std::fs::write(work.join(file), "<mxfile/>").unwrap();
        std::fs::write(work.join("unrelated.txt"), "preserve me").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "original"]);
        let path = fixture.path().join("fixture.git");
        git(&work, &["clone", "--bare", ".", path.to_str().unwrap()]);
        let base = git(&path, &["rev-parse", "refs/heads/main"]);
        let blob = git(&path, &["rev-parse", &format!("{base}:{file}")]);
        let state = AppState {
            pool: None,
            namespace_admission_pool: None,
            auth_secret: None,
            git: GitConfig {
                root: fixture.path().to_owned(),
                internal_token: None,
            },
            config: crate::config::RuntimeConfig::test_default(),
            running_jobs: None,
            rate_limiter: Arc::new(crate::rate_limit::RateLimiter::default()),
        };
        let guard = cicd_infra::sync_git::MutationGuard::acquire(fixture.path(), Uuid::new_v4())
            .await
            .unwrap();
        let scratch = tempfile::tempdir_in(&path).unwrap();
        let index = scratch.path().join("index");
        let git_owner = ProposalGit {
            state: &state,
            path: &path,
            index: &index,
            guard: &guard,
            permit: None,
            clock: None,
        };
        let actor = Uuid::new_v4();
        let mut input = DiagramProposal {
            operation_id: Uuid::new_v4(),
            branch: "main".into(),
            base: base.clone(),
            path: file.into(),
            expected_blob: Some(blob),
            content: "<mxfile><diagram/></mxfile>".into(),
        };
        let first = git_owner
            .write(&input, "diagrams/proposal", actor, "Fixture")
            .await
            .unwrap();
        assert_eq!(git(&path, &["rev-parse", "refs/heads/main"]), base);
        assert_eq!(git(&path, &["diff", "--name-only", &base, &first.0]), file);
        assert_eq!(
            git(&path, &["show", &format!("{}:{file}", first.0)]),
            input.content
        );
        git(&path, &["update-ref", "refs/heads/main", &first.0]);
        assert_eq!(
            git_owner
                .write(&input, "diagrams/proposal", actor, "Fixture")
                .await
                .unwrap(),
            first
        );
        assert!(
            git_owner
                .write(&input, "diagrams/stale", actor, "Fixture")
                .await
                .is_err()
        );
        input.content = "<mxfile><diagram name=\"different\"/></mxfile>".into();
        assert!(
            git_owner
                .write(&input, "diagrams/proposal", actor, "Fixture")
                .await
                .is_err()
        );
        input.base = first.0;
        input.path = "docs/architecture/new.drawio".into();
        input.expected_blob = None;
        let created = git_owner
            .write(&input, "diagrams/new", actor, "Fixture")
            .await
            .unwrap();
        assert_eq!(
            git(&path, &["diff", "--name-only", &input.base, &created.0]),
            input.path
        );
    }
}
