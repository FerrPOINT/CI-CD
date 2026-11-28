//! Process-group ownership for the local, trusted shell executor.

use serde::{Deserialize, Serialize};
use std::io;
use tokio::process::Command;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostIdentity {
    boot: String,
    namespace: String,
    group: i32,
}

pub(super) struct HostProcess {
    identity: HostIdentity,
    #[cfg(target_os = "linux")]
    anchor: tokio::process::Child,
    #[cfg(target_os = "linux")]
    parent_pipe: Option<tokio::process::ChildStdin>,
}

impl HostProcess {
    /// The anchor does not run job code. Losing the parent pipe, including on
    /// abrupt process termination, stops the separate group from inside it.
    #[cfg(target_os = "linux")]
    pub(super) fn prepare(job: &mut Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;

        let (boot, namespace) = process_scope()?;

        let mut command = Command::new("sh");
        command
            .args(["-c", "IFS= read -r unused || :; kill -KILL 0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.as_std_mut().process_group(0);
        let mut anchor = command.spawn()?;
        let group = anchor
            .id()
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| io::Error::other("host execution group unavailable"))?;
        let parent_pipe = anchor.stdin.take();
        if parent_pipe.is_none() {
            return Err(io::Error::other("host execution parent pipe unavailable"));
        }
        job.as_std_mut().process_group(group);
        Ok(Self {
            identity: HostIdentity {
                boot,
                namespace,
                group,
            },
            anchor,
            parent_pipe,
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn prepare(_job: &mut Command) -> io::Result<Self> {
        Err(io::Error::other(
            "embedded host execution requires Linux process ownership",
        ))
    }

    pub(super) fn identity(&self) -> &HostIdentity {
        &self.identity
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn stop(&mut self) -> io::Result<()> {
        drop(self.parent_pipe.take());
        tokio::time::timeout(std::time::Duration::from_secs(2), self.anchor.wait()).await??;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if self.identity.stopped()? {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(io::Error::other("host execution termination unconfirmed"));
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) async fn stop(&mut self) -> io::Result<()> {
        Err(io::Error::other(
            "embedded host execution requires Linux process ownership",
        ))
    }
}

impl HostIdentity {
    #[cfg(target_os = "linux")]
    pub(super) fn stopped(&self) -> io::Result<bool> {
        let (boot, namespace) = process_scope()?;
        if self.group <= 0 || self.boot != boot || self.namespace != namespace {
            return Err(io::Error::other(
                "host execution scope differs from the original",
            ));
        }
        if unsafe { libc::kill(-self.group, 0) } == 0 {
            return Ok(false);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(true);
        }
        Err(error)
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn stopped(&self) -> io::Result<bool> {
        Err(io::Error::other(
            "embedded host execution requires Linux process ownership",
        ))
    }
}

#[cfg(target_os = "linux")]
fn process_scope() -> io::Result<(String, String)> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let namespace = std::fs::read_link("/proc/self/ns/pid")?;
    Ok((
        boot.trim().to_owned(),
        namespace.to_string_lossy().into_owned(),
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn closing_owner_pipe_stops_only_the_owned_group() {
        let mut neighbor = Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut command = Command::new("sleep");
        command.arg("60").kill_on_drop(true);
        let mut owner = HostProcess::prepare(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        assert!(!owner.identity().stopped().unwrap());

        let retained: HostIdentity =
            serde_json::from_value(serde_json::to_value(owner.identity()).unwrap()).unwrap();
        drop(owner.parent_pipe.take());
        tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .unwrap()
            .unwrap();
        owner.stop().await.unwrap();
        assert!(retained.stopped().unwrap());
        assert!(neighbor.try_wait().unwrap().is_none());
        neighbor.kill().await.unwrap();
    }
}
