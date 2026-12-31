use std::{env, fmt, path::PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use thiserror::Error;

pub const DEFAULT_BIND: &str = "0.0.0.0:22801";
pub const DEFAULT_GIT_ROOT: &str = "/var/lib/forge/git";
pub const DEFAULT_ARTIFACTS_ROOT: &str = "/var/lib/forge/artifacts";
pub const DEFAULT_ARTIFACT_RETENTION_DAYS: i64 = 30;
pub const MAX_ARTIFACT_RETENTION_DAYS: i64 = 3650;
pub const DEFAULT_RUNNER_QUEUE_TIMEOUT_SECONDS: i64 = 86_400;
pub const MAX_RUNNER_QUEUE_TIMEOUT_SECONDS: i64 = 2_592_000;
pub const DEFAULT_RUNNER_DOCKER_NETWORK: &str = "sdlc-local_cicd";
pub const INSECURE_GIT_INTERNAL_TOKEN: &str = "forge-internal-dev-token";

const TEST_DATABASE_URL: &str = "postgresql://cicd-test-placeholder";

/// Parse a CICD_ROLES value ("api,worker,runner"). Empty input means
/// "all roles" (single-process local compose behaviour).
pub fn parse_roles(raw: &str) -> Result<Vec<&'static str>, ConfigError> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let invalid = || {
        ConfigError::invalid(
            "CICD_ROLES",
            "expected api, worker or runner roles, or architecture-runner on its own",
        )
    };
    let mut roles = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let role = match part.to_ascii_lowercase().as_str() {
            "api" => "api",
            "worker" => "worker",
            "runner" => "runner",
            "architecture-runner" => "architecture-runner",
            _ => return Err(invalid()),
        };
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    if roles.is_empty() || (roles.len() != 1 && roles.contains(&"architecture-runner")) {
        return Err(invalid());
    }
    Ok(roles)
}

#[cfg(test)]
mod role_tests {
    use super::parse_roles;

    #[test]
    fn empty_means_all_roles() {
        assert!(parse_roles("").unwrap().is_empty());
        assert!(parse_roles("  ").unwrap().is_empty());
    }

    #[test]
    fn parses_and_dedupes_known_roles() {
        assert_eq!(parse_roles("api,worker").unwrap(), vec!["api", "worker"]);
        assert_eq!(
            parse_roles("worker, WORKER ,runner").unwrap(),
            vec!["worker", "runner"]
        );
        assert_eq!(
            parse_roles("architecture-runner").unwrap(),
            vec!["architecture-runner"]
        );
    }

    #[test]
    fn invalid_roles_are_rejected() {
        for value in ["queen", "api,queen", ", ,", "api,architecture-runner"] {
            assert_eq!(parse_roles(value).unwrap_err().variable, "CICD_ROLES");
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeConfig {
    pub database: DatabaseConfig,
    pub http: HttpConfig,
    pub git: GitRuntimeConfig,
    pub artifacts: ArtifactsConfig,
    pub runner: RunnerConfig,
    pub auth: AuthConfig,
    pub secrets: SecretsConfig,
    pub git_sync: GitSyncConfig,
    pub smtp: SmtpConfig,
    pub sdlc_workspace: SdlcWorkspaceConfig,
    pub development_workspaces: DevelopmentWorkspacesConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DevelopmentWorkspacesConfig {
    pub catalog_root: Option<PathBuf>,
    pub operator_program: Option<PathBuf>,
    pub creator_program: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitSyncConfig {
    pub enabled: bool,
    pub interval_seconds: i64,
    pub on_change: bool,
    pub concurrency: usize,
    pub allowed_gitlab_origins: Vec<String>,
    pub github_connect_proxy: Option<reqwest::Url>,
    pub process_resources: Option<cicd_infra::sync_git::GitProcessResources>,
}
impl Default for GitSyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_seconds: 300,
            on_change: true,
            concurrency: 2,
            allowed_gitlab_origins: Vec::new(),
            github_connect_proxy: None,
            process_resources: None,
        }
    }
}
impl GitSyncConfig {
    fn from_source(get: &mut dyn FnMut(&str) -> Option<String>) -> Result<Self, ConfigError> {
        fn number(
            raw: Option<String>,
            name: &'static str,
            default: i64,
            max: i64,
        ) -> Result<i64, ConfigError> {
            match optional_trimmed(raw) {
                None => Ok(default),
                Some(value) => value
                    .parse::<i64>()
                    .ok()
                    .filter(|v| *v > 0 && *v <= max)
                    .ok_or_else(|| {
                        ConfigError::invalid(name, "expected a positive bounded integer")
                    }),
            }
        }
        let resource_values = [
            get("CICD_GIT_SYNC_PACK_THREADS"),
            get("CICD_GIT_SYNC_PACK_WINDOW_MEMORY_BYTES"),
            get("CICD_GIT_SYNC_PACK_DELTA_CACHE_BYTES"),
        ];
        let process_resources = if resource_values.iter().all(Option::is_none) {
            None
        } else {
            let invalid = || {
                ConfigError::invalid(
                    "CICD_GIT_SYNC_PACK_THREADS",
                    "all three Git process limits must be positive bounded integers",
                )
            };
            let values = resource_values
                .iter()
                .map(|value| {
                    value
                        .as_ref()
                        .and_then(|value| value.trim().parse::<u64>().ok())
                        .ok_or_else(invalid)
                })
                .collect::<Result<Vec<_>, _>>()?;
            if !(1..=32).contains(&values[0])
                || !(1..=1024 * 1024 * 1024).contains(&values[1])
                || !(1..=1024 * 1024 * 1024).contains(&values[2])
            {
                return Err(invalid());
            }
            Some(cicd_infra::sync_git::GitProcessResources {
                threads: values[0] as u16,
                window_memory_bytes: values[1],
                delta_cache_bytes: values[2],
            })
        };
        let mut origins = Vec::new();
        for origin in get("CICD_GIT_SYNC_GITLAB_ORIGINS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            let url = reqwest::Url::parse(origin).map_err(|_| {
                ConfigError::invalid("CICD_GIT_SYNC_GITLAB_ORIGINS", "expected HTTPS origins")
            })?;
            if url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || url.path() != "/"
                || url.host_str().is_none()
            {
                return Err(ConfigError::invalid(
                    "CICD_GIT_SYNC_GITLAB_ORIGINS",
                    "expected HTTPS origins without path or credentials",
                ));
            }
            let canonical = url.origin().ascii_serialization();
            if !origins.contains(&canonical) {
                origins.push(canonical);
            }
        }
        let github_connect_proxy = optional_trimmed(get("CICD_GIT_SYNC_GITHUB_CONNECT_PROXY"))
            .map(|value| {
                let invalid = || {
                    ConfigError::invalid(
                        "CICD_GIT_SYNC_GITHUB_CONNECT_PROXY",
                        "expected http://host:port without path or credentials",
                    )
                };
                let url = reqwest::Url::parse(&value).map_err(|_| invalid())?;
                if url.scheme() != "http"
                    || url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || url.path() != "/"
                    || url.port_or_known_default().is_none_or(|port| port == 0)
                    || value.trim_end_matches('/') != url.as_str().trim_end_matches('/')
                {
                    return Err(invalid());
                }
                Ok(url)
            })
            .transpose()?;
        Ok(Self {
            enabled: bool_from_env("CICD_GIT_SYNC_ENABLED", get("CICD_GIT_SYNC_ENABLED"), false)?,
            on_change: bool_from_env(
                "CICD_GIT_SYNC_ON_CHANGE",
                get("CICD_GIT_SYNC_ON_CHANGE"),
                true,
            )?,
            interval_seconds: number(
                get("CICD_GIT_SYNC_INTERVAL_SECONDS"),
                "CICD_GIT_SYNC_INTERVAL_SECONDS",
                300,
                86400,
            )?,
            concurrency: number(
                get("CICD_GIT_SYNC_CONCURRENCY"),
                "CICD_GIT_SYNC_CONCURRENCY",
                2,
                32,
            )? as usize,
            allowed_gitlab_origins: origins,
            github_connect_proxy,
            process_resources,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalDeliveryKind {
    #[default]
    Static,
    Oci,
}

impl LocalDeliveryKind {
    fn from_env(value: Option<String>) -> Result<Self, ConfigError> {
        match value.as_deref() {
            None | Some("static") => Ok(Self::Static),
            Some("oci") => Ok(Self::Oci),
            _ => Err(ConfigError::invalid(
                "CICD_LOCAL_DELIVERY_KIND",
                "expected static or oci",
            )),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct SdlcWorkspaceConfig {
    pub operation_subject: Option<uuid::Uuid>,
    pub delegated_subject: Option<uuid::Uuid>,
    /// A deployment-owned local mount. No caller-authored path or URL.
    pub observation_root: Option<PathBuf>,
    pub local_delivery_root: Option<PathBuf>,
    pub local_delivery_policy: Option<PathBuf>,
    pub local_delivery_kind: LocalDeliveryKind,
    pub tracker_read_url: Option<String>,
    pub tracker_read_token: Option<String>,
    pub tracker_owner: TrackerOwnerConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackerOwnerConfig {
    pub registry_instance_id: Option<uuid::Uuid>,
    pub tracker_instance_id: Option<uuid::Uuid>,
    pub origin: Option<String>,
    pub token_file: Option<PathBuf>,
}

impl TrackerOwnerConfig {
    pub(crate) fn from_source(mut get: impl FnMut(&str) -> Option<String>) -> Self {
        let parse_id = |value: Option<String>| {
            value
                .and_then(|value| value.parse::<uuid::Uuid>().ok())
                .filter(|id| !id.is_nil())
        };
        Self {
            registry_instance_id: parse_id(get("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")),
            tracker_instance_id: parse_id(get("CICD_NAMESPACE__TRACKER_INSTANCE_ID")),
            origin: get("CICD_NAMESPACE__TRACKER_URL"),
            token_file: get("CICD_NAMESPACE__TRACKER_TOKEN_FILE").map(PathBuf::from),
        }
    }
}

impl std::fmt::Debug for SdlcWorkspaceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SdlcWorkspaceConfig")
            .field("operation_subject", &self.operation_subject)
            .field("delegated_subject", &self.delegated_subject)
            .field("observation_root", &self.observation_root)
            .field("local_delivery_root", &self.local_delivery_root)
            .field("local_delivery_policy", &self.local_delivery_policy)
            .field("local_delivery_kind", &self.local_delivery_kind)
            .field("tracker_read_url", &self.tracker_read_url)
            .field(
                "tracker_read_token_configured",
                &self.tracker_read_token.is_some(),
            )
            .finish()
    }
}

/// Egress allowlist for outbound webhook deliveries (Stage 5 item 2).
/// Empty means "no restriction" (backwards-compatible local compose);
/// entries are `host` or `host:port` matched case-insensitively.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EgressConfig {
    pub webhook_allowlist: Vec<String>,
    pub destination_max_inflight: u32,
}

impl EgressConfig {
    pub fn webhook_host_allowed(&self, url: &str) -> bool {
        if self.webhook_allowlist.is_empty() {
            return true;
        }
        let host = url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split(['/', '?']).next())
            .map(|h| h.to_ascii_lowercase());
        match host {
            Some(host) => self
                .webhook_allowlist
                .iter()
                .any(|allowed| allowed.to_ascii_lowercase() == host),
            None => false,
        }
    }
}

#[cfg(test)]
mod egress_tests {
    use super::EgressConfig;

    #[test]
    fn empty_allowlist_permits_everything() {
        let cfg = EgressConfig::default();
        assert!(cfg.webhook_host_allowed("https://example.com/hook"));
    }

    #[test]
    fn allowlist_matches_host_and_rejects_others() {
        let cfg = EgressConfig {
            webhook_allowlist: vec!["hooks.example.com".into(), "Internal:8443".into()],
            destination_max_inflight: 4,
        };
        assert!(cfg.webhook_host_allowed("https://hooks.example.com/x"));
        assert!(cfg.webhook_host_allowed("https://internal:8443/y"));
        assert!(!cfg.webhook_host_allowed("https://evil.example.net/z"));
        assert!(!cfg.webhook_host_allowed("not-a-url"));
    }
}

/// SMTP transport for the `email` notification channel
/// (docs/AUTOMATION_ARCHITECTURE.md §9 stage 4 step 2). Disabled by
/// default; emails are only attempted when `enabled = true`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmtpConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub from_address: String,
    pub starttls: bool,
}

impl Default for SmtpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 587,
            username: None,
            password: None,
            from_address: "forge@localhost".to_string(),
            starttls: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub url: String,
    pub migrations_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpConfig {
    pub bind: String,
    pub cors_allowed_origins: Option<String>,
    pub auth_cookie_secure: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct GitRuntimeConfig {
    pub root: PathBuf,
    pub internal_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactsConfig {
    pub root: PathBuf,
    pub retention_days: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnerConfig {
    pub mode: RunnerMode,
    pub embedded_enabled: bool,
    pub architecture_scanner_image: Option<String>,
    pub queue_timeout_seconds: Option<i64>,
    pub keep_workspace: bool,
    /// Docker volume that backs embedded-runner workspaces; job containers
    /// bind-mount per-job directories out of it. Must match the volume
    /// mounted at /workspaces in the compose file (including any project
    /// prefix).
    pub workspace_volume: String,
    /// Docker network attached to embedded job containers.
    pub docker_network: String,
    /// Optional Docker volume exposed read-only at /runner-sources in jobs.
    pub shared_sources_volume: Option<String>,
    pub registration_token: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerMode {
    Docker,
    HostShell,
    Kubernetes,
}

impl RunnerConfig {
    pub fn architecture_scanner_image(&self) -> Option<&str> {
        match self.mode {
            RunnerMode::Kubernetes if !self.embedded_enabled => {
                self.architecture_scanner_image.as_deref()
            }
            RunnerMode::Docker if self.embedded_enabled => {
                self.architecture_scanner_image.as_deref()
            }
            _ => None,
        }
    }

    pub fn validate_architecture_runner(&self) -> Result<(), ConfigError> {
        let valid = self.mode == RunnerMode::Kubernetes
            && !self.embedded_enabled
            && self.architecture_scanner_image().is_some()
            && matches!(crate::central_auth::application_policy_required(), Ok(true));
        if !valid {
            return Err(ConfigError::invalid(
                "CICD_ROLES",
                "architecture-runner requires Kubernetes, a pinned scanner image, enforced application access and disabled general embedded execution",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AuthConfig {
    pub secret: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SecretsConfig {
    pub key: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{variable}: {message}")]
pub struct ConfigError {
    pub variable: &'static str,
    pub message: String,
}

impl RuntimeConfig {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_source(|name| env::var(name).ok(), true)
    }

    pub fn from_env_for_app() -> Result<Self, ConfigError> {
        Self::from_env_source(|name| env::var(name).ok(), false)
    }

    pub fn from_env_source<F>(mut get: F, require_database_url: bool) -> Result<Self, ConfigError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        if get("CICD_GIT_TOKEN").is_some() {
            return Err(ConfigError::invalid(
                "CICD_GIT_TOKEN",
                "no longer supported; use authenticated Git JWT/PAT credentials",
            ));
        }
        let database_url = match optional_trimmed(get("CICD_DATABASE_URL")) {
            Some(value) => value,
            None if require_database_url => {
                return Err(ConfigError::missing("CICD_DATABASE_URL"));
            }
            None => TEST_DATABASE_URL.to_string(),
        };
        let migrations_dir = path_from_env(get("CICD_MIGRATIONS_DIR"), default_migrations_dir());
        let http = HttpConfig {
            bind: string_from_env(get("CICD_BIND"), DEFAULT_BIND),
            cors_allowed_origins: optional_trimmed(get("CICD_CORS_ALLOWED_ORIGINS")),
            auth_cookie_secure: bool_from_env(
                "CICD_AUTH_COOKIE_SECURE",
                get("CICD_AUTH_COOKIE_SECURE"),
                false,
            )?,
        };
        let git = GitRuntimeConfig {
            root: path_from_env(get("CICD_GIT_ROOT"), PathBuf::from(DEFAULT_GIT_ROOT)),
            internal_token: git_internal_token_from_env(get("CICD_GIT_INTERNAL_TOKEN"))?,
        };
        let artifacts = artifacts_config_from_source(&mut get)?;
        let architecture_scanner_image = optional_trimmed(get("CICD_ARCHITECTURE_SCANNER_IMAGE"));
        if architecture_scanner_image
            .as_deref()
            .is_some_and(|image| !crate::execution::kubernetes::digest_image(image))
        {
            return Err(ConfigError::invalid(
                "CICD_ARCHITECTURE_SCANNER_IMAGE",
                "expected an image pinned by digest",
            ));
        }
        let runner = RunnerConfig {
            mode: runner_mode_from_env(get("CICD_RUNNER_MODE"))?,
            embedded_enabled: bool_from_env(
                "CICD_EMBEDDED_RUNNER_ENABLED",
                get("CICD_EMBEDDED_RUNNER_ENABLED"),
                true,
            )?,
            architecture_scanner_image,
            queue_timeout_seconds: runner_queue_timeout_seconds_from_env(get(
                "CICD_RUNNER_QUEUE_TIMEOUT_SECONDS",
            ))?,
            keep_workspace: bool_from_env(
                "CICD_RUNNER_KEEP_WORKSPACE",
                get("CICD_RUNNER_KEEP_WORKSPACE"),
                false,
            )?,
            workspace_volume: get("CICD_RUNNER_WORKSPACE_VOLUME")
                .map(|value| value.to_string())
                .unwrap_or_else(|| "forge_runner_workspaces".to_string()),
            docker_network: string_from_env(
                get("CICD_RUNNER_DOCKER_NETWORK"),
                DEFAULT_RUNNER_DOCKER_NETWORK,
            ),
            shared_sources_volume: optional_trimmed(get("CICD_RUNNER_SHARED_SOURCES_VOLUME")),
            registration_token: optional_secret_value(get("CICD_RUNNER_REGISTRATION_TOKEN")),
        };
        let auth = AuthConfig {
            secret: optional_secret_value(get("CICD_AUTH_SECRET")),
        };
        let secrets = SecretsConfig {
            key: secrets_key_from_env(get("CICD_SECRETS_KEY"))?,
        };
        let smtp = SmtpConfig {
            enabled: bool_from_env("CICD_SMTP_ENABLED", get("CICD_SMTP_ENABLED"), false)?,
            host: string_from_env(get("CICD_SMTP_HOST"), ""),
            port: string_from_env(get("CICD_SMTP_PORT"), "587")
                .parse::<u16>()
                .unwrap_or(587),
            username: optional_trimmed(get("CICD_SMTP_USERNAME")),
            password: optional_secret_value(get("CICD_SMTP_PASSWORD")),
            from_address: string_from_env(get("CICD_SMTP_FROM"), "forge@localhost"),
            starttls: bool_from_env("CICD_SMTP_STARTTLS", get("CICD_SMTP_STARTTLS"), true)?,
        };
        Ok(Self {
            database: DatabaseConfig {
                url: database_url,
                migrations_dir,
            },
            http,
            git,
            artifacts,
            runner,
            auth,
            secrets,
            git_sync: GitSyncConfig::from_source(&mut get)?,
            smtp,
            development_workspaces: DevelopmentWorkspacesConfig {
                catalog_root: optional_trimmed(get("CICD_DEVELOPMENT_WORKSPACE_CATALOG_ROOT"))
                    .map(PathBuf::from),
                operator_program: optional_trimmed(get("CICD_DEVELOPMENT_WORKSPACE_OPERATOR"))
                    .map(PathBuf::from),
                creator_program: optional_trimmed(get("CICD_DEVELOPMENT_WORKSPACE_CREATOR"))
                    .map(PathBuf::from),
            },
            sdlc_workspace: SdlcWorkspaceConfig {
                delegated_subject: optional_trimmed(get("CICD_SDLC_DELEGATED_SUBJECT"))
                    .map(|value| {
                        value
                            .parse::<uuid::Uuid>()
                            .ok()
                            .filter(|id| !id.is_nil() && id.to_string() == value)
                            .ok_or_else(|| {
                                ConfigError::invalid(
                                    "CICD_SDLC_DELEGATED_SUBJECT",
                                    "expected canonical non-nil UUID",
                                )
                            })
                    })
                    .transpose()?,
                local_delivery_kind: LocalDeliveryKind::from_env(get("CICD_LOCAL_DELIVERY_KIND"))?,
                tracker_read_url: optional_trimmed(get("CICD_TASK_TRACKER_URL")),
                tracker_read_token: optional_secret_value(get("CICD_TASK_TRACKER_READ_TOKEN")),
                tracker_owner: TrackerOwnerConfig::from_source(&mut get),
                local_delivery_root: optional_trimmed(get("CICD_LOCAL_DELIVERY_ROOT"))
                    .map(PathBuf::from),
                local_delivery_policy: optional_trimmed(get("CICD_LOCAL_DELIVERY_POLICY"))
                    .map(PathBuf::from),
                operation_subject: optional_trimmed(get("CICD_SDLC_WORKSPACE_SUBJECT"))
                    .map(|value| {
                        value
                            .parse::<uuid::Uuid>()
                            .ok()
                            .filter(|id| !id.is_nil())
                            .ok_or_else(|| {
                                ConfigError::invalid(
                                    "CICD_SDLC_WORKSPACE_SUBJECT",
                                    "expected non-nil UUID",
                                )
                            })
                    })
                    .transpose()?,
                observation_root: optional_trimmed(get("CICD_SDLC_WORKSPACE_OBSERVATION_ROOT"))
                    .map(|value| {
                        let path = PathBuf::from(value);
                        if !path.is_absolute() {
                            return Err(ConfigError::invalid(
                                "CICD_SDLC_WORKSPACE_OBSERVATION_ROOT",
                                "expected absolute owner-local path",
                            ));
                        }
                        Ok(path)
                    })
                    .transpose()?,
            },
        })
    }

    pub fn test_default() -> Self {
        Self {
            database: DatabaseConfig {
                url: TEST_DATABASE_URL.to_string(),
                migrations_dir: default_migrations_dir(),
            },
            http: HttpConfig {
                bind: DEFAULT_BIND.to_string(),
                cors_allowed_origins: None,
                auth_cookie_secure: false,
            },
            git: GitRuntimeConfig {
                root: crate::git_host::GitConfig::default().root,
                internal_token: None,
            },
            artifacts: ArtifactsConfig {
                root: PathBuf::from(DEFAULT_ARTIFACTS_ROOT),
                retention_days: DEFAULT_ARTIFACT_RETENTION_DAYS,
            },
            runner: RunnerConfig {
                mode: RunnerMode::Docker,
                embedded_enabled: true,
                architecture_scanner_image: None,
                queue_timeout_seconds: Some(DEFAULT_RUNNER_QUEUE_TIMEOUT_SECONDS),
                keep_workspace: false,
                workspace_volume: "forge_runner_workspaces".to_string(),
                docker_network: DEFAULT_RUNNER_DOCKER_NETWORK.to_string(),
                shared_sources_volume: None,
                registration_token: None,
            },
            auth: AuthConfig { secret: None },
            secrets: SecretsConfig { key: None },
            git_sync: GitSyncConfig::default(),
            smtp: SmtpConfig::default(),
            sdlc_workspace: SdlcWorkspaceConfig::default(),
            development_workspaces: DevelopmentWorkspacesConfig::default(),
        }
    }

    pub fn with_git_config(mut self, git: crate::git_host::GitConfig) -> Self {
        self.git = GitRuntimeConfig {
            root: git.root,
            internal_token: git.internal_token,
        };
        self
    }

    pub fn with_auth_secret(mut self, auth_secret: Option<String>) -> Self {
        self.auth.secret = optional_secret_value(auth_secret);
        self
    }
}

impl GitRuntimeConfig {
    pub fn to_git_config(&self) -> crate::git_host::GitConfig {
        crate::git_host::GitConfig {
            root: self.root.clone(),
            internal_token: self.internal_token.clone(),
        }
    }
}

impl ConfigError {
    pub fn missing(variable: &'static str) -> Self {
        Self {
            variable,
            message: "is required".to_string(),
        }
    }

    pub fn invalid(variable: &'static str, message: impl Into<String>) -> Self {
        Self {
            variable,
            message: message.into(),
        }
    }

    pub fn into_io_error(self) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, self.to_string())
    }
}

impl fmt::Debug for GitRuntimeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitRuntimeConfig")
            .field("root", &self.root)
            .field("internal_token", &redacted(self.internal_token.as_ref()))
            .finish()
    }
}

impl fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthConfig")
            .field("secret", &redacted(self.secret.as_ref()))
            .finish()
    }
}

impl fmt::Debug for SecretsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretsConfig")
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

pub fn default_migrations_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations")
}

pub fn migrations_dir_from_env() -> PathBuf {
    path_from_env(
        env::var("CICD_MIGRATIONS_DIR").ok(),
        default_migrations_dir(),
    )
}

pub fn artifacts_config_from_env() -> Result<ArtifactsConfig, ConfigError> {
    let mut get = |name: &str| env::var(name).ok();
    artifacts_config_from_source(&mut get)
}

pub fn secrets_config_from_env() -> Result<SecretsConfig, ConfigError> {
    Ok(SecretsConfig {
        key: secrets_key_from_env(env::var("CICD_SECRETS_KEY").ok())?,
    })
}

pub fn bool_from_env(
    variable: &'static str,
    raw: Option<String>,
    default: bool,
) -> Result<bool, ConfigError> {
    let Some(value) = optional_trimmed(raw).map(|value| value.to_ascii_lowercase()) else {
        return Ok(default);
    };
    match value.as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(ConfigError::invalid(
            variable,
            "must be one of true/false, 1/0, yes/no or on/off",
        )),
    }
}

pub fn runner_mode_from_env(raw: Option<String>) -> Result<RunnerMode, ConfigError> {
    let Some(value) = optional_trimmed(raw).map(|value| value.to_ascii_lowercase()) else {
        return Ok(RunnerMode::Docker);
    };
    match value.as_str() {
        "docker" => Ok(RunnerMode::Docker),
        "host" => Ok(RunnerMode::HostShell),
        "kubernetes" => Ok(RunnerMode::Kubernetes),
        _ => Err(ConfigError::invalid(
            "CICD_RUNNER_MODE",
            "must be docker, host or kubernetes",
        )),
    }
}

pub fn runner_queue_timeout_seconds_from_env(
    raw: Option<String>,
) -> Result<Option<i64>, ConfigError> {
    let Some(value) = optional_trimmed(raw) else {
        return Ok(Some(DEFAULT_RUNNER_QUEUE_TIMEOUT_SECONDS));
    };
    let seconds = value.parse::<i64>().map_err(|_| {
        ConfigError::invalid(
            "CICD_RUNNER_QUEUE_TIMEOUT_SECONDS",
            "must be an integer number of seconds",
        )
    })?;
    if seconds == 0 {
        return Ok(None);
    }
    if !(1..=MAX_RUNNER_QUEUE_TIMEOUT_SECONDS).contains(&seconds) {
        return Err(ConfigError::invalid(
            "CICD_RUNNER_QUEUE_TIMEOUT_SECONDS",
            format!("must be 0 or 1..={MAX_RUNNER_QUEUE_TIMEOUT_SECONDS}"),
        ));
    }
    Ok(Some(seconds))
}

pub fn artifact_retention_days_from_env(raw: Option<String>) -> Result<i64, ConfigError> {
    let Some(value) = optional_trimmed(raw) else {
        return Ok(DEFAULT_ARTIFACT_RETENTION_DAYS);
    };
    let days: i64 = value.parse().map_err(|_| {
        ConfigError::invalid(
            "CICD_ARTIFACT_RETENTION_DAYS",
            "must be an integer number of days",
        )
    })?;
    if !(1..=MAX_ARTIFACT_RETENTION_DAYS).contains(&days) {
        return Err(ConfigError::invalid(
            "CICD_ARTIFACT_RETENTION_DAYS",
            format!("must be 1..={MAX_ARTIFACT_RETENTION_DAYS}"),
        ));
    }
    Ok(days)
}

pub fn secrets_key_from_env(raw: Option<String>) -> Result<Option<[u8; 32]>, ConfigError> {
    let Some(configured) = optional_secret_value(raw) else {
        return Ok(None);
    };
    let decoded = BASE64
        .decode(configured.trim())
        .map_err(|_| ConfigError::invalid("CICD_SECRETS_KEY", "must be base64-encoded 32 bytes"))?;
    decoded
        .try_into()
        .map(Some)
        .map_err(|_| ConfigError::invalid("CICD_SECRETS_KEY", "must be base64-encoded 32 bytes"))
}

pub fn optional_secret_value(raw: Option<String>) -> Option<String> {
    optional_trimmed(raw)
}

fn artifacts_config_from_source<F>(get: &mut F) -> Result<ArtifactsConfig, ConfigError>
where
    F: FnMut(&str) -> Option<String>,
{
    Ok(ArtifactsConfig {
        root: path_from_env(
            get("CICD_ARTIFACTS_DIR"),
            PathBuf::from(DEFAULT_ARTIFACTS_ROOT),
        ),
        retention_days: artifact_retention_days_from_env(get("CICD_ARTIFACT_RETENTION_DAYS"))?,
    })
}

fn git_internal_token_from_env(raw: Option<String>) -> Result<Option<String>, ConfigError> {
    let token = optional_secret_value(raw);
    if token.as_deref() == Some(INSECURE_GIT_INTERNAL_TOKEN) {
        return Err(ConfigError::invalid(
            "CICD_GIT_INTERNAL_TOKEN",
            "uses the removed insecure development default; generate a unique value or leave it blank only for isolated local development",
        ));
    }
    Ok(token)
}

fn string_from_env(raw: Option<String>, default: &str) -> String {
    optional_trimmed(raw).unwrap_or_else(|| default.to_string())
}

fn path_from_env(raw: Option<String>, default: PathBuf) -> PathBuf {
    optional_trimmed(raw).map(PathBuf::from).unwrap_or(default)
}

fn optional_trimmed(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn redacted<T>(value: Option<T>) -> Option<&'static str> {
    value.map(|_| "<redacted>")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn git_process_limits_are_optional_bounded_and_all_or_none() {
        assert!(
            RuntimeConfig::from_env_source(|_| None, false)
                .unwrap()
                .git_sync
                .process_resources
                .is_none()
        );
        assert!(
            RuntimeConfig::from_env_source(
                |key| (key == "CICD_GIT_SYNC_PACK_THREADS").then(|| "1".into()),
                false
            )
            .is_err()
        );
        let configured = |threads: &str| {
            RuntimeConfig::from_env_source(
                |key| match key {
                    "CICD_GIT_SYNC_PACK_THREADS" => Some(threads.into()),
                    "CICD_GIT_SYNC_PACK_WINDOW_MEMORY_BYTES"
                    | "CICD_GIT_SYNC_PACK_DELTA_CACHE_BYTES" => Some("16777216".into()),
                    _ => None,
                },
                false,
            )
        };
        let resources = configured("1").unwrap().git_sync.process_resources.unwrap();
        assert_eq!(resources.threads, 1);
        assert_eq!(resources.window_memory_bytes, 16777216);
        assert!(configured("0").is_err());
        assert!(configured("1 -c credential.helper=unsafe").is_err());
    }

    #[test]
    fn github_connect_proxy_accepts_only_a_plain_connect_authority() {
        let configured = |value: &str| {
            GitSyncConfig::from_source(&mut |key| {
                (key == "CICD_GIT_SYNC_GITHUB_CONNECT_PROXY").then(|| value.into())
            })
        };
        assert_eq!(
            configured("http://forge-github-connect:3128")
                .unwrap()
                .github_connect_proxy
                .unwrap()
                .as_str(),
            "http://forge-github-connect:3128/"
        );
        for value in [
            "https://proxy:3128",
            "http://user:token@proxy:3128",
            "http://proxy:3128/extra",
            "http://proxy:3128?query",
            "http://proxy:3128#fragment",
            "http://proxy:0",
        ] {
            assert!(configured(value).is_err());
        }
    }

    #[test]
    fn synchronization_defaults_and_limits_are_explicit() {
        let config = RuntimeConfig::from_env_source(|_| None, false).unwrap();
        assert_eq!(config.git_sync, GitSyncConfig::default());
        for (name, value) in [
            ("CICD_GIT_SYNC_ENABLED", "maybe"),
            ("CICD_GIT_SYNC_ON_CHANGE", "maybe"),
            ("CICD_GIT_SYNC_INTERVAL_SECONDS", "0"),
            ("CICD_GIT_SYNC_CONCURRENCY", "33"),
            ("CICD_GIT_SYNC_GITLAB_ORIGINS", "http://git.internal"),
            ("CICD_GIT_SYNC_GITLAB_ORIGINS", "https://token@git.internal"),
        ] {
            assert!(
                RuntimeConfig::from_env_source(|key| (key == name).then(|| value.into()), false)
                    .is_err()
            );
        }
        let config = RuntimeConfig::from_env_source(
            |key| match key {
                "CICD_GIT_SYNC_ENABLED" => Some("true".into()),
                "CICD_GIT_SYNC_ON_CHANGE" => Some("false".into()),
                "CICD_GIT_SYNC_INTERVAL_SECONDS" => Some("3600".into()),
                "CICD_GIT_SYNC_CONCURRENCY" => Some("1".into()),
                "CICD_GIT_SYNC_GITLAB_ORIGINS" => {
                    Some("https://git.internal,https://git.internal/".into())
                }
                _ => None,
            },
            false,
        )
        .unwrap();
        assert!(config.git_sync.enabled);
        assert!(!config.git_sync.on_change);
        assert_eq!(config.git_sync.interval_seconds, 3600);
        assert_eq!(config.git_sync.concurrency, 1);
        assert_eq!(
            config.git_sync.allowed_gitlab_origins,
            vec!["https://git.internal"]
        );
    }

    #[test]
    fn local_delivery_kind_is_strict_and_absence_preserves_static() {
        for (value, expected) in [
            (None, LocalDeliveryKind::Static),
            (Some("static"), LocalDeliveryKind::Static),
            (Some("oci"), LocalDeliveryKind::Oci),
        ] {
            let config = RuntimeConfig::from_env_source(
                |key| {
                    if key == "CICD_LOCAL_DELIVERY_KIND" {
                        value.map(str::to_owned)
                    } else {
                        None
                    }
                },
                false,
            )
            .unwrap();
            assert_eq!(config.sdlc_workspace.local_delivery_kind, expected);
        }
        for value in ["", "OCI", " oci", "oci ", "docker", "unknown"] {
            let error = RuntimeConfig::from_env_source(
                |key| (key == "CICD_LOCAL_DELIVERY_KIND").then(|| value.to_owned()),
                false,
            )
            .unwrap_err();
            assert_eq!(error.variable, "CICD_LOCAL_DELIVERY_KIND");
        }
    }

    #[test]
    fn runtime_config_requires_database_url_for_server_startup() {
        let error = RuntimeConfig::from_env_source(|_| None, true).unwrap_err();
        assert_eq!(error.variable, "CICD_DATABASE_URL");
    }

    #[test]
    fn runtime_config_uses_typed_defaults_for_app_harnesses() {
        let config = RuntimeConfig::from_env_source(|_| None, false).unwrap();
        assert_eq!(config.database.url, TEST_DATABASE_URL);
        assert_eq!(config.http.bind, DEFAULT_BIND);
        assert_eq!(config.git.root, PathBuf::from(DEFAULT_GIT_ROOT));
        assert_eq!(
            config.runner.queue_timeout_seconds,
            Some(DEFAULT_RUNNER_QUEUE_TIMEOUT_SECONDS)
        );
        assert!(config.runner.embedded_enabled);
        assert!(!config.runner.keep_workspace);
    }

    #[test]
    fn architecture_scanner_requires_an_immutable_image_and_a_supported_executor() {
        let image = format!(
            "registry.example/architecture-scanner@sha256:{}",
            "a".repeat(64)
        );
        for (mode, embedded, available) in [
            ("docker", "true", true),
            ("docker", "false", false),
            ("host", "true", false),
            ("kubernetes", "true", false),
            ("kubernetes", "false", true),
        ] {
            let config = RuntimeConfig::from_env_source(
                |name| match name {
                    "CICD_RUNNER_MODE" => Some(mode.into()),
                    "CICD_EMBEDDED_RUNNER_ENABLED" => Some(embedded.into()),
                    "CICD_ARCHITECTURE_SCANNER_IMAGE" => Some(image.clone()),
                    _ => None,
                },
                false,
            )
            .unwrap();
            assert_eq!(
                config.runner.architecture_scanner_image(),
                available.then_some(image.as_str())
            );
        }
        let error = RuntimeConfig::from_env_source(
            |name| (name == "CICD_ARCHITECTURE_SCANNER_IMAGE").then(|| "scanner:latest".into()),
            false,
        )
        .unwrap_err();
        assert_eq!(error.variable, "CICD_ARCHITECTURE_SCANNER_IMAGE");
    }

    #[test]
    fn runtime_config_normalizes_all_runtime_groups() {
        let key = BASE64.encode([5_u8; 32]);
        let config = RuntimeConfig::from_env_source(
            |name| match name {
                "CICD_DATABASE_URL" => Some(" postgres://db ".into()),
                "CICD_MIGRATIONS_DIR" => Some(" ./migrations ".into()),
                "CICD_BIND" => Some(" 127.0.0.1:8080 ".into()),
                "CICD_CORS_ALLOWED_ORIGINS" => Some(" https://ci.example ".into()),
                "CICD_AUTH_COOKIE_SECURE" => Some(" yes ".into()),
                "CICD_GIT_ROOT" => Some(" ./git ".into()),
                "CICD_GIT_INTERNAL_TOKEN" => Some(" internal-token ".into()),
                "CICD_ARTIFACTS_DIR" => Some(" ./artifacts ".into()),
                "CICD_ARTIFACT_RETENTION_DAYS" => Some(" 45 ".into()),
                "CICD_RUNNER_MODE" => Some(" host ".into()),
                "CICD_EMBEDDED_RUNNER_ENABLED" => Some(" off ".into()),
                "CICD_RUNNER_QUEUE_TIMEOUT_SECONDS" => Some(" 0 ".into()),
                "CICD_RUNNER_KEEP_WORKSPACE" => Some(" true ".into()),
                "CICD_RUNNER_DOCKER_NETWORK" => Some(" workspace_cicd ".into()),
                "CICD_RUNNER_SHARED_SOURCES_VOLUME" => Some(" runner_sources ".into()),
                "CICD_RUNNER_REGISTRATION_TOKEN" => Some(" reg-token ".into()),
                "CICD_AUTH_SECRET" => Some(" auth-secret ".into()),
                "CICD_SECRETS_KEY" => Some(key.clone()),
                _ => None,
            },
            true,
        )
        .unwrap();
        assert_eq!(config.database.url, "postgres://db");
        assert_eq!(
            config.database.migrations_dir,
            PathBuf::from("./migrations")
        );
        assert_eq!(config.http.bind, "127.0.0.1:8080");
        assert_eq!(
            config.http.cors_allowed_origins.as_deref(),
            Some("https://ci.example")
        );
        assert!(config.http.auth_cookie_secure);
        assert_eq!(config.git.root, PathBuf::from("./git"));
        assert_eq!(config.git.internal_token.as_deref(), Some("internal-token"));
        assert_eq!(config.artifacts.root, PathBuf::from("./artifacts"));
        assert_eq!(config.artifacts.retention_days, 45);
        assert_eq!(config.runner.mode, RunnerMode::HostShell);
        assert!(!config.runner.embedded_enabled);
        assert_eq!(config.runner.queue_timeout_seconds, None);
        assert!(config.runner.keep_workspace);
        assert_eq!(config.runner.docker_network, "workspace_cicd");
        assert_eq!(
            config.runner.shared_sources_volume.as_deref(),
            Some("runner_sources")
        );
        assert_eq!(
            config.runner.registration_token.as_deref(),
            Some("reg-token")
        );
        assert_eq!(config.auth.secret.as_deref(), Some("auth-secret"));
        assert_eq!(config.secrets.key, Some([5_u8; 32]));
    }

    #[test]
    fn embedded_runner_enabled_defaults_to_true_and_parses_boolish_values() {
        let name = "CICD_EMBEDDED_RUNNER_ENABLED";
        for (value, expected) in [
            (None, true),
            (Some(" "), true),
            (Some("true"), true),
            (Some("1"), true),
            (Some("false"), false),
            (Some("off"), false),
        ] {
            assert_eq!(
                bool_from_env(name, value.map(str::to_owned), true).unwrap(),
                expected
            );
        }
        assert!(bool_from_env(name, Some("maybe".into()), true).is_err());
    }

    #[test]
    fn runner_queue_timeout_defaults_to_one_day_and_can_be_disabled() {
        assert_eq!(
            runner_queue_timeout_seconds_from_env(None).unwrap(),
            Some(DEFAULT_RUNNER_QUEUE_TIMEOUT_SECONDS)
        );
        assert_eq!(
            runner_queue_timeout_seconds_from_env(Some(" ".to_string())).unwrap(),
            Some(DEFAULT_RUNNER_QUEUE_TIMEOUT_SECONDS)
        );
        assert_eq!(
            runner_queue_timeout_seconds_from_env(Some("0".to_string())).unwrap(),
            None
        );
        assert_eq!(
            runner_queue_timeout_seconds_from_env(Some("900".to_string())).unwrap(),
            Some(900)
        );
        assert!(runner_queue_timeout_seconds_from_env(Some("-1".to_string())).is_err());
        assert!(
            runner_queue_timeout_seconds_from_env(Some(
                (MAX_RUNNER_QUEUE_TIMEOUT_SECONDS + 1).to_string()
            ))
            .is_err()
        );
        assert!(runner_queue_timeout_seconds_from_env(Some("oops".to_string())).is_err());
    }

    #[test]
    fn runtime_config_rejects_dangerous_or_invalid_values() {
        for (name, value) in [
            ("CICD_SDLC_WORKSPACE_SUBJECT", "not-uuid"),
            (
                "CICD_SDLC_WORKSPACE_SUBJECT",
                "00000000-0000-0000-0000-000000000000",
            ),
            ("CICD_SDLC_WORKSPACE_OBSERVATION_ROOT", "relative/path"),
        ] {
            assert!(
                RuntimeConfig::from_env_source(|key| (key == name).then(|| value.into()), false)
                    .is_err()
            );
        }
        assert!(
            RuntimeConfig::from_env_source(
                |name| (name == "CICD_GIT_INTERNAL_TOKEN")
                    .then(|| INSECURE_GIT_INTERNAL_TOKEN.to_string()),
                false,
            )
            .unwrap_err()
            .to_string()
            .contains("CICD_GIT_INTERNAL_TOKEN")
        );
        assert!(runner_mode_from_env(Some("podman".into())).is_err());
        assert!(bool_from_env("CICD_TEST_BOOL", Some("maybe".into()), false).is_err());
        assert!(runner_queue_timeout_seconds_from_env(Some("-1".into())).is_err());
        assert!(artifact_retention_days_from_env(Some("0".into())).is_err());
        assert!(secrets_key_from_env(Some("not-base64".into())).is_err());
    }
}
