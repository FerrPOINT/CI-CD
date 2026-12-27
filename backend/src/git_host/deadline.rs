//! Original proof lifetime across native Git, ref preparation and response handoff.
use super::*;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

#[derive(Debug, thiserror::Error)]
pub(crate) enum DeadlineError {
    #[error("authority expired")]
    Expired,
    #[error("invalid authority timestamp")]
    InvalidTimestamp,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

#[derive(Clone, Copy)]
pub(crate) struct GitDeadline {
    instant: Option<Instant>,
    until: Option<i64>,
}
impl GitDeadline {
    pub(crate) fn native(instant: Instant) -> Result<Self, DeadlineError> {
        let wall = OffsetDateTime::now_utc();
        let remaining = instant
            .checked_duration_since(Instant::now())
            .ok_or(DeadlineError::InvalidTimestamp)?;
        let until = wall
            .checked_add(
                time::Duration::try_from(remaining).map_err(|_| DeadlineError::InvalidTimestamp)?,
            )
            .ok_or(DeadlineError::InvalidTimestamp)?
            .unix_timestamp();
        let clock = Self {
            instant: Some(instant),
            until: Some(until),
        };
        clock.require()?;
        Ok(clock)
    }
    pub(crate) fn owner(
        proof: &pdlc_auth_core::application_access::VerifiedApplicationAccess,
    ) -> Self {
        Self {
            instant: Some(proof.monotonic_deadline()),
            until: Some(proof.decision.expires_at.unix_timestamp()),
        }
    }
    pub(crate) fn request(
        authority: &pdlc_auth_core::http_authority::RequestAuthority,
        until: Option<i64>,
    ) -> Result<Option<Self>, ApiError> {
        let Some(instant) = authority.original_deadline() else {
            return Ok(None);
        };
        // Wall first: scheduling delay can only shorten the original clock.
        let wall = OffsetDateTime::now_utc();
        let remaining = instant
            .checked_duration_since(Instant::now())
            .ok_or_else(ApiError::forbidden)?;
        let duration = time::Duration::try_from(remaining).map_err(|_| ApiError::forbidden())?;
        let local_until = wall
            .checked_add(duration)
            .ok_or_else(ApiError::forbidden)?
            .unix_timestamp();
        let clock = Self {
            instant: Some(instant),
            until: Some(until.map_or(local_until, |until| until.min(local_until))),
        };
        clock.require()?;
        Ok(Some(clock))
    }
    pub(crate) fn valid_until(self) -> Result<Option<OffsetDateTime>, DeadlineError> {
        self.require()?;
        self.until
            .map(|until| {
                OffsetDateTime::from_unix_timestamp(until)
                    .map_err(|_| DeadlineError::InvalidTimestamp)
            })
            .transpose()
    }
    pub(crate) fn intersect(self, other: Self) -> Self {
        Self {
            instant: self.instant.into_iter().chain(other.instant).min(),
            until: self.until.into_iter().chain(other.until).min(),
        }
    }
    /// Freshness only, including lock/COMMIT waits. No role or namespace grant.
    pub(crate) async fn bind_commit_clock(
        self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ) -> Result<(), DeadlineError> {
        self.require()?;
        // A persistent root has no credential deadline. Independent finite owners
        // intersect this clock before reaching their existing COMMIT fence.
        let Some(instant) = self.instant else {
            return Ok(());
        };
        // Observe DB time before measuring original remaining monotonic life.
        // This fixed cap cannot be extended by DB/client clock skew or SQL waits.
        let observed_at: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **transaction)
            .await?;
        let remaining = instant
            .checked_duration_since(Instant::now())
            .ok_or(DeadlineError::Expired)?;
        let cap = observed_at
            .checked_add(time::Duration::try_from(remaining).map_err(|_| DeadlineError::Expired)?)
            .ok_or(DeadlineError::Expired)?
            .min(self.valid_until()?.ok_or(DeadlineError::Expired)?);
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO forge_request_commit_fences(fence_id,valid_until)
            VALUES($1,$2)",
        )
        .bind(id)
        .bind(cap)
        .execute(&mut **transaction)
        .await?;
        sqlx::query("DELETE FROM forge_request_commit_fences WHERE fence_id=$1")
            .bind(id)
            .execute(&mut **transaction)
            .await?;
        self.require()
    }
    pub(crate) fn identity(source: &pdlc_auth_core::service_bridge::VerifiedCentralToken) -> Self {
        Self {
            instant: source.lifetime.monotonic_deadline(),
            until: source.lifetime.local_valid_until(),
        }
    }
    pub(crate) fn cap_until(self, until: i64) -> Self {
        // The cap belongs to an actual preparation/owner, not credential renewal.
        let until = self.until.map_or(until, |original| original.min(until));
        let wall = OffsetDateTime::now_utc().unix_timestamp();
        let cap = until
            .checked_sub(wall)
            .and_then(|remaining| u64::try_from(remaining).ok())
            .and_then(|remaining| Instant::now().checked_add(Duration::from_secs(remaining)));
        Self {
            until: Some(until),
            instant: match (self.instant, cap) {
                (Some(original), Some(cap)) => Some(original.min(cap)),
                (_, cap) => cap,
            },
        }
    }
    pub(super) fn product_personal(
        source: &cicd_app::product_token::ConfirmedPersonalToken,
    ) -> Self {
        Self {
            instant: Some(source.owner().monotonic_deadline()),
            until: Some(source.owner().decision.expires_at.unix_timestamp()),
        }
    }
    pub(crate) fn admission(source: &pdlc_auth_core::service_bridge::ConfirmedSpaceRead) -> Self {
        Self {
            instant: Some(source.monotonic_deadline()),
            until: Some(source.valid_until()),
        }
    }
    pub(crate) fn current(self) -> bool {
        match (self.instant, self.until) {
            (None, None) => true,
            (Some(instant), Some(until)) => {
                Instant::now() < instant && OffsetDateTime::now_utc().unix_timestamp() < until
            }
            _ => false,
        }
    }
    pub(crate) fn commit_error(error: sqlx::Error) -> ApiError {
        if error.as_database_error().is_some_and(|db| {
            db.code().as_deref() == Some("42501")
                && db.message() == "forge_request_authority_expired"
        }) {
            ApiError::service_unavailable("Original admission proof expired before COMMIT")
        } else {
            ApiError::internal(error)
        }
    }
    pub(crate) fn require(self) -> Result<(), DeadlineError> {
        if self.current() {
            Ok(())
        } else {
            Err(DeadlineError::Expired)
        }
    }
    /// Translate only the remaining fixed window, conservatively rounded down.
    #[cfg(target_os = "linux")]
    pub(super) fn hook_bounds(self) -> Result<Option<(u64, i64)>, ApiError> {
        self.require()?;
        let (Some(instant), Some(until)) = (self.instant, self.until) else {
            return Ok(None);
        };
        let mut clock = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: this is a live timespec; reading BOOTTIME has no side effects.
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut clock) } != 0 {
            return Err(ApiError::service_unavailable("Git fixed clock unavailable"));
        }
        self.require()?;
        let remaining = instant.saturating_duration_since(Instant::now()).as_secs();
        let cap = u64::try_from(clock.tv_sec)
            .ok()
            .and_then(|seconds| seconds.checked_add(remaining))
            .filter(|_| remaining > 0)
            .ok_or_else(|| ApiError::service_unavailable("Git proof window insufficient"))?;
        Ok(Some((cap, until)))
    }
    #[cfg(not(target_os = "linux"))]
    pub(super) fn hook_bounds(self) -> Result<Option<(u64, i64)>, ApiError> {
        self.require()?;
        if self.instant.is_none() {
            return Ok(None);
        }
        Err(ApiError::service_unavailable(
            "Git fixed-clock hooks require Linux",
        ))
    }
    pub(crate) fn response(self, mut response: Response) -> Response {
        if let Err(error) = self.require() {
            return git_access_error(error.into());
        }
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("private, no-store"),
        );
        let (parts, body) = response.into_parts();
        use tokio_stream::StreamExt;
        let chunks = body.into_data_stream().map(move |chunk| {
            if !self.current() {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "git_proof_expired",
                ))
            } else {
                chunk.map_err(std::io::Error::other)
            }
        });
        Response::from_parts(parts, axum::body::Body::from_stream(chunks))
    }
}

/// The detached native owner retains the lifecycle lease throughout this call.
pub(super) async fn output(
    command: &mut Command,
    body: Bytes,
    proof: Option<GitDeadline>,
) -> Result<std::process::Output, ApiError> {
    output_with_stdout(command, body, proof, Stdio::piped()).await
}

/// Keep large pack responses on the repository filesystem, under the same
/// fixed-clock native owner and process-group termination as buffered Git.
pub(super) async fn output_spooled(
    command: &mut Command,
    body: Bytes,
    proof: Option<GitDeadline>,
    directory: &Path,
) -> Result<(std::process::Output, std::fs::File), ApiError> {
    use std::io::Seek;
    let mut file = tempfile::tempfile_in(directory)
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let writer = file
        .try_clone()
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let output = output_with_stdout(command, body, proof, Stdio::from(writer)).await?;
    file.rewind()
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    Ok((output, file))
}

async fn output_with_stdout(
    command: &mut Command,
    body: Bytes,
    proof: Option<GitDeadline>,
    stdout: Stdio,
) -> Result<std::process::Output, ApiError> {
    if let Some(proof) = proof {
        proof.require()?;
    }
    let expiry = async {
        match proof.and_then(|proof| proof.instant) {
            Some(instant) => tokio::time::sleep_until(instant.into()).await,
            None => std::future::pending::<()>().await,
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ApiError::internal(sqlx::Error::Io(error)))?;
    let pid = child.id();
    let mut stdin = child.stdin.take().expect("configured Git stdin");
    let stdout = child.stdout.take();
    let mut stderr = child.stderr.take().expect("configured Git stderr");
    let writer = tokio::spawn(async move {
        stdin.write_all(&body).await?;
        stdin.shutdown().await
    });
    let mut out = tokio::spawn(async move {
        let mut bytes = Vec::new();
        if let Some(mut stdout) = stdout {
            stdout.read_to_end(&mut bytes).await?;
        }
        Ok::<_, std::io::Error>(bytes)
    });
    let mut err = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).await.map(|_| bytes)
    });
    let completed = async {
        let status = child.wait().await?;
        // Include inherited pipe writers, even if their parent has already exited.
        let stdout = (&mut out).await.map_err(std::io::Error::other)??;
        let stderr = (&mut err).await.map_err(std::io::Error::other)??;
        Ok::<_, std::io::Error>(std::process::Output {
            status,
            stdout,
            stderr,
        })
    };
    let stop = async {
        if proof.and_then(|proof| proof.instant).is_none() {
            std::future::pending::<()>().await;
        }
        loop {
            if proof.is_some_and(|proof| !proof.current()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let result = tokio::select! {
        biased;
        _=expiry=>None,
        _=stop=>None,
        result=completed=>Some(result),
    };
    let result = match result {
        Some(Ok(output)) => Ok(output),
        other => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                // Let Git's signal handler remove its own ref locks before
                // forcing the remaining owned group down. Never unlink locks
                // by guessing which process created them.
                // SAFETY: this invocation created and owns this process group.
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGTERM);
                }
                let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
                // A custom hook can ignore TERM even after its Git parent exits.
                // SAFETY: this is still the group owned by this invocation.
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            // Handles already consumed by completed must not be polled twice.
            out.abort();
            err.abort();
            match other {
                Some(Err(error)) => Err(ApiError::internal(sqlx::Error::Io(error))),
                _ => Err(ApiError::service_unavailable(
                    "Git proof expired or execution timed out; exact ref readback required",
                )),
            }
        }
    };
    writer.abort();
    let _ = writer.await;
    let output = result?;
    if proof.is_some_and(|proof| !proof.current()) {
        return Err(ApiError::service_unavailable(
            "Git proof expired during execution; exact ref readback required",
        ));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_deadline_requires_a_current_window() {
        let past = Instant::now() - Duration::from_secs(1);
        assert!(matches!(
            GitDeadline::native(past),
            Err(DeadlineError::InvalidTimestamp)
        ));
    }

    #[test]
    fn persistent_transport_preserves_an_independent_finite_owner() {
        let root = GitDeadline {
            instant: None,
            until: None,
        };
        assert!(root.current());
        assert_eq!(root.valid_until().unwrap(), None);
        assert_eq!(root.hook_bounds().unwrap(), None);
        let finite = GitDeadline::native(Instant::now() + Duration::from_secs(30)).unwrap();
        assert_eq!(root.intersect(finite).instant, finite.instant);
        assert_eq!(finite.intersect(root).until, finite.until);
        let capped = root.cap_until(OffsetDateTime::now_utc().unix_timestamp() + 20);
        assert!(capped.current());
        assert!(capped.instant.is_some());
        assert!(capped.valid_until().unwrap().is_some());
        assert!(
            !root
                .cap_until(OffsetDateTime::now_utc().unix_timestamp() - 1)
                .current()
        );
        assert_eq!(root.until, None);
    }
}
