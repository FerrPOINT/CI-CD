//! Backend-owned build primitive. The existing runner owns admission, spawn and monitoring.
//! Started/partial custody is never permission to rebuild or clean up a possibly live build.
use crate::{
    runner_docker::{Client, ImageBuildCommand, publish_directory},
    runner_workspace::preparation::{self, PreparationSource},
};
use anyhow::{Context, ensure};
use cicd_domain::image_build::{
    ImageBuildSpec, OciCandidateDescriptor, valid_commit, valid_relative_path,
};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};
use uuid::Uuid;

pub(crate) mod workspace_deploy;

const MAX_TREE: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const MAX_FILE: usize = 128 * 1024 * 1024;
const MAX_TOTAL: usize = 2 * 1024 * 1024 * 1024;
const BUILD_LOCK: &str = ".build.lock";
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImageBuildScope {
    pub project_id: Uuid,
    pub pipeline_id: Uuid,
    pub job_id: Uuid,
    pub attempt_id: Uuid,
    pub lease_id: Uuid,
    pub generation: i64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    schema: String,
    scope: ImageBuildScope,
    repository_id: Uuid,
    source_commit: String,
    spec: ImageBuildSpec,
    daemon_id: String,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completion {
    request_sha256: String,
    daemon_id: String,
    descriptor: OciCandidateDescriptor,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupAcknowledgement {
    request_sha256: String,
    completion_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CanceledBuild {
    request_sha256: String,
    build_ref: Option<String>,
}

#[derive(Debug)]
pub(crate) struct CompletedImageBuild {
    pub descriptor: OciCandidateDescriptor,
    pub artifact_root: PathBuf,
    pub artifact_path: PathBuf,
}

pub(crate) struct PreparedImageBuild {
    lock: File,
    client: Client,
    directory: PathBuf,
    intent: Intent,
    request_sha256: String,
    started: bool,
}

impl ImageBuildScope {
    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            [
                self.project_id,
                self.pipeline_id,
                self.job_id,
                self.attempt_id,
                self.lease_id
            ]
            .iter()
            .all(|id| !id.is_nil())
                && self.generation > 0,
            "invalid server-owned build scope"
        );
        Ok(())
    }
}

/// `source` is the existing owner-authorized object-store binding at the exact task SHA.
/// No mutable checkout, artifacts, secret resolution, task permit or job lease is created here.
pub(crate) async fn prepare(
    control_root: &Path,
    source: &PreparationSource,
    scope: ImageBuildScope,
    spec: ImageBuildSpec,
) -> anyhow::Result<PreparedImageBuild> {
    ensure!(
        cfg!(unix),
        "backend image build requires the protected Unix filesystem"
    );
    scope.validate()?;
    spec.validate().map_err(anyhow::Error::msg)?;
    ensure!(
        scope.project_id == source.project_id
            && !source.repository_id.is_nil()
            && valid_commit(&source.source_commit),
        "build source differs from task project/pin"
    );
    ensure!(
        control_root.is_absolute()
            && control_root
                .file_name()
                .is_some_and(|name| name == ".compose-control"),
        "build custody requires the existing backend control root"
    );
    if missing(control_root)? {
        anchored_directory(
            control_root
                .parent()
                .context("control root parent missing")?,
        )?;
        create_directory(control_root)?;
    }
    private_directory(control_root)?;
    ensure!(
        control_root.canonicalize()? == control_root
            && control_root
                .file_name()
                .is_some_and(|name| name == ".compose-control"),
        "build custody must use the backend control root outside job mounts"
    );
    anchored_directory(&source.repository)?;
    ensure!(
        source.repository.canonicalize()? == source.repository
            && !source.repository.starts_with(control_root)
            && !control_root.starts_with(&source.repository),
        "invalid build source/control separation"
    );
    // Reuse task preparation's actual bare/config/exact-pin guards (no hooks, helpers,
    // includes, filters or partial-clone configuration), not a second repository policy.
    preparation::repository_pipeline_config(&source.repository, &source.source_commit).await?;
    let entries = tree_entries(
        &git_read(
            &source.repository,
            &["ls-tree", "-r", "-z", "--full-tree", &source.source_commit],
            MAX_TREE,
        )
        .await?,
    )?;
    require_dockerfile(&entries, &spec)?;

    let directory = control_root.join(format!("image-build-{}", scope.attempt_id.simple()));
    let mut staging = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staging.permissions(fs::Permissions::from_mode(0o700));
    }
    let staging = staging.prefix(".image-prepare-").tempdir_in(
        control_root
            .parent()
            .context("control root parent missing")?,
    )?;
    let docker_config = staging.path().join("docker-config");
    create_directory(&docker_config)?;
    write_new(&docker_config.join("config.json"), b"{\"auths\":{}}", 0o600)?;
    let client = Client::for_image_build(&docker_config).await?;
    let intent = Intent {
        schema: "forge/backend-image-build/v1".into(),
        scope,
        repository_id: source.repository_id,
        source_commit: source.source_commit.clone(),
        spec,
        daemon_id: client.image_build_daemon_id().to_owned(),
    };
    let bytes = serde_json::to_vec(&intent)?;
    ensure!(bytes.len() <= 8192, "build intent exceeds bound");
    let request_sha256 = digest(&bytes);
    write_new(&staging.path().join("intent.json"), &bytes, 0o600)?;
    write_new(&staging.path().join(BUILD_LOCK), &fs::read(BOOT_ID)?, 0o600)?;
    let lock = try_build_lock(staging.path())?.context("new image build custody is busy")?;
    // Publish the lock and its exact attempt together, before exporting any payload.
    publish_directory(staging.path(), &directory)?;
    sync_directory(control_root)?;
    let docker_config = directory.join("docker-config");
    let tree = directory.join("tree");
    create_directory(&tree)?;
    export_objects(&source.repository, &tree, &entries).await?;
    seal_directories(&tree)?;
    // Export may take time; re-observe the actual builder before handing a Command to the runner.
    client.verify_image_build(&docker_config).await?;
    write_new(
        &directory.join("exported.json"),
        request_sha256.as_bytes(),
        0o600,
    )?;
    Ok(PreparedImageBuild {
        lock,
        client,
        directory,
        intent,
        request_sha256,
        started: false,
    })
}

/// MAIN calls this from the existing embedded retry guard before its Compose-only branch.
/// Even a partial directory is retained custody. Process/CLI exit is never a stop proof.
pub(crate) fn retry_unconfirmed(
    control_root: &Path,
    job: Uuid,
    attempt: Uuid,
) -> anyhow::Result<bool> {
    ensure!(
        !job.is_nil() && !attempt.is_nil(),
        "invalid image build retry identity"
    );
    if missing(control_root)? {
        return Ok(false);
    }
    anchored_directory(control_root)?;
    let directory = control_root.join(format!("image-build-{}", attempt.simple()));
    if missing(&directory)? {
        return Ok(false);
    }
    ensure!(cfg!(unix), "image build custody filesystem is unsupported");
    private_directory(control_root)?;
    private_directory(&directory)?;
    let path = directory.join("intent.json");
    if !missing(&path)? {
        let bytes = read_private(&path, 8192)?;
        let intent: Intent = serde_json::from_slice(&bytes)?;
        intent.scope.validate()?;
        intent.spec.validate().map_err(anyhow::Error::msg)?;
        ensure!(
            intent.schema == "forge/backend-image-build/v1"
                && intent.scope.job_id == job
                && intent.scope.attempt_id == attempt,
            "image build retry custody differs from job/attempt"
        );
        let request = digest(&bytes);
        if custody_is_cleaned(&directory, &intent, &request)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn custody_is_cleaned(directory: &Path, intent: &Intent, request: &str) -> anyhow::Result<bool> {
    if canceled_build(directory, request)? {
        return Ok(missing(&directory.join("tree"))? && missing(&directory.join("output"))?);
    }
    cleanup_is_complete(directory, intent, request)
}

fn canceled_build(directory: &Path, request: &str) -> anyhow::Result<bool> {
    let path = directory.join("canceled.json");
    if missing(&path)? {
        return Ok(false);
    }
    let proof: CanceledBuild = serde_json::from_slice(&read_private(&path, 512)?)?;
    ensure!(
        proof.request_sha256 == request && proof.build_ref.as_deref().is_none_or(valid_build_ref),
        "canceled build proof differs from the original attempt"
    );
    Ok(true)
}

fn valid_build_ref(value: &str) -> bool {
    value.len() == 25
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

pub(crate) async fn observe_cancellation(
    root: &Path,
    job: Uuid,
    attempt: Uuid,
    lease: Uuid,
    generation: i64,
) -> anyhow::Result<bool> {
    let directory = root.join(format!("image-build-{}", attempt.simple()));
    if missing(&directory)? {
        return Ok(false);
    }
    private_directory(root)?;
    private_directory(&directory)?;
    let Some(lock) = try_build_lock(&directory)? else {
        return Ok(false);
    };
    let bytes = read_private(&directory.join("intent.json"), 8192)?;
    let intent: Intent = serde_json::from_slice(&bytes)?;
    intent.scope.validate()?;
    intent.spec.validate().map_err(anyhow::Error::msg)?;
    ensure!(
        intent.schema == "forge/backend-image-build/v1"
            && intent.scope.job_id == job
            && intent.scope.attempt_id == attempt
            && intent.scope.lease_id == lease
            && intent.scope.generation == generation,
        "build intent differs from the canceled lease"
    );
    let request = digest(&bytes);
    if !canceled_build(&directory, &request)? {
        let docker_config = directory.join("docker-config");
        // Buildx registers its ref before invoking Solve. A stopped client with
        // no ref could not reach the solver. An existing ref needs terminal history.
        let build_ref = read_build_ref(&directory, &intent)?;
        if build_ref.is_none()
            && !missing(&directory.join("started.json"))?
            && read_private(&directory.join(BUILD_LOCK), 64)? != fs::read(BOOT_ID)?
        {
            // A remote engine can survive a backend host reboot. Buildx's
            // local ref may not have survived that reboot with it.
            return Ok(false);
        }
        if let Some(build_ref) = &build_ref {
            ensure!(
                read_private(&directory.join("started.json"), 64)? == request.as_bytes()
                    && read_private(&directory.join("exported.json"), 64)? == request.as_bytes(),
                "build start/export custody differs from the original attempt"
            );
            let client = Client::for_image_build(&docker_config).await?;
            ensure!(
                client.image_build_daemon_id() == intent.daemon_id,
                "image build daemon changed"
            );
            if !client
                .image_build_ended(&docker_config, build_ref, attempt, &request)
                .await?
            {
                return Ok(false);
            }
        }
        let proof = CanceledBuild {
            request_sha256: request,
            build_ref,
        };
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        serde_json::to_writer(&mut file, &proof)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(directory.join("canceled.json"))?;
        sync_directory(&directory)?;
    }
    let effect = crate::quiescence::enter(false)?;
    tokio::task::spawn_blocking(move || {
        let (_lock, _effect) = (lock, effect);
        cleanup_disposable(&directory)
    })
    .await??;
    Ok(true)
}

fn read_build_ref(directory: &Path, intent: &Intent) -> anyhow::Result<Option<String>> {
    let mut refs = directory.join("docker-config");
    private_directory(&refs)?;
    for component in ["buildx", "refs", "default", "default"] {
        refs.push(component);
        if missing(&refs)? {
            return Ok(None);
        }
        private_directory(&refs)?;
    }
    let mut saved = None;
    for (index, entry) in fs::read_dir(&refs)?.enumerate() {
        ensure!(index < 2, "multiple Buildx references for one attempt");
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().context("invalid Buildx reference")?;
        if let Some((ref_part, suffix)) = name
            .strip_prefix(".tmp-")
            .and_then(|part| part.split_at_checked(25))
            && valid_build_ref(ref_part)
            && (1..=10).contains(&suffix.len())
            && suffix.bytes().all(|byte| byte.is_ascii_digit())
            && entry.file_type()?.is_file()
        {
            // The pinned writer never calls Solve before renaming this temporary file.
            continue;
        }
        ensure!(
            valid_build_ref(name) && saved.is_none(),
            "invalid or repeated Buildx reference"
        );
        saved = Some((name.to_owned(), entry.path()));
    }
    let Some((build_ref, path)) = saved else {
        return Ok(None);
    };
    // Buildx writes a 0644 record inside its 0700 reference directory.
    let local: serde_json::Value = serde_json::from_slice(&read_owned(&path, 8192, false)?)?;
    let context = context_path(directory, &intent.spec);
    ensure!(
        local["LocalPath"].as_str() == context.to_str()
            && local["DockerfilePath"].as_str() == context.join(&intent.spec.dockerfile).to_str(),
        "Buildx reference differs from the original context"
    );
    Ok(Some(build_ref))
}

impl PreparedImageBuild {
    fn verify_intent(&self) -> anyhow::Result<()> {
        private_directory(&self.directory)?;
        ensure!(
            self.directory.canonicalize()? == self.directory,
            "noncanonical build custody"
        );
        let bytes = read_private(&self.directory.join("intent.json"), 8192)?;
        let saved: Intent = serde_json::from_slice(&bytes)?;
        ensure!(
            saved == self.intent && digest(&bytes) == self.request_sha256,
            "build intent changed; Held"
        );
        ensure!(
            read_private(&self.directory.join("exported.json"), 64)?
                == self.request_sha256.as_bytes(),
            "build source export is not sealed; Held"
        );
        Ok(())
    }

    /// Construct only. MAIN must retain its existing task/lease CAS and deadline before spawn.
    pub(crate) fn command(&self) -> anyhow::Result<Command> {
        self.verify_intent()?;
        ensure!(
            !self.started
                && missing(&self.directory.join("started.json"))?
                && missing(&self.directory.join("image-id"))?,
            "build already started; Held"
        );
        let context = context_path(&self.directory, &self.intent.spec);
        let dockerfile = context.join(&self.intent.spec.dockerfile);
        let mut command = self.client.image_build_command(ImageBuildCommand {
            spec: &self.intent.spec,
            context: &context,
            dockerfile: &dockerfile,
            iid_file: &self.directory.join("image-id"),
            docker_config: &self.directory.join("docker-config"),
            source_commit: &self.intent.source_commit,
            attempt: self.intent.scope.attempt_id,
            request_sha256: &self.request_sha256,
        })?;
        // Docker forwards this file to the plugin. Pass it at EOF so it
        // carries the lock and offers no stdin to the build itself.
        let mut stdin = self.lock.try_clone()?;
        stdin.seek(SeekFrom::End(0))?;
        command.stdin(Stdio::from(stdin));
        Ok(command)
    }

    /// Call after the task attempt claims submission and the live lease check, just before spawn.
    /// A spawn error/crash after this fsync is Unknown/Held, not permission to retry.
    pub(crate) fn mark_started(&mut self) -> anyhow::Result<()> {
        self.verify_intent()?;
        ensure!(!self.started, "build already started; Held");
        write_new(
            &self.directory.join("started.json"),
            self.request_sha256.as_bytes(),
            0o600,
        )?;
        self.started = true;
        Ok(())
    }

    /// ONLY after MAIN has durably acknowledged the exact DB job/attempt/lease completion.
    /// This is not a DB acknowledgement writer. Unknown builds have no valid completion proof.
    pub(crate) fn acknowledge_and_cleanup(&self) -> anyhow::Result<()> {
        self.verify_intent()?;
        acknowledge_cleanup(&self.directory, &self.intent, &self.request_sha256)
    }

    /// Observe output only after a successful client exit. The caller still
    /// owns authorization, publication and database completion.
    pub(crate) async fn complete_success(&self) -> anyhow::Result<CompletedImageBuild> {
        self.verify_intent()?;
        ensure!(
            self.started
                && read_private(&self.directory.join("started.json"), 64)?
                    == self.request_sha256.as_bytes(),
            "build has no started custody"
        );
        // Docker writes iidfile using its own umask; the containing control directory is private.
        let image = String::from_utf8(read_owned(&self.directory.join("image-id"), 80, false)?)?;
        let image = image.trim();
        self.client
            .inspect_built_image(
                &self.directory.join("docker-config"),
                image,
                &self.intent.source_commit,
                self.intent.scope.attempt_id,
                &self.request_sha256,
            )
            .await?;
        let descriptor = OciCandidateDescriptor::new(
            image.into(),
            self.intent.source_commit.clone(),
            self.intent.spec.readable_schema_versions.clone(),
        )
        .map_err(anyhow::Error::msg)?;
        let output = self.directory.join("output");
        if missing(&output)? {
            create_directory(&output)?;
        }
        private_directory(&output)?;
        let artifact_path = output.join(&self.intent.spec.descriptor_artifact);
        create_parents(&output, Path::new(&self.intent.spec.descriptor_artifact))?;
        // Create-new only. A repeated completion may read identical saved bytes, never replace them.
        let bytes = serde_json::to_vec(&descriptor)?;
        if missing(&artifact_path)? {
            write_new(&artifact_path, &bytes, 0o600)?;
        } else {
            ensure!(
                read_private(&artifact_path, 4096)? == bytes,
                "descriptor publication differs; Held"
            );
        }
        let proof = serde_json::to_vec(&Completion {
            request_sha256: self.request_sha256.clone(),
            daemon_id: self.intent.daemon_id.clone(),
            descriptor: descriptor.clone(),
        })?;
        let marker = self.directory.join("completed.json");
        if missing(&marker)? {
            write_new(&marker, &proof, 0o600)?;
        } else {
            ensure!(
                read_private(&marker, 8192)? == proof,
                "build completion custody differs; Held"
            );
        }
        Ok(CompletedImageBuild {
            descriptor,
            artifact_root: output,
            artifact_path,
        })
    }
}

fn cleanup_acknowledgement(
    directory: &Path,
    intent: &Intent,
    request_sha256: &str,
) -> anyhow::Result<Vec<u8>> {
    ensure!(
        read_private(&directory.join("started.json"), 64)? == request_sha256.as_bytes()
            && read_private(&directory.join("exported.json"), 64)? == request_sha256.as_bytes(),
        "build completion has no exact start/export custody"
    );
    let bytes = read_private(&directory.join("completed.json"), 8192)?;
    let completion: Completion = serde_json::from_slice(&bytes)?;
    completion
        .descriptor
        .validate()
        .map_err(anyhow::Error::msg)?;
    ensure!(
        serde_json::to_vec(&completion)? == bytes
            && completion.request_sha256 == request_sha256
            && completion.daemon_id == intent.daemon_id
            && completion.descriptor.source_commit == intent.source_commit
            && completion.descriptor.readable_schema_versions
                == intent.spec.readable_schema_versions,
        "saved build completion differs from exact intent"
    );
    let image = String::from_utf8(read_owned(&directory.join("image-id"), 80, false)?)?;
    ensure!(
        completion.descriptor.image_id == image.trim(),
        "saved build completion image differs"
    );
    Ok(serde_json::to_vec(&CleanupAcknowledgement {
        request_sha256: request_sha256.into(),
        completion_sha256: digest(&bytes),
    })?)
}

fn cleanup_is_complete(
    directory: &Path,
    intent: &Intent,
    request_sha256: &str,
) -> anyhow::Result<bool> {
    let ack = directory.join("acknowledged.json");
    let cleaned = directory.join("cleaned.json");
    if missing(&ack)? {
        ensure!(
            missing(&cleaned)?,
            "cleaned build custody lacks acknowledgement"
        );
        return Ok(false);
    }
    let expected = cleanup_acknowledgement(directory, intent, request_sha256)?;
    ensure!(
        read_private(&ack, 1024)? == expected,
        "build acknowledgement differs"
    );
    if missing(&cleaned)? {
        return Ok(false);
    }
    ensure!(
        read_private(&cleaned, 1024)? == expected
            && missing(&directory.join("tree"))?
            && missing(&directory.join("output"))?,
        "build cleaned custody differs or disposable files reappeared"
    );
    Ok(true)
}

fn acknowledge_cleanup(
    directory: &Path,
    intent: &Intent,
    request_sha256: &str,
) -> anyhow::Result<()> {
    private_directory(directory)?;
    ensure!(
        directory.canonicalize()? == directory
            && directory
                .file_name()
                .is_some_and(|name| name
                    == format!("image-build-{}", intent.scope.attempt_id.simple()).as_str()),
        "cleanup path differs from exact owned attempt"
    );
    if cleanup_is_complete(directory, intent, request_sha256)? {
        return Ok(());
    }
    let proof = cleanup_acknowledgement(directory, intent, request_sha256)?;
    let ack = directory.join("acknowledged.json");
    if missing(&ack)? {
        write_new(&ack, &proof, 0o600)?;
    } else {
        ensure!(
            read_private(&ack, 1024)? == proof,
            "build acknowledgement differs"
        );
    }
    cleanup_disposable(directory)?;
    write_new(&directory.join("cleaned.json"), &proof, 0o600)?;
    Ok(())
}

fn cleanup_disposable(directory: &Path) -> anyhow::Result<()> {
    let paths = [directory.join("tree"), directory.join("output")];
    let mut entries = 0usize;
    // Validate the complete exact write-set before deleting either target.
    for path in &paths {
        if !missing(path)? {
            verify_disposable(directory, path, 0, &mut entries)?;
        }
    }
    for path in &paths {
        if !missing(path)? {
            ensure!(
                path.canonicalize()? == *path && path.parent() == Some(directory),
                "cleanup target changed"
            );
            fs::remove_dir_all(path)?;
        }
    }
    sync_directory(directory)?;
    Ok(())
}

fn verify_disposable(
    root: &Path,
    path: &Path,
    depth: usize,
    entries: &mut usize,
) -> anyhow::Result<()> {
    *entries += 1;
    ensure!(
        *entries <= MAX_FILES * 65 + 128
            && depth <= 65
            && path.starts_with(root)
            && path != root
            && path.canonicalize()? == path,
        "disposable build subtree exceeds owned boundary"
    );
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        !metadata.file_type().is_symlink() && (metadata.is_dir() || metadata.is_file()),
        "linked/special disposable build file denied"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            metadata.dev() == fs::metadata(root)?.dev()
                && metadata.uid() == unsafe { libc::geteuid() }
                && (metadata.is_dir() || metadata.nlink() == 1),
            "foreign/linked disposable build file denied"
        );
    }
    if metadata.is_dir() {
        for item in fs::read_dir(path)? {
            verify_disposable(root, &item?.path(), depth + 1, entries)?;
        }
    }
    Ok(())
}

fn context_path(directory: &Path, spec: &ImageBuildSpec) -> PathBuf {
    let tree = directory.join("tree");
    if spec.context == "." {
        tree
    } else {
        tree.join(&spec.context)
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct TreeEntry {
    path: String,
    oid: String,
    executable: bool,
}

fn excluded_source_path(path: &str) -> bool {
    path.split('/').any(|part| {
        let name = part.to_ascii_lowercase();
        matches!(
            name.as_str(),
            ".git"
                | ".local"
                | "target"
                | "node_modules"
                | ".venv"
                | "venv"
                | ".cache"
                | "__pycache__"
                | "backups"
                | "credentials"
                | "secrets"
                | ".ssh"
                | ".aws"
                | ".kube"
                | ".env"
                | "id_rsa"
                | "id_ed25519"
        ) || (name.starts_with(".env.")
            && !matches!(
                name.as_str(),
                ".env.example" | ".env.sample" | ".env.template"
            ))
            || name.ends_with(".key")
            || name.ends_with(".p12")
            || name.ends_with(".pfx")
    })
}

fn tree_entries(bytes: &[u8]) -> anyhow::Result<Vec<TreeEntry>> {
    ensure!(
        !bytes.is_empty() && bytes.last() == Some(&0) && bytes.len() <= MAX_TREE,
        "missing/truncated source inventory"
    );
    let mut entries = Vec::new();
    let mut paths = BTreeSet::new();
    for raw in bytes[..bytes.len() - 1].split(|b| *b == 0) {
        let (header, path) = std::str::from_utf8(raw)?
            .split_once('\t')
            .context("invalid Git tree record")?;
        let fields: Vec<_> = header.split(' ').collect();
        ensure!(
            fields.len() == 3
                && matches!(fields[0], "100644" | "100755")
                && fields[1] == "blob"
                && valid_commit(fields[2]),
            "symlink/gitlink/invalid source object denied"
        );
        ensure!(
            valid_relative_path(path, false)
                && path.split('/').count() <= 64
                && !excluded_source_path(path)
                && paths.insert(path.to_owned()),
            "unsafe/secret/cache source path denied"
        );
        entries.push(TreeEntry {
            path: path.into(),
            oid: fields[2].into(),
            executable: fields[0] == "100755",
        });
        ensure!(
            entries.len() <= MAX_FILES,
            "source inventory exceeds file bound"
        );
    }
    Ok(entries)
}

fn require_dockerfile(entries: &[TreeEntry], spec: &ImageBuildSpec) -> anyhow::Result<()> {
    let path = if spec.context == "." {
        spec.dockerfile.clone()
    } else {
        format!("{}/{}", spec.context, spec.dockerfile)
    };
    ensure!(
        entries.iter().any(|entry| entry.path == path),
        "Dockerfile is absent from sealed context"
    );
    Ok(())
}

fn git_command(repository: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.allow=never",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .arg("--git-dir")
        .arg(repository)
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
}

async fn git_read(repository: &Path, args: &[&str], bound: usize) -> anyhow::Result<Vec<u8>> {
    let mut child = git_command(repository)
        .args(args)
        .stdin(Stdio::null())
        .spawn()?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .context("Git stdout missing")?
            .take(bound as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() <= bound && child.wait().await?.success(),
            "sealed Git read failed"
        );
        Ok::<_, anyhow::Error>(bytes)
    })
    .await;
    match result {
        Ok(Ok(bytes)) => Ok(bytes),
        _ => {
            let _ = child.kill().await;
            anyhow::bail!("sealed Git read unavailable")
        }
    }
}

async fn export_objects(
    repository: &Path,
    root: &Path,
    entries: &[TreeEntry],
) -> anyhow::Result<()> {
    let mut child = git_command(repository)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .spawn()?;
    let result = tokio::time::timeout(Duration::from_secs(300), async {
        let mut input = child.stdin.take().context("Git object input missing")?;
        let mut output = BufReader::new(child.stdout.take().context("Git object output missing")?);
        let mut total = 0usize;
        for entry in entries {
            input
                .write_all(format!("{}\n", entry.oid).as_bytes())
                .await?;
            let mut header = Vec::new();
            output.read_until(b'\n', &mut header).await?;
            let length = blob_length(&header, &entry.oid)?;
            total = total.checked_add(length).context("source size overflow")?;
            ensure!(total <= MAX_TOTAL, "source export exceeds total bound");
            let mut bytes = vec![0; length];
            output.read_exact(&mut bytes).await?;
            ensure!(
                output.read_u8().await? == b'\n',
                "truncated Git object boundary"
            );
            verify_blob(&bytes, &entry.oid)?;
            create_parents(root, Path::new(&entry.path))?;
            write_new(
                &root.join(&entry.path),
                &bytes,
                if entry.executable { 0o755 } else { 0o644 },
            )?;
        }
        drop(input);
        ensure!(child.wait().await?.success(), "Git export did not complete");
        Ok::<(), anyhow::Error>(())
    })
    .await;
    match result {
        Ok(Ok(())) => Ok(()),
        _ => {
            let _ = child.kill().await;
            anyhow::bail!("source export incomplete; custody retained")
        }
    }
}

fn blob_length(header: &[u8], oid: &str) -> anyhow::Result<usize> {
    ensure!(
        header.len() <= 128 && header.last() == Some(&b'\n'),
        "invalid Git blob header"
    );
    let fields: Vec<_> = std::str::from_utf8(&header[..header.len() - 1])?
        .split(' ')
        .collect();
    ensure!(
        fields.len() == 3 && fields[0] == oid && fields[1] == "blob",
        "Git blob identity differs"
    );
    let length: usize = fields[2].parse()?;
    ensure!(
        length <= MAX_FILE && length.to_string() == fields[2],
        "invalid/bounded Git blob size"
    );
    Ok(length)
}

fn verify_blob(bytes: &[u8], oid: &str) -> anyhow::Result<()> {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", bytes.len()).as_bytes());
    hash.update(bytes);
    ensure!(
        format!("{:x}", hash.finalize()) == oid,
        "source blob differs from exact Git object"
    );
    Ok(())
}

fn anchored_directory(path: &Path) -> anyhow::Result<()> {
    ensure!(path.is_absolute(), "absolute protected path required");
    for ancestor in path.ancestors() {
        let metadata = fs::symlink_metadata(ancestor)?;
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "linked/non-directory ancestor denied"
        );
    }
    Ok(())
}

fn private_directory(path: &Path) -> anyhow::Result<()> {
    anchored_directory(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(path)?;
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0,
            "build control directory is not private"
        );
    }
    Ok(())
}

fn create_directory(path: &Path) -> anyhow::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    sync_directory(path.parent().context("directory parent missing")?)?;
    Ok(())
}

fn missing(path: &Path) -> anyhow::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn create_parents(root: &Path, path: &Path) -> anyhow::Result<()> {
    let mut directory = root.to_path_buf();
    for component in path
        .parent()
        .context("relative file parent missing")?
        .components()
    {
        ensure!(
            matches!(component, std::path::Component::Normal(_)),
            "unsafe output parent"
        );
        directory.push(component);
        if missing(&directory)? {
            create_directory(&directory)?;
        }
        private_directory(&directory)?;
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    private_directory(path.parent().context("file parent missing")?)?;
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    file.sync_all()?;
    sync_directory(path.parent().context("file parent missing")?)?;
    Ok(())
}

fn read_private(path: &Path, bound: usize) -> anyhow::Result<Vec<u8>> {
    read_owned(path, bound, true)
}

fn read_owned(path: &Path, bound: usize, private_mode: bool) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_owned(path, bound, private_mode)?
        .take(bound as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= bound, "build custody exceeds bound");
    Ok(bytes)
}

fn open_owned(path: &Path, bound: usize, private_mode: bool) -> anyhow::Result<File> {
    private_directory(path.parent().context("file parent missing")?)?;
    let before = fs::symlink_metadata(path)?;
    ensure!(
        before.is_file() && !before.file_type().is_symlink() && before.len() <= bound as u64,
        "invalid build custody file"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    let after = file.metadata()?;
    ensure!(
        after.is_file() && after.len() <= bound as u64,
        "invalid opened custody file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            after.dev() == before.dev()
                && after.ino() == before.ino()
                && after.nlink() == 1
                && after.uid() == unsafe { libc::geteuid() }
                && (!private_mode || after.mode() & 0o077 == 0),
            "linked/non-private build custody file"
        );
    }
    #[cfg(not(unix))]
    let _ = private_mode;
    Ok(file)
}

fn try_build_lock(directory: &Path) -> anyhow::Result<Option<File>> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let file = open_owned(&directory.join(BUILD_LOCK), 64, true)?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(file));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        Err(error.into())
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        anyhow::bail!("image build custody requires Unix file locking")
    }
}

fn sync_directory(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn seal_directories(path: &Path) -> anyhow::Result<()> {
    for item in fs::read_dir(path)? {
        let item = item?;
        if item.file_type()?.is_dir() {
            seal_directories(&item.path())?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Preserve normal Git checkout directory modes for Docker COPY/non-root application users.
        // The containing attempt/control directories remain 0700 and are never mounted into jobs.
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    sync_directory(path)
}

/// Kubernetes uses the same authenticated bare-source guards and bounded sealed exporter.
pub(crate) async fn export_kubernetes_source(
    source: &PreparationSource,
    spec: &ImageBuildSpec,
    workspace: &Path,
) -> anyhow::Result<()> {
    spec.validate().map_err(anyhow::Error::msg)?;
    preparation::repository_pipeline_config(&source.repository, &source.source_commit).await?;
    let entries = tree_entries(
        &git_read(
            &source.repository,
            &["ls-tree", "-r", "-z", "--full-tree", &source.source_commit],
            MAX_TREE,
        )
        .await?,
    )?;
    require_dockerfile(&entries, spec)?;
    let output = workspace.join("source");
    create_directory(&output)?;
    export_objects(&source.repository, &output, &entries).await?;
    seal_directories(&output)?;
    let metadata = workspace.join("build-output");
    create_directory(&metadata)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(metadata, fs::Permissions::from_mode(0o770))?;
    }
    Ok(())
}

/// Read-only backup closure; no Engine calls or inferred stop from process/lease expiry.
pub(crate) fn quiescence_idle(directory: &Path) -> anyhow::Result<()> {
    private_directory(directory)?;
    let bytes = read_private(&directory.join("intent.json"), 8192)?;
    let intent: Intent = serde_json::from_slice(&bytes)?;
    intent.scope.validate()?;
    ensure!(
        intent.schema == "forge/backend-image-build/v1"
            && custody_is_cleaned(directory, &intent, &digest(&bytes))?,
        "image-build custody remains unresolved"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_retry_without_image_custody_does_not_require_image_build_permissions() {
        let root =
            std::env::temp_dir().join(format!("forge-legacy-image-retry-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let job = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let result = (|| -> anyhow::Result<()> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
            }
            assert!(!retry_unconfirmed(&root, job, attempt)?);
            let directory = root.join(format!("image-build-{}", attempt.simple()));
            fs::create_dir(&directory)?;
            assert!(retry_unconfirmed(&root, job, attempt).is_err());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
                assert!(retry_unconfirmed(&root, job, attempt)?);
                let link = root.with_extension("link");
                std::os::unix::fs::symlink(&root, &link)?;
                assert!(retry_unconfirmed(&link, job, Uuid::new_v4()).is_err());
                fs::remove_file(link)?;
            }
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    fn tree(path: &str, mode: &str) -> Vec<u8> {
        format!("{mode} blob {}\t{path}\0", "a".repeat(40)).into_bytes()
    }

    #[cfg(unix)]
    fn synthetic_intent(job: Uuid, attempt: Uuid) -> Intent {
        Intent {
            schema: "forge/backend-image-build/v1".into(),
            scope: ImageBuildScope {
                project_id: Uuid::new_v4(),
                pipeline_id: Uuid::new_v4(),
                job_id: job,
                attempt_id: attempt,
                lease_id: Uuid::new_v4(),
                generation: 1,
            },
            repository_id: Uuid::new_v4(),
            source_commit: "a".repeat(40),
            spec: ImageBuildSpec {
                context: ".".into(),
                dockerfile: "Dockerfile".into(),
                target: None,
                descriptor_artifact: "candidate.json".into(),
                readable_schema_versions: vec![1],
            },
            daemon_id: "fixture-daemon-not-live".into(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_before_buildx_registration_waits_for_client_and_cleans_context()
    -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        for started in [false, true] {
            let job = Uuid::new_v4();
            let attempt = Uuid::new_v4();
            let directory = root
                .path()
                .join(format!("image-build-{}", attempt.simple()));
            create_directory(&directory)?;
            create_directory(&directory.join("docker-config"))?;
            create_directory(&directory.join("tree"))?;
            write_new(&directory.join("tree/Dockerfile"), b"FROM scratch", 0o644)?;
            let intent = synthetic_intent(job, attempt);
            let bytes = serde_json::to_vec(&intent)?;
            let hash = digest(&bytes);
            write_new(&directory.join("intent.json"), &bytes, 0o600)?;
            write_new(&directory.join(BUILD_LOCK), &fs::read(BOOT_ID)?, 0o600)?;
            if started {
                write_new(&directory.join("exported.json"), hash.as_bytes(), 0o600)?;
                write_new(&directory.join("started.json"), hash.as_bytes(), 0o600)?;
                let refs = directory.join("docker-config/buildx/refs/default/default");
                for ancestor in refs
                    .ancestors()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    create_directory(ancestor)?;
                }
                write_new(&refs.join(format!(".tmp-{}1", "a".repeat(25))), b"{", 0o600)?;
            }
            let lock = try_build_lock(&directory)?.context("expected available lock")?;
            let child_lock = lock.try_clone()?;
            drop(lock);
            let observe =
                || observe_cancellation(root.path(), job, attempt, intent.scope.lease_id, 1);
            assert!(!observe().await?);
            assert!(retry_unconfirmed(root.path(), job, attempt)?);
            assert!(directory.join("tree/Dockerfile").is_file());
            drop(child_lock);
            if started {
                fs::write(directory.join(BUILD_LOCK), b"previous boot")?;
                assert!(!observe().await?);
                assert!(directory.join("tree/Dockerfile").is_file());
                fs::write(directory.join(BUILD_LOCK), fs::read(BOOT_ID)?)?;
            }

            // A torn temporary receipt is invisible to readers of the published path.
            let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
            temporary.write_all(b"{\"request_sha256\":")?;
            assert!(!canceled_build(&directory, &hash)?);
            assert!(observe().await?);
            assert!(canceled_build(&directory, &hash)?);
            assert!(!directory.join("tree").exists());
            assert!(!retry_unconfirmed(root.path(), job, attempt)?);
            quiescence_idle(&directory)?;
            let proof = read_private(&directory.join("canceled.json"), 512)?;
            assert!(observe().await?);
            assert_eq!(read_private(&directory.join("canceled.json"), 512)?, proof);
        }
        Ok(())
    }

    #[cfg(unix)]
    fn synthetic_completed_custody(
        root: &Path,
        job: Uuid,
        attempt: Uuid,
    ) -> anyhow::Result<(PathBuf, Intent, String)> {
        let directory = root.join(format!("image-build-{}", attempt.simple()));
        create_directory(&directory)?;
        let intent = synthetic_intent(job, attempt);
        let bytes = serde_json::to_vec(&intent)?;
        let hash = digest(&bytes);
        write_new(&directory.join("intent.json"), &bytes, 0o600)?;
        write_new(&directory.join("exported.json"), hash.as_bytes(), 0o600)?;
        write_new(&directory.join("started.json"), hash.as_bytes(), 0o600)?;
        let image = format!("sha256:{}", "b".repeat(64));
        write_new(&directory.join("image-id"), image.as_bytes(), 0o644)?;
        let descriptor = OciCandidateDescriptor::new(image, intent.source_commit.clone(), vec![1])
            .map_err(anyhow::Error::msg)?;
        write_new(
            &directory.join("completed.json"),
            &serde_json::to_vec(&Completion {
                request_sha256: hash.clone(),
                daemon_id: intent.daemon_id.clone(),
                descriptor: descriptor.clone(),
            })?,
            0o600,
        )?;
        create_directory(&directory.join("tree"))?;
        write_new(&directory.join("tree/Dockerfile"), b"FROM scratch", 0o644)?;
        seal_directories(&directory.join("tree"))?;
        create_directory(&directory.join("output"))?;
        write_new(
            &directory.join("output/candidate.json"),
            &serde_json::to_vec(&descriptor)?,
            0o600,
        )?;
        Ok((directory, intent, hash))
    }

    #[cfg(unix)]
    #[test]
    fn image_build_cleanup_ack_preserves_proof_and_only_then_releases_retry_hold() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("forge-image-build-ack-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let job = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let result = (|| -> anyhow::Result<()> {
            let (directory, intent, hash) = synthetic_completed_custody(&root, job, attempt)?;
            assert!(retry_unconfirmed(&root, job, attempt)?);
            let completed = read_private(&directory.join("completed.json"), 8192)?;
            acknowledge_cleanup(&directory, &intent, &hash)?;
            assert!(missing(&directory.join("tree"))? && missing(&directory.join("output"))?);
            assert_eq!(
                read_private(&directory.join("completed.json"), 8192)?,
                completed
            );
            assert_eq!(
                read_private(&directory.join("intent.json"), 8192)?,
                serde_json::to_vec(&intent)?
            );
            assert!(!retry_unconfirmed(&root, job, attempt)?);
            let inode = fs::metadata(directory.join("acknowledged.json"))?.ino();
            acknowledge_cleanup(&directory, &intent, &hash)?;
            assert_eq!(
                fs::metadata(directory.join("acknowledged.json"))?.ino(),
                inode
            );
            let cleaned = directory.join("cleaned.json");
            let cleaned_bytes = read_private(&cleaned, 1024)?;
            fs::write(&cleaned, b"{}")?;
            assert!(retry_unconfirmed(&root, job, attempt).is_err());
            fs::write(&cleaned, &cleaned_bytes)?;
            create_directory(&directory.join("tree"))?;
            assert!(retry_unconfirmed(&root, job, attempt).is_err());
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn image_build_cleanup_missing_or_changed_proof_never_deletes_disposable_bytes() {
        let root =
            std::env::temp_dir().join(format!("forge-image-build-bad-ack-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let result = (|| -> anyhow::Result<()> {
            let (directory, intent, hash) =
                synthetic_completed_custody(&root, Uuid::new_v4(), Uuid::new_v4())?;
            let path = directory.join("completed.json");
            let bytes = read_private(&path, 8192)?;
            fs::remove_file(&path)?;
            assert!(acknowledge_cleanup(&directory, &intent, &hash).is_err());
            assert!(missing(&directory.join("acknowledged.json"))?);
            let mut wrong: Completion = serde_json::from_slice(&bytes)?;
            wrong.descriptor.source_commit = "c".repeat(40);
            write_new(&path, &serde_json::to_vec(&wrong)?, 0o600)?;
            assert!(acknowledge_cleanup(&directory, &intent, &hash).is_err());
            assert!(
                !missing(&directory.join("tree/Dockerfile"))?
                    && !missing(&directory.join("output/candidate.json"))?
            );
            assert!(
                missing(&directory.join("acknowledged.json"))?
                    && missing(&directory.join("cleaned.json"))?
            );
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn image_build_cleanup_rejects_foreign_links_and_incomplete_ack_stays_held() {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("forge-image-build-link-ack-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let job = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let result = (|| -> anyhow::Result<()> {
            let (directory, intent, hash) = synthetic_completed_custody(&root, job, attempt)?;
            let outside = root.join("outside-owned-synthetic");
            write_new(&outside, b"untouched", 0o600)?;
            symlink(&outside, directory.join("output/foreign-link"))?;
            assert!(acknowledge_cleanup(&directory, &intent, &hash).is_err());
            assert_eq!(read_private(&outside, 32)?, b"untouched");
            assert!(!missing(&directory.join("tree/Dockerfile"))?);
            assert!(
                missing(&directory.join("cleaned.json"))?
                    && retry_unconfirmed(&root, job, attempt)?
            );
            fs::remove_file(directory.join("output/foreign-link"))?;
            fs::hard_link(&outside, directory.join("output/foreign-hardlink"))?;
            assert!(acknowledge_cleanup(&directory, &intent, &hash).is_err());
            assert!(!missing(&directory.join("tree/Dockerfile"))?);
            fs::remove_file(directory.join("output/foreign-hardlink"))?;
            acknowledge_cleanup(&directory, &intent, &hash)?;
            assert!(!retry_unconfirmed(&root, job, attempt)?);
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[cfg(unix)]
    fn loose_object(repository: &Path, kind: &str, bytes: &[u8]) -> anyhow::Result<String> {
        let mut object = format!("{kind} {}\0", bytes.len()).into_bytes();
        object.extend_from_slice(bytes);
        let oid = format!("{:x}", Sha1::digest(&object));
        let directory = repository.join("objects").join(&oid[..2]);
        if missing(&directory)? {
            create_directory(&directory)?;
        }
        let mut compressor =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        compressor.write_all(&object)?;
        write_new(&directory.join(&oid[2..]), &compressor.finish()?, 0o600)?;
        Ok(oid)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn image_build_exports_exact_git_objects_not_mutable_checkout_or_artifacts() {
        let root =
            std::env::temp_dir().join(format!("forge-image-build-export-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let result = async {
            let repository = root.join("source.git");
            create_directory(&repository)?;
            for name in ["objects", "refs"] { create_directory(&repository.join(name))?; }
            write_new(&repository.join("HEAD"), b"ref: refs/heads/main\n", 0o600)?;
            write_new(&repository.join("config"), b"[core]\nrepositoryformatversion = 0\nfilemode = true\nbare = true\n", 0o600)?;
            let dockerfile = b"FROM scratch\n";
            let pipeline = b"version: 1\njobs: {}\n";
            let dockerfile_oid = loose_object(&repository, "blob", dockerfile)?;
            let config_oid = loose_object(&repository, "blob", pipeline)?;
            let mut raw_tree = Vec::new();
            for (name, oid) in [(".forge-ci.yml", config_oid), ("Dockerfile", dockerfile_oid)] {
                raw_tree.extend_from_slice(format!("100644 {name}\0").as_bytes());
                for index in (0..40).step_by(2) { raw_tree.push(u8::from_str_radix(&oid[index..index+2], 16)?); }
            }
            let tree_oid = loose_object(&repository, "tree", &raw_tree)?;
            let commit = loose_object(&repository, "commit", format!("tree {tree_oid}\nauthor Fixture <fixture@example.invalid> 0 +0000\ncommitter Fixture <fixture@example.invalid> 0 +0000\n\nsealed\n").as_bytes())?;
            let mutable = root.join("mutable-worktree");
            create_directory(&mutable)?;
            write_new(&mutable.join("Dockerfile"), b"not the pinned source", 0o600)?;
            write_new(&mutable.join(".env"), b"synthetic-not-exported", 0o600)?;
            assert_eq!(preparation::repository_pipeline_config(&repository, &commit).await?, pipeline);
            let entries = tree_entries(&git_read(&repository, &["ls-tree", "-r", "-z", "--full-tree", &commit], MAX_TREE).await?)?;
            let export = root.join("export");
            create_directory(&export)?;
            export_objects(&repository, &export, &entries).await?;
            seal_directories(&export)?;
            assert_eq!(fs::read(export.join("Dockerfile"))?, dockerfile);
            assert_eq!(fs::read(export.join(".forge-ci.yml"))?, pipeline);
            assert_eq!(fs::read_dir(&export)?.count(), 2);
            assert!(missing(&export.join(".env"))? && missing(&export.join(".git"))?);
            Ok::<(), anyhow::Error>(())
        }.await;
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[test]
    fn image_build_source_inventory_rejects_links_traversal_and_secret_cache() {
        for path in [
            "../Dockerfile",
            "a/../../b",
            "/Dockerfile",
            ".git/config",
            ".env",
            "x/.env.production",
            "node_modules/a",
            "target/a",
            ".local/key",
            "secrets/a",
            "x/server.key",
        ] {
            assert!(tree_entries(&tree(path, "100644")).is_err());
        }
        for mode in ["120000", "160000", "040000"] {
            assert!(tree_entries(&tree("Dockerfile", mode)).is_err());
        }
        assert!(tree_entries(&tree(".env.example", "100644")).is_ok());
        assert!(tree_entries(&tree("src/main.rs", "100755")).unwrap()[0].executable);
        let mut duplicate = tree("Dockerfile", "100644");
        duplicate.extend(tree("Dockerfile", "100644"));
        assert!(tree_entries(&duplicate).is_err());
        assert!(tree_entries(b"truncated").is_err());
    }

    #[test]
    fn image_build_export_checks_actual_git_blob_bytes_and_header() {
        let oid = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
        assert!(verify_blob(b"", oid).is_ok());
        assert!(verify_blob(b"changed", oid).is_err());
        assert_eq!(
            blob_length(format!("{oid} blob 0\n").as_bytes(), oid).unwrap(),
            0
        );
        for suffix in [
            "tree 0\n",
            "blob 00\n",
            "blob -1\n",
            "blob 134217729\n",
            "missing\n",
        ] {
            assert!(blob_length(format!("{oid} {suffix}").as_bytes(), oid).is_err());
        }
        assert!(blob_length(format!("{} blob 0\n", "b".repeat(40)).as_bytes(), oid).is_err());
    }

    #[test]
    fn image_build_dockerfile_is_relative_inside_sealed_context() {
        let spec = ImageBuildSpec {
            context: "app".into(),
            dockerfile: "docker/Dockerfile".into(),
            target: Some("release".into()),
            descriptor_artifact: "delivery/candidate.json".into(),
            readable_schema_versions: vec![1],
        };
        assert!(
            require_dockerfile(
                &tree_entries(&tree("app/docker/Dockerfile", "100644")).unwrap(),
                &spec
            )
            .is_ok()
        );
        assert!(
            require_dockerfile(
                &tree_entries(&tree("docker/Dockerfile", "100644")).unwrap(),
                &spec
            )
            .is_err()
        );
        assert_eq!(
            context_path(Path::new("/control"), &spec),
            Path::new("/control/tree/app")
        );
    }

    #[test]
    fn image_build_server_scope_has_no_nil_or_unfenced_attempt() {
        let valid = ImageBuildScope {
            project_id: Uuid::new_v4(),
            pipeline_id: Uuid::new_v4(),
            job_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            lease_id: Uuid::new_v4(),
            generation: 1,
        };
        assert!(valid.validate().is_ok());
        for field in [
            "project_id",
            "pipeline_id",
            "job_id",
            "attempt_id",
            "lease_id",
        ] {
            let mut value = serde_json::to_value(&valid).unwrap();
            value[field] = serde_json::json!(Uuid::nil());
            assert!(
                serde_json::from_value::<ImageBuildScope>(value)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        let mut wrong = valid;
        wrong.generation = 0;
        assert!(wrong.validate().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn image_build_export_preserves_copy_modes_but_parent_control_stays_private() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("forge-image-build-mode-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let result = (|| -> anyhow::Result<()> {
            let tree = root.join("tree");
            create_directory(&tree)?;
            write_new(&tree.join("Dockerfile"), b"FROM scratch", 0o644)?;
            write_new(&tree.join("entrypoint"), b"#!/bin/sh\n", 0o755)?;
            seal_directories(&tree)?;
            assert_eq!(fs::metadata(&tree)?.mode() & 0o777, 0o755);
            assert_eq!(fs::metadata(tree.join("Dockerfile"))?.mode() & 0o777, 0o644);
            assert_eq!(fs::metadata(tree.join("entrypoint"))?.mode() & 0o777, 0o755);
            assert_eq!(fs::metadata(&root)?.mode() & 0o777, 0o700);
            // A Docker-created iidfile may be 0644 inside this private parent, but never a hardlink.
            write_new(&root.join("image-id"), b"sha256:nonsecret", 0o644)?;
            assert!(read_private(&root.join("image-id"), 80).is_err());
            assert_eq!(
                read_owned(&root.join("image-id"), 80, false)?,
                b"sha256:nonsecret"
            );
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn image_build_retry_retains_partial_started_completed_and_foreign_custody() {
        let root = std::env::temp_dir().join(format!("forge-image-build-retry-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let job = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let result = (|| -> anyhow::Result<()> {
            assert!(!retry_unconfirmed(&root, job, attempt)?);
            let directory = root.join(format!("image-build-{}", attempt.simple()));
            create_directory(&directory)?;
            assert!(retry_unconfirmed(&root, job, attempt)?);
            let intent = Intent {
                schema: "forge/backend-image-build/v1".into(),
                scope: ImageBuildScope {
                    project_id: Uuid::new_v4(),
                    pipeline_id: Uuid::new_v4(),
                    job_id: job,
                    attempt_id: attempt,
                    lease_id: Uuid::new_v4(),
                    generation: 1,
                },
                repository_id: Uuid::new_v4(),
                source_commit: "a".repeat(40),
                spec: ImageBuildSpec {
                    context: ".".into(),
                    dockerfile: "Dockerfile".into(),
                    target: None,
                    descriptor_artifact: "candidate.json".into(),
                    readable_schema_versions: vec![1],
                },
                daemon_id: "same-daemon".into(),
            };
            let bytes = serde_json::to_vec(&intent)?;
            write_new(&directory.join("intent.json"), &bytes, 0o600)?;
            assert!(retry_unconfirmed(&root, job, attempt)?);
            assert!(retry_unconfirmed(&root, Uuid::new_v4(), attempt).is_err());
            write_new(
                &directory.join("started.json"),
                digest(&bytes).as_bytes(),
                0o600,
            )?;
            assert!(
                write_new(
                    &directory.join("started.json"),
                    digest(&bytes).as_bytes(),
                    0o600
                )
                .is_err()
            );
            assert!(retry_unconfirmed(&root, job, attempt)?);
            write_new(
                &directory.join("completed.json"),
                b"not a DB completion/stop acknowledgement",
                0o600,
            )?;
            assert!(retry_unconfirmed(&root, job, attempt)?);
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn image_build_private_custody_is_create_new_and_partial_attempt_never_reopens() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = std::env::temp_dir().join(format!("forge-image-build-test-{}", Uuid::new_v4()));
        create_directory(&root).unwrap();
        let result = (|| -> anyhow::Result<()> {
            let path = root.join("intent.json");
            write_new(&path, b"original", 0o600)?;
            assert!(write_new(&path, b"replacement", 0o600).is_err());
            assert_eq!(read_private(&path, 32)?, b"original");
            let alias = root.join("alias");
            symlink(&path, &alias)?;
            assert!(read_private(&alias, 32).is_err());
            fs::remove_file(&alias)?;
            fs::hard_link(&path, &alias)?;
            assert!(read_private(&path, 32).is_err());
            fs::remove_file(&alias)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
            assert!(read_private(&path, 32).is_err());
            assert!(create_directory(&root).is_err());
            Ok(())
        })();
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }
}
