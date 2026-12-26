//! External Git synchronization policy. No IO or provider API dependencies.
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = RepositorySyncProvider)]
pub enum Provider {
    Gitlab,
    Github,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = RepositorySyncDirection)]
pub enum Direction {
    #[default]
    Disabled,
    Pull,
    Push,
    Both,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = RepositorySyncProtectedBranchUpdates)]
pub enum ProtectedBranchUpdates {
    #[default]
    Blocked,
    SourceFastForward,
}
impl ProtectedBranchUpdates {
    pub fn is_blocked(&self) -> bool {
        *self == Self::Blocked
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = RepositorySyncSettings)]
pub struct Settings {
    pub provider: Provider,
    pub instance_url: String,
    pub repository_path: String,
    #[serde(default)]
    #[schema(required)]
    pub direction: Direction,
    #[serde(default)]
    #[schema(required)]
    pub automatic: bool,
    /// None preserves the legacy all-branches-and-tags scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "ProtectedBranchUpdates::is_blocked")]
    pub protected_branch_updates: ProtectedBranchUpdates,
}
impl Settings {
    pub fn permits_protected_pull(&self) -> bool {
        self.direction == Direction::Pull
            && self.protected_branch_updates == ProtectedBranchUpdates::SourceFastForward
    }
    pub fn validate(&mut self, allowed_gitlab_origins: &[String]) -> Result<(), String> {
        if self.protected_branch_updates == ProtectedBranchUpdates::SourceFastForward
            && self.direction != Direction::Pull
        {
            return Err("Обновление защищённых веток разрешено только из источника в Forge".into());
        }
        if let Some(branch) = &self.branch {
            // Git check-ref-format --branch rules, without shelling out from the domain.
            if branch.is_empty()
                || branch.starts_with('-')
                || branch == "@"
                || branch.contains("..")
                || branch.contains("@{")
                || branch.ends_with('.')
                || branch
                    .bytes()
                    .any(|b| b <= b' ' || b == 0x7f || b"~^:?*[\\".contains(&b))
                || branch
                    .split('/')
                    .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
            {
                return Err("Некорректное имя ветки синхронизации".into());
            }
        }
        // WHATWG accepts backslashes/control characters that Git/libcurl interprets differently.
        if self
            .instance_url
            .bytes()
            .any(|byte| byte == b'\\' || byte.is_ascii_control())
        {
            return Err("Адрес провайдера содержит неоднозначные символы".into());
        }
        self.instance_url = self.instance_url.trim().trim_end_matches('/').to_owned();
        // WHATWG URL and libcurl disagree on raw backslashes in the authority.
        // Never validate one host and then hand a different interpretation to Git.
        if self.instance_url.contains('\\')
            || self.instance_url.chars().any(char::is_whitespace)
            || self.instance_url.chars().any(char::is_control)
        {
            return Err("Некорректный HTTPS-адрес провайдера".into());
        }
        self.repository_path = self
            .repository_path
            .trim()
            .trim_end_matches(".git")
            .to_owned();
        let url =
            url::Url::parse(&self.instance_url).map_err(|_| "Некорректный адрес провайдера")?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none()
        {
            return Err("Нужен HTTPS-адрес без credentials, query и fragment".into());
        }
        let origin = url.origin().ascii_serialization();
        match self.provider {
            Provider::Github if self.instance_url != "https://github.com" => {
                return Err("Поддерживается только GitHub.com".into());
            }
            Provider::Gitlab if !allowed_gitlab_origins.contains(&origin) => {
                return Err("Инстанс GitLab не разрешён оператором".into());
            }
            _ => {}
        }
        // Only the validated canonical authority/path may reach the Git process.
        self.instance_url = url.as_str().trim_end_matches('/').to_owned();
        let parts: Vec<_> = self.repository_path.split('/').collect();
        if parts.len() < 2
            || (self.provider == Provider::Github && parts.len() != 2)
            || parts.iter().any(|part| {
                part.is_empty()
                    || *part == "."
                    || *part == ".."
                    || part.starts_with('-')
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            return Err("Некорректный путь репозитория".into());
        }
        Ok(())
    }
    pub fn url(&self) -> String {
        format!("{}/{}.git", self.instance_url, self.repository_path)
    }
    pub fn same_endpoint(&self, other: &Self) -> bool {
        self.provider == other.provider && self.instance_url == other.instance_url
    }
}

/// Installation-wide scheduling policy; execution capacity remains operator-owned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = RepositorySyncSchedule)]
pub struct Schedule {
    pub interval_seconds: i64,
    pub on_change: bool,
}
impl Schedule {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=86400).contains(&self.interval_seconds) {
            return Err("Период синхронизации должен быть от 1 до 86400 секунд".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = RepositorySyncScheduleState)]
pub struct ScheduleState {
    pub version: i64,
    pub settings: Schedule,
}
#[derive(Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = RepositorySyncSaveSchedule)]
pub struct SaveSchedule {
    pub expected_version: i64,
    pub settings: Schedule,
}

#[derive(Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = RepositorySyncSaveConnection)]
pub struct SaveConnection {
    pub expected_version: i64,
    pub settings: Settings,
    /// Write-only. Omission retains the existing credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(write_only)]
    pub token: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = RepositorySyncCheckConnection)]
pub struct CheckConnection {
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(write_only)]
    pub token: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RepositorySyncCheckResult)]
pub struct CheckResult {
    pub read: bool,
    pub write: String,
    pub message: String,
    pub refs: std::collections::BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RepositorySyncSyncRun)]
pub struct SyncRun {
    pub connection_id: Uuid,
    pub id: Uuid,
    pub repository_id: Uuid,
    pub connection_version: i64,
    pub settings: Settings,
    pub source: String,
    pub state: String,
    pub message: Option<String>,
    pub cancel_requested: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}
#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RepositorySyncNamespace)]
pub struct RepositoryNamespace {
    pub registry_instance_id: Uuid,
    pub namespace_id: Uuid,
}
#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RepositorySyncConnection)]
pub struct Connection {
    pub id: Uuid,
    pub repository_id: Uuid,
    pub repository_name: String,
    pub namespace: Option<RepositoryNamespace>,
    pub version: i64,
    pub settings: Settings,
    pub has_credential: bool,
    pub writable: bool,
    #[serde(default)]
    pub can_manage_protected_branch_updates: bool,
    pub paused_reason: Option<String>,
    pub worker_enabled: bool,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub next_check_at: Option<OffsetDateTime>,
    pub active_run: Option<SyncRun>,
    pub last_run: Option<SyncRun>,
}
#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RepositorySyncRefResult)]
pub struct RefResult {
    pub ref_name: String,
    pub direction: String,
    pub old_sha: Option<String>,
    pub new_sha: Option<String>,
    pub state: String,
    pub reason: Option<String>,
    pub event_delivered: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefPlan {
    NoChange,
    Pull,
    Push,
    Conflict,
    Protected,
}

/// Ancestry is supplied by the Git adapter against the immutable snapshot.
pub fn plan_ref(
    direction: Direction,
    tag: bool,
    protected: bool,
    local: Option<&str>,
    remote: Option<&str>,
    local_ancestor: bool,
    remote_ancestor: bool,
) -> RefPlan {
    if direction == Direction::Disabled || local == remote {
        return RefPlan::NoChange;
    }
    let candidate = match (direction, local, remote) {
        (Direction::Pull | Direction::Both, None, Some(_)) => RefPlan::Pull,
        (Direction::Push | Direction::Both, Some(_), None) => RefPlan::Push,
        (Direction::Pull, Some(_), None) | (Direction::Push, None, Some(_)) => RefPlan::NoChange,
        (_, Some(_), Some(_)) if !tag => match direction {
            Direction::Pull if local_ancestor => RefPlan::Pull,
            Direction::Push if remote_ancestor => RefPlan::Push,
            Direction::Both if local_ancestor => RefPlan::Pull,
            Direction::Both if remote_ancestor => RefPlan::Push,
            _ => RefPlan::Conflict,
        },
        _ => RefPlan::Conflict,
    };
    if candidate == RefPlan::Pull && protected {
        RefPlan::Protected
    } else {
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_pull_is_opt_in_and_cannot_rewrite_history() {
        let legacy = serde_json::json!({"provider":"github","instance_url":"https://github.com","repository_path":"team/repo","direction":"pull","automatic":true});
        let mut settings: Settings = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!settings.permits_protected_pull());
        assert_eq!(serde_json::to_value(&settings).unwrap(), legacy);
        settings.protected_branch_updates = ProtectedBranchUpdates::SourceFastForward;
        settings.validate(&[]).unwrap();
        assert!(settings.permits_protected_pull());
        let protected = true;
        for (tag, ancestor, expected) in [
            (false, true, RefPlan::Pull),
            (false, false, RefPlan::Conflict),
            (true, true, RefPlan::Conflict),
        ] {
            assert_eq!(
                plan_ref(
                    settings.direction,
                    tag,
                    protected && !settings.permits_protected_pull(),
                    Some("old"),
                    Some("new"),
                    ancestor,
                    false
                ),
                expected
            );
        }
        for direction in [Direction::Disabled, Direction::Push, Direction::Both] {
            settings.direction = direction;
            assert!(!settings.permits_protected_pull());
            assert!(settings.validate(&[]).is_err());
        }
    }
    #[test]
    fn all_directions_preserve_refs_and_reject_rewrites() {
        use Direction::{Both, Disabled, Pull, Push};
        use RefPlan::{Conflict, NoChange, Protected};
        for (local, remote, local_ancestor, remote_ancestor, expected) in [
            (
                None,
                None,
                false,
                false,
                [NoChange, NoChange, NoChange, NoChange],
            ),
            (
                Some("a"),
                Some("a"),
                false,
                false,
                [NoChange, NoChange, NoChange, NoChange],
            ),
            (
                None,
                Some("a"),
                false,
                false,
                [NoChange, RefPlan::Pull, NoChange, RefPlan::Pull],
            ),
            (
                Some("a"),
                None,
                false,
                false,
                [NoChange, NoChange, RefPlan::Push, RefPlan::Push],
            ),
            (
                Some("a"),
                Some("b"),
                true,
                false,
                [NoChange, RefPlan::Pull, Conflict, RefPlan::Pull],
            ),
            (
                Some("b"),
                Some("a"),
                false,
                true,
                [NoChange, Conflict, RefPlan::Push, RefPlan::Push],
            ),
            (
                Some("a"),
                Some("b"),
                false,
                false,
                [NoChange, Conflict, Conflict, Conflict],
            ),
        ] {
            for (direction, expected) in [Disabled, Pull, Push, Both].into_iter().zip(expected) {
                assert_eq!(
                    plan_ref(
                        direction,
                        false,
                        false,
                        local,
                        remote,
                        local_ancestor,
                        remote_ancestor
                    ),
                    expected
                );
                assert_eq!(
                    plan_ref(
                        direction,
                        false,
                        true,
                        local,
                        remote,
                        local_ancestor,
                        remote_ancestor
                    ),
                    if expected == RefPlan::Pull {
                        Protected
                    } else {
                        expected
                    }
                );
                let tag_expected = if local.is_some()
                    && remote.is_some()
                    && local != remote
                    && direction != Disabled
                {
                    Conflict
                } else {
                    expected
                };
                assert_eq!(
                    plan_ref(
                        direction,
                        true,
                        false,
                        local,
                        remote,
                        local_ancestor,
                        remote_ancestor
                    ),
                    tag_expected
                );
            }
        }
    }
    #[test]
    fn directional_and_bidirectional_ancestry() {
        for (direction, a, b, expected) in [
            (Direction::Both, true, false, RefPlan::Pull),
            (Direction::Both, false, true, RefPlan::Push),
            (Direction::Both, false, false, RefPlan::Conflict),
            (Direction::Pull, false, true, RefPlan::Conflict),
            (Direction::Push, true, false, RefPlan::Conflict),
            (Direction::Disabled, true, false, RefPlan::NoChange),
        ] {
            assert_eq!(
                plan_ref(direction, false, false, Some("a"), Some("b"), a, b),
                expected
            );
        }
    }
    #[test]
    fn tags_protection_and_missing_refs() {
        assert_eq!(
            plan_ref(
                Direction::Both,
                true,
                false,
                Some("a"),
                Some("b"),
                true,
                false
            ),
            RefPlan::Conflict
        );
        assert_eq!(
            plan_ref(Direction::Pull, false, true, None, Some("a"), false, false),
            RefPlan::Protected
        );
        assert_eq!(
            plan_ref(Direction::Push, false, false, Some("a"), None, false, false),
            RefPlan::Push
        );
        assert_eq!(
            plan_ref(Direction::Pull, false, false, Some("a"), None, false, false),
            RefPlan::NoChange
        );
        assert_eq!(
            plan_ref(
                Direction::Both,
                false,
                true,
                Some("a"),
                Some("a"),
                false,
                false
            ),
            RefPlan::NoChange
        );
    }
    #[test]
    fn endpoints_are_explicitly_allowed_and_have_no_credentials() {
        let mut settings = Settings {
            provider: Provider::Gitlab,
            instance_url: "https://git.internal/gitlab".into(),
            repository_path: "team/sub/repo.git".into(),
            direction: Direction::Both,
            automatic: false,
            branch: None,
            protected_branch_updates: Default::default(),
        };
        assert!(settings.validate(&[]).is_err());
        assert!(settings.validate(&["https://git.internal".into()]).is_ok());
        assert_eq!(
            settings.url(),
            "https://git.internal/gitlab/team/sub/repo.git"
        );
        for path in ["a/../b", "a/-b", "a/%2fb", "a//b"] {
            settings.repository_path = path.into();
            assert!(settings.validate(&["https://git.internal".into()]).is_err());
        }
        settings.provider = Provider::Github;
        settings.repository_path = "a/b".into();
        for host in [
            "https://github.com.evil",
            "https://secret@github.com",
            "http://github.com",
            "https://github.com:443/path",
        ] {
            settings.instance_url = host.into();
            assert!(settings.validate(&[]).is_err());
        }
    }

    #[test]
    fn gitlab_urls_reject_ambiguous_authorities_and_controls() {
        for endpoint in [
            r"https://allowed.example.invalid\@127.0.0.1:9",
            r"https://allowed.example.invalid\evil/repository",
            "https://allowed.example.invalid\t@127.0.0.1:9",
            "https://allowed.example.invalid\n/namespace",
            "https://allowed.example.invalid\r/namespace",
            "https://allowed.example.invalid\0/namespace",
            "https://user%40name@allowed.example.invalid",
            "https://allowed.example.invalid%2f@127.0.0.1:9",
            "https://allowed.example.invalid:9443",
        ] {
            let mut settings = Settings {
                provider: Provider::Gitlab,
                instance_url: endpoint.into(),
                repository_path: "team/repo".into(),
                direction: Direction::Pull,
                automatic: false,
                branch: None,
                protected_branch_updates: Default::default(),
            };
            assert!(
                settings
                    .validate(&["https://allowed.example.invalid".into()])
                    .is_err(),
                "ambiguous or foreign origin accepted: {endpoint:?}"
            );
        }
    }

    #[test]
    fn gitlab_uses_canonical_validated_origin_and_base_path() {
        let mut settings = Settings {
            provider: Provider::Gitlab,
            instance_url: "https://ALLOWED.example.invalid:443/base/./gitlab/".into(),
            repository_path: "team/repo.git".into(),
            direction: Direction::Pull,
            automatic: false,
            branch: None,
            protected_branch_updates: Default::default(),
        };
        settings
            .validate(&["https://allowed.example.invalid".into()])
            .unwrap();
        assert_eq!(
            settings.instance_url,
            "https://allowed.example.invalid/base/gitlab"
        );
        assert_eq!(
            settings.url(),
            "https://allowed.example.invalid/base/gitlab/team/repo.git"
        );
    }

    #[test]
    fn sync_run_keeps_rfc3339_dates_and_optional_timestamps() {
        let id = Uuid::new_v4();
        let value = serde_json::json!({
            "connection_id": id,
            "id": id,
            "repository_id": id,
            "connection_version": 1,
            "settings": {"provider": "github", "instance_url": "https://github.com", "repository_path": "owner/repo"},
            "source": "manual",
            "state": "pending",
            "message": null,
            "cancel_requested": false,
            "created_at": "2026-12-22T03:04:05.123456Z",
            "finished_at": null
        });
        let run: SyncRun = serde_json::from_value(value).unwrap();
        assert_eq!(
            run.created_at,
            time::macros::datetime!(2026-12-22 03:04:05.123456 UTC)
        );
        assert_eq!(run.started_at, None);
        assert_eq!(run.finished_at, None);
        let wire = serde_json::to_value(run).unwrap();
        assert_eq!(wire["created_at"], "2026-12-22T03:04:05.123456Z");
        assert!(wire["started_at"].is_null());
        assert!(wire["finished_at"].is_null());
    }

    #[test]
    fn gitlab_url_cannot_change_authority_in_git() {
        let mut settings = Settings {
            provider: Provider::Gitlab,
            instance_url: String::new(),
            repository_path: "team/repository".into(),
            direction: Direction::Both,
            automatic: false,
            branch: None,
            protected_branch_updates: Default::default(),
        };
        for raw in [
            "https://git.internal\\@127.0.0.1:9",
            "https://git.internal\\evil.example",
            "https://git.internal/with space",
            "https://git.intern\tal",
            "https://git.internal/with\nnewline",
            "https://user@git.internal",
            "https://git.internal?token=fictional",
            "https://git.internal#fragment",
        ] {
            settings.instance_url = raw.into();
            assert!(settings.validate(&["https://git.internal".into()]).is_err());
        }
        settings.instance_url = " https://GIT.INTERNAL:443/a/../gitlab/ ".into();
        settings.validate(&["https://git.internal".into()]).unwrap();
        assert_eq!(
            settings.url(),
            "https://git.internal/gitlab/team/repository.git"
        );
    }
    #[test]
    fn selected_branch_is_validated_and_legacy_json_stays_unchanged() {
        let legacy = serde_json::json!({"provider":"github","instance_url":"https://github.com","repository_path":"team/repo","direction":"pull","automatic":true});
        let mut settings: Settings = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&settings).unwrap(), legacy);
        for branch in ["main", "master", "release/2026.11", "feature/Жуков"] {
            settings.branch = Some(branch.into());
            settings.validate(&[]).unwrap();
            let roundtrip: Settings =
                serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
            assert_eq!(roundtrip.branch.as_deref(), Some(branch));
        }
        for branch in [
            "", "-main", "@", "a..b", "a@{b", ".main", "a/.b", "a.lock", "a/b.lock", "a/", "/a",
            "a//b", "a.", "a b", "a\nb", "a*b", "a?b", "a:b", "a[b", "a\\b", "a~b", "a^b",
        ] {
            settings.branch = Some(branch.into());
            assert!(settings.validate(&[]).is_err(), "accepted {branch:?}");
        }
    }
    #[test]
    fn global_schedule_bounds_and_strict_payload() {
        for interval_seconds in [1, 300, 3600, 86400] {
            assert!(
                Schedule {
                    interval_seconds,
                    on_change: false
                }
                .validate()
                .is_ok()
            );
        }
        for interval_seconds in [i64::MIN, -1, 0, 86401, i64::MAX] {
            assert!(
                Schedule {
                    interval_seconds,
                    on_change: true
                }
                .validate()
                .is_err()
            );
        }
        assert!(serde_json::from_value::<SaveSchedule>(serde_json::json!({"expected_version":0,"settings":{"interval_seconds":3600,"on_change":false},"concurrency":99})).is_err());
    }
}
