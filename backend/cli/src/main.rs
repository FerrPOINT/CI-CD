mod background;
mod commands;
mod dev_workspace;
use pdlc_cli_core::command::ErrorFormat;
use std::{path::PathBuf, time::Duration};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use pdlc_cli_core::{ApiClient as CoreApiClient, CliError, response};
use reqwest::{Method, RequestBuilder, Url, header};
use serde_json::{Map, Value, json};

#[derive(Parser)]
#[command(name = "cicd", about = "Forge CI/CD control-plane CLI")]
struct Cli {
    #[arg(long, env = "CICD_API_URL", default_value = "http://127.0.0.1:7711")]
    api_url: String,
    #[arg(long, env = "CICD_API_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// K5: config profile from ~/.config/forge-cli/config.toml (flag > CICD_PROFILE > default_profile).
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, env = "CICD_TIMEOUT_SECONDS", default_value_t = 60)]
    timeout_seconds: u64,
    #[arg(
        long,
        value_enum,
        env = "CICD_OUTPUT",
        default_value_t = OutputFormat::Json
    )]
    output: OutputFormat,
    #[arg(long, value_enum, default_value = "text")]
    error_format: ErrorFormat,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OutputFormat {
    Json,
    Ndjson,
    Table,
}

/// K5: stable process exit codes (see docs/CLI.md).
mod exit_code {
    pub const OK: u8 = 0;
    pub const USAGE: u8 = 2;
    pub const NETWORK_OR_SERVER: u8 = 3;
    pub const NOT_FOUND: u8 = 4;
    pub const UNAUTHORIZED: u8 = 5;
    pub const VALIDATION: u8 = 6;
}

/// K5: profile resolution order — --profile flag > CICD_PROFILE env >
/// `default_profile` key in the user config file. Config keys (toml):
/// `[profiles.<name>] api_url / token / output`.
fn load_profile_toml() -> Option<(String, toml::Value)> {
    let path = std::env::var_os("CICD_CONFIG")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| {
                PathBuf::from(home)
                    .join(".config")
                    .join("forge-cli")
                    .join("config.toml")
            })
        })?;
    let raw = std::fs::read_to_string(path).ok()?;
    let value: toml::Value = toml::from_str(&raw).ok()?;
    let default = value
        .get("default_profile")
        .and_then(toml::Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some((default, value))
}

struct ProfileOverrides {
    api_url: Option<String>,
    token: Option<String>,
    output: Option<OutputFormat>,
}

fn parse_output(s: &str) -> Option<OutputFormat> {
    match s {
        "json" => Some(OutputFormat::Json),
        "ndjson" => Some(OutputFormat::Ndjson),
        "table" => Some(OutputFormat::Table),
        _ => None,
    }
}

fn resolve_profile(flag: &Option<String>) -> Option<ProfileOverrides> {
    let (default, config) = load_profile_toml()?;
    let name = flag
        .clone()
        .or_else(|| std::env::var("CICD_PROFILE").ok())
        .unwrap_or(default);
    let section = config.get("profiles")?.get(&name)?;
    Some(ProfileOverrides {
        api_url: section
            .get("api_url")
            .and_then(|v| v.as_str())
            .map(String::from),
        token: section
            .get("token")
            .and_then(|v| v.as_str())
            .map(String::from),
        output: section
            .get("output")
            .and_then(|v| v.as_str())
            .and_then(parse_output),
    })
}

#[derive(Subcommand)]
enum Command {
    /// Чтение разрешённых исходников фонового запуска Fleet без workspace.
    Background {
        #[arg(long)]
        run_id: uuid::Uuid,
        #[command(subcommand)]
        command: background::Command,
    },
    /// Управляемые окружения разработки проекта.
    DevWorkspace {
        #[command(subcommand)]
        command: dev_workspace::Command,
    },
    #[command(flatten)]
    Work(commands::WorkCommand),
    /// K5: emit shell completions (bash/zsh/fish/powershell).
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    Pipeline {
        #[command(subcommand)]
        command: PipelineCommand,
    },
    Job {
        #[command(subcommand)]
        command: JobCommand,
    },
    Runner {
        #[command(subcommand)]
        command: RunnerCommand,
    },
    Secret {
        #[command(subcommand)]
        command: SecretCommand,
    },
    Artifact {
        #[command(subcommand)]
        command: ArtifactCommand,
    },
    Environment {
        #[command(subcommand)]
        command: EnvironmentCommand,
    },
    Deployment {
        #[command(subcommand)]
        command: DeploymentCommand,
    },
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    Webhook {
        #[command(subcommand)]
        command: WebhookCommand,
    },
    Notification {
        #[command(subcommand)]
        command: NotificationCommand,
    },
    Outbox {
        #[command(subcommand)]
        command: OutboxCommand,
    },
    Report {
        #[command(subcommand)]
        command: ReportCommand,
    },
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
    Member {
        #[command(subcommand)]
        command: MemberCommand,
    },
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
}

#[derive(Subcommand)]
enum ProjectCommand {
    List {
        #[arg(long)]
        limit: Option<u16>,
        #[arg(long)]
        offset: Option<u32>,
    },
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        repository_url: String,
        #[arg(long, default_value = "main")]
        branch: String,
    },
}

#[derive(Subcommand)]
enum PipelineCommand {
    Cancel {
        #[arg(long)]
        id: String,
    },
    Retry {
        #[arg(long)]
        id: String,
    },
    Wait {
        #[arg(long)]
        id: String,
        #[arg(long,default_value_t=600,value_parser=clap::value_parser!(u64).range(1..))]
        wait_timeout_seconds: u64,
        #[arg(long,default_value_t=2,value_parser=clap::value_parser!(u64).range(1..))]
        poll_interval_seconds: u64,
    },
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        limit: Option<u16>,
        #[arg(long)]
        offset: Option<u32>,
    },
    Run {
        #[arg(long)]
        project: String,
        #[arg(long, default_value = "main")]
        git_ref: String,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long="variable",value_parser=commands::parse_variable)]
        variables: Vec<(String, String)>,
        /// Exact task intent JSON; requires an explicit original idempotency key.
        #[arg(long)]
        task_intent: Option<String>,
        /// Retained delegated credential context, not a token or caller-issued permission.
        #[arg(long, requires_all = ["task_intent", "idempotency_key"])]
        credential_context: Option<String>,
    },
    Show {
        #[arg(long)]
        id: String,
    },
    /// Read the original task workspace receipt; null means preparation is pending.
    TaskWorkspace {
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long)]
        id: uuid::Uuid,
    },
}

#[derive(Subcommand)]
enum JobCommand {
    Retry {
        #[arg(long)]
        id: String,
    },
    /// Запустить ожидающую manual job через runner queue
    Play {
        #[arg(long)]
        id: String,
    },
    LogsPage {
        #[arg(long)]
        id: String,
        #[arg(long)]
        attempt: Option<String>,
        #[arg(long, conflicts_with = "before")]
        after: Option<u32>,
        #[arg(long, conflicts_with = "after")]
        before: Option<u32>,
        #[arg(long)]
        limit: Option<u16>,
        #[arg(long)]
        q: Option<String>,
    },
    /// Ручная смена статуса на running; для manual job используйте play
    Start {
        #[arg(long)]
        id: String,
    },
    Pass {
        #[arg(long)]
        id: String,
    },
    Fail {
        #[arg(long)]
        id: String,
    },
    Logs {
        #[arg(long)]
        id: String,
        #[arg(long)]
        attempt: Option<String>,
    },
    Log {
        #[arg(long)]
        id: String,
        #[arg(long)]
        message: String,
    },
    Attempts {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum RunnerCommand {
    List,
    Register {
        #[arg(long)]
        name: String,
        #[arg(long = "tag", value_delimiter = ',')]
        tags: Vec<String>,
    },
    Delete {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum SecretCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Set {
        #[arg(long)]
        project: String,
        #[arg(long)]
        key: String,
        #[arg(
            long,
            required_unless_present = "from_file",
            conflicts_with = "from_file"
        )]
        value: Option<String>,
        #[arg(long)]
        from_file: Option<String>,
    },
    Delete {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum ArtifactCommand {
    List {
        #[arg(long)]
        job: String,
    },
    Upload {
        #[arg(long)]
        job: String,
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "application/octet-stream")]
        content_type: String,
    },
    Download {
        #[arg(long)]
        id: String,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        overwrite: bool,
    },
}

#[derive(Subcommand)]
enum EnvironmentCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        protected: bool,
        #[arg(long)]
        required_approvals: Option<i32>,
        #[arg(long)]
        kubernetes_target_file: Option<PathBuf>,
    },
    Update {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        protected: Option<bool>,
        #[arg(long)]
        required_approvals: Option<i32>,
        #[arg(long)]
        kubernetes_target_file: Option<PathBuf>,
    },
    Delete {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum DeploymentCommand {
    List {
        #[arg(long)]
        environment: String,
    },
    Create {
        #[arg(long)]
        environment: String,
        #[arg(long)]
        git_ref: String,
        #[arg(long)]
        pipeline: Option<String>,
        #[arg(long)]
        source_pipeline: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    Approvals {
        #[arg(long)]
        id: String,
    },
    Approve {
        #[arg(long)]
        id: String,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        comment: Option<String>,
    },
    Reject {
        #[arg(long)]
        id: String,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        comment: Option<String>,
    },
    Rollback {
        #[arg(long)]
        id: String,
        #[arg(long)]
        git_ref: Option<String>,
    },
}

#[derive(Subcommand)]
enum ScheduleCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        cron: String,
        #[arg(long, default_value = "main")]
        git_ref: String,
        #[arg(long)]
        enabled: Option<bool>,
    },
    Update {
        #[arg(long)]
        id: String,
        #[arg(long)]
        cron: String,
        #[arg(long)]
        git_ref: String,
        #[arg(long)]
        enabled: Option<bool>,
    },
    Delete {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum WebhookCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        url: String,
        #[arg(long = "event", value_delimiter = ',')]
        events: Vec<String>,
        #[arg(long)]
        enabled: Option<bool>,
        #[arg(long)]
        secret: Option<String>,
    },
    Delete {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum NotificationCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Replace {
        #[arg(long)]
        project: String,
        #[arg(long = "config", value_name = "CHANNEL=TARGET")]
        configs: Vec<String>,
    },
    Events {
        #[arg(long)]
        project: String,
        #[arg(long)]
        limit: Option<u16>,
    },
}

#[derive(Subcommand)]
enum OutboxCommand {
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        limit: Option<u16>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        channel: Option<String>,
    },
    Show {
        #[arg(long)]
        id: String,
    },
    Requeue {
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum ReportCommand {
    Summary {
        #[arg(long)]
        project: String,
    },
}

#[derive(Subcommand)]
enum AuditCommand {
    List,
}

#[derive(Subcommand)]
enum UserCommand {
    List,
    Create {
        #[arg(long)]
        username: String,
        #[arg(long)]
        role: String,
        #[arg(long)]
        enabled: Option<bool>,
        #[arg(long)]
        password: Option<String>,
    },
    Update {
        #[arg(long)]
        id: String,
        #[arg(long)]
        username: String,
        #[arg(long)]
        role: String,
        #[arg(long)]
        enabled: Option<bool>,
        #[arg(long)]
        password: Option<String>,
    },
}

#[derive(Subcommand)]
enum MemberCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Upsert {
        #[arg(long)]
        project: String,
        #[arg(long)]
        user: String,
        #[arg(long)]
        role: String,
    },
    Remove {
        #[arg(long)]
        project: String,
        #[arg(long)]
        user: String,
    },
}

#[derive(Subcommand)]
enum TokenCommand {
    List,
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long = "scope", value_delimiter = ',')]
        scopes: Vec<String>,
        #[arg(long)]
        expires_in_days: Option<i32>,
    },
    Revoke {
        #[arg(long)]
        id: String,
    },
}

struct ApiClient {
    transport: CoreApiClient,
    secrets: Vec<String>,
    request_timeout: Duration,
}

impl ApiClient {
    fn new(api_url: String, token: Option<String>, timeout: Duration) -> anyhow::Result<Self> {
        let transport = CoreApiClient::new(
            &format!("{}/api/v1", api_url.trim_end_matches('/')),
            token.as_deref(),
            timeout,
        )?;
        let secrets = token
            .into_iter()
            .chain([transport.bearer_token().to_owned()])
            .flat_map(|value| [value.trim().to_owned(), value])
            .filter(|value| !value.is_empty())
            .collect();
        Ok(Self {
            secrets,
            request_timeout: timeout,
            transport,
        })
    }

    fn endpoint_with_query(
        &self,
        path: &str,
        params: &[(&str, Option<String>)],
    ) -> anyhow::Result<String> {
        let mut url = Url::parse(&format!("http://localhost{path}"))?;
        {
            let mut query = url.query_pairs_mut();
            for (key, value) in params {
                if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
                    query.append_pair(key, value);
                }
            }
        }
        Ok(format!(
            "{}{}",
            url.path(),
            url.query().map(|q| format!("?{q}")).unwrap_or_default()
        ))
    }

    fn get(&self, path: &str) -> anyhow::Result<RequestBuilder> {
        Ok(self.transport.request(Method::GET, path)?)
    }

    fn get_query(
        &self,
        path: &str,
        params: &[(&str, Option<String>)],
    ) -> anyhow::Result<RequestBuilder> {
        self.get(&self.endpoint_with_query(path, params)?)
    }

    fn get_segments(
        &self,
        segments: &[&str],
        params: &[(&str, Option<String>)],
    ) -> anyhow::Result<RequestBuilder> {
        let pairs: Vec<_> = params
            .iter()
            .filter_map(|(key, value)| value.as_deref().map(|value| (*key, value)))
            .collect();
        Ok(self
            .transport
            .request_segments(Method::GET, segments)?
            .query(&pairs))
    }

    fn post(&self, path: &str) -> anyhow::Result<RequestBuilder> {
        Ok(self.transport.request(Method::POST, path)?)
    }

    fn post_segments(&self, segments: &[&str]) -> anyhow::Result<RequestBuilder> {
        Ok(self.transport.request_segments(Method::POST, segments)?)
    }

    fn patch(&self, path: &str) -> anyhow::Result<RequestBuilder> {
        Ok(self.transport.request(Method::PATCH, path)?)
    }

    fn put(&self, path: &str) -> anyhow::Result<RequestBuilder> {
        Ok(self.transport.request(Method::PUT, path)?)
    }

    fn delete(&self, path: &str) -> anyhow::Result<RequestBuilder> {
        Ok(self.transport.request(Method::DELETE, path)?)
    }

    async fn json(&self, request: RequestBuilder) -> anyhow::Result<Value> {
        response::json_response(request, &self.secrets).await
    }

    async fn download(&self, request: RequestBuilder) -> anyhow::Result<Vec<u8>> {
        response::bytes_response(request, &self.secrets).await
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let matches = match Cli::command().try_get_matches() {
        Ok(matches) => matches,
        Err(error) => return pdlc_cli_core::command::parse_error(error, &["--variable"]),
    };
    let explicit_url =
        matches.value_source("api_url") == Some(clap::parser::ValueSource::CommandLine);
    let explicit_output =
        matches.value_source("output") == Some(clap::parser::ValueSource::CommandLine);
    let mut cli =
        <Cli as clap::FromArgMatches>::from_arg_matches(&matches).expect("validated arguments");
    // K5: profile file fills ONLY the gaps — explicit flags/env always win.
    if let Some(over) = resolve_profile(&cli.profile) {
        if !explicit_url && std::env::var_os("CICD_API_URL").is_none() {
            cli.api_url = over.api_url.unwrap_or(cli.api_url);
        }
        if std::env::var_os("CICD_API_TOKEN").is_none() {
            cli.token = cli.token.or(over.token);
        }
        if !explicit_output && std::env::var_os("CICD_OUTPUT").is_none() {
            cli.output = over.output.unwrap_or(cli.output);
        }
    }
    if cli.timeout_seconds == 0 {
        response::report(
            &anyhow::anyhow!("--timeout-seconds must be greater than 0"),
            cli.error_format,
            &[],
        );
        return exit(exit_code::USAGE);
    }
    if let Command::Completions { shell } = &cli.command {
        let mut cmd = Cli::command();
        let name = cmd.get_name().to_string();
        clap_complete::generate(*shell, &mut cmd, name, &mut std::io::stdout());
        return exit(exit_code::OK);
    }
    let error_format = cli.error_format;
    let is_wait = matches!(
        &cli.command,
        Command::Pipeline {
            command: PipelineCommand::Wait { .. }
        }
    );
    let mut sensitive = Vec::new();
    if let Command::Pipeline {
        command: PipelineCommand::Run { variables, .. },
    } = &cli.command
    {
        sensitive.extend(variables.iter().map(|(_, value)| value.clone()));
    }
    if let Command::Secret {
        command: SecretCommand::Set {
            value, from_file, ..
        },
    } = &mut cli.command
    {
        match pdlc_cli_core::command::text_input(value.take(), from_file.take()) {
            Ok(Some(text)) => {
                sensitive.push(text.clone());
                *value = Some(text);
            }
            Ok(None) => {
                response::report(&anyhow::anyhow!("Secret обязателен"), error_format, &[]);
                return exit(exit_code::USAGE);
            }
            Err(e) => {
                response::report(&e.into(), error_format, &[]);
                return exit(exit_code::USAGE);
            }
        }
    }
    if let Command::Webhook {
        command: WebhookCommand::Create {
            secret: Some(secret),
            ..
        },
    } = &cli.command
    {
        sensitive.push(secret.clone());
    }
    if let Command::User {
        command:
            UserCommand::Create {
                password: Some(password),
                ..
            },
    } = &cli.command
    {
        sensitive.push(password.clone());
    }
    let output = cli.output;
    let timeout = Duration::from_secs(cli.timeout_seconds);
    if let Some(token) = std::env::var_os("CICD_PR_API_TOKEN") {
        match pr_token(&cli.command, token) {
            Ok(Some(token)) => cli.token = Some(token),
            Ok(None) => {}
            Err(error) => {
                response::report(&error, error_format, &[]);
                return exit(exit_code::USAGE);
            }
        }
    }
    let mut api = match ApiClient::new(cli.api_url, cli.token, timeout) {
        Ok(api) => api,
        Err(err) => {
            response::report(&err, error_format, &sensitive);
            return exit(exit_code::USAGE);
        }
    };
    api.secrets.extend(sensitive);
    let value = match execute(&api, cli.command).await {
        Ok(value) => value,
        Err(err) => {
            response::report(&err, error_format, &api.secrets);
            return exit(classify_error(&err));
        }
    };
    if let Err(err) = print_output(&value, output) {
        response::report(&err, error_format, &api.secrets);
        return exit(exit_code::USAGE);
    }
    if is_wait
        && matches!(
            value
                .get("pipeline")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str),
            Some("failed" | "canceled")
        )
    {
        return exit(exit_code::NETWORK_OR_SERVER);
    }
    exit(exit_code::OK)
}

fn pr_token(command: &Command, token: std::ffi::OsString) -> anyhow::Result<Option<String>> {
    if !matches!(command, Command::Work(commands::WorkCommand::Pr { .. })) {
        return Ok(None);
    }
    let token = token
        .into_string()
        .map_err(|_| anyhow::anyhow!("Invalid CICD_PR_API_TOKEN"))?;
    anyhow::ensure!(
        !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()),
        "Invalid CICD_PR_API_TOKEN"
    );
    Ok(Some(token))
}

#[cfg(test)]
#[test]
fn configured_pr_token_is_required_only_for_pr_commands() {
    let pr = Cli::parse_from(["cicd", "pr", "get", "--repo", "example", "--number", "1"]);
    let other = Cli::parse_from(["cicd", "project", "list"]);
    assert!(pr_token(&pr.command, "".into()).is_err());
    assert!(pr_token(&other.command, "".into()).unwrap().is_none());
    assert!(pr_token(&pr.command, "fixture\ntoken".into()).is_err());
    assert_eq!(
        pr_token(&pr.command, "fixture-token".into())
            .unwrap()
            .as_deref(),
        Some("fixture-token")
    );
}

#[cfg(test)]
#[tokio::test]
async fn qualified_repository_pr_commands_send_the_repository_as_one_segment() {
    use axum::{Json, Router, extract::Request};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(|request: Request| async move {
        let (parts, body) = request.into_parts();
        let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
        Json(json!({
            "method": parts.method.as_str(),
            "path": parts.uri.path(),
            "body": serde_json::from_slice::<Value>(&bytes).ok(),
        }))
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let api = ApiClient::new(origin, Some("fixture-token".into()), Duration::from_secs(2)).unwrap();
    let tracker_id = "00000000-0000-4000-8000-000000000001";
    let task_id = "00000000-0000-4000-8000-000000000002";
    let create = Cli::parse_from([
        "cicd",
        "pr",
        "create",
        "--repo",
        "team/shop",
        "--tracker-instance-id",
        tracker_id,
        "--task-id",
        task_id,
        "--title",
        "Fixture",
        "--source-branch",
        "sdlc/example",
        "--target-branch",
        "main",
    ]);
    let response = execute(&api, create.command).await.unwrap();
    assert_eq!(response["method"], "POST");
    assert_eq!(response["path"], "/api/v1/repos/team%2Fshop/pulls");
    assert_eq!(response["body"]["repository_name"], "team/shop");
    assert_eq!(
        response["body"]["primary_task"],
        json!({ "tracker_instance_id": tracker_id, "task_id": task_id }),
    );

    let get = Cli::parse_from(["cicd", "pr", "get", "--repo", "team/shop", "--number", "1"]);
    let response = execute(&api, get.command).await.unwrap();
    assert_eq!(response["method"], "GET");
    assert_eq!(response["path"], "/api/v1/repos/team%2Fshop/pulls/1");

    let list = Cli::parse_from(["cicd", "pr", "list", "--repo", "team/shop"]);
    let response = execute(&api, list.command).await.unwrap();
    assert_eq!(response["method"], "GET");
    assert_eq!(response["path"], "/api/v1/repos/team%2Fshop/pulls");

    let close = Cli::parse_from([
        "cicd",
        "pr",
        "close",
        "--repo",
        "team/shop",
        "--number",
        "1",
    ]);
    let response = execute(&api, close.command).await.unwrap();
    assert_eq!(response["method"], "POST");
    assert_eq!(response["path"], "/api/v1/repos/team%2Fshop/pulls/1/action");
    assert_eq!(response["body"], json!({ "action": "close" }));
    server.abort();
}

fn exit(code: u8) -> std::process::ExitCode {
    std::process::ExitCode::from(code)
}

/// K5: map error chains to stable exit codes (network/4xx/5xx).
fn classify_error(err: &anyhow::Error) -> u8 {
    if let Some(error) = err.downcast_ref::<response::ApiFailure>() {
        return match error.status {
            Some(401 | 403) => exit_code::UNAUTHORIZED,
            Some(404) => exit_code::NOT_FOUND,
            Some(400 | 422) => exit_code::VALIDATION,
            Some(500..=599) | None => exit_code::NETWORK_OR_SERVER,
            _ => exit_code::USAGE,
        };
    }
    if let Some(error) = err.downcast_ref::<CliError>() {
        return match error {
            CliError::Unauthorized => exit_code::UNAUTHORIZED,
            CliError::Unavailable => exit_code::NETWORK_OR_SERVER,
            CliError::Rejected(status) if status.as_u16() == 404 => exit_code::NOT_FOUND,
            CliError::Rejected(status) if status.as_u16() == 400 || status.as_u16() == 422 => {
                exit_code::VALIDATION
            }
            _ => exit_code::USAGE,
        };
    }
    let rendered = format!("{err:#}");
    for cause in err.chain() {
        let text = cause.to_string();
        if text.contains("status Some(1)") || text.contains("500 Internal Server Error") {
            return exit_code::NETWORK_OR_SERVER;
        }
        if text.contains("401") || text.contains("unauthorized") {
            return exit_code::UNAUTHORIZED;
        }
        if text.contains("404") || text.contains("not_found") || text.contains("not found") {
            return exit_code::NOT_FOUND;
        }
        if text.contains("400") || text.contains("422") || text.contains("validation") {
            return exit_code::VALIDATION;
        }
        if text.contains("error sending request")
            || text.contains("dns error")
            || text.contains("Connection refused")
        {
            return exit_code::NETWORK_OR_SERVER;
        }
    }
    let _ = rendered;
    exit_code::USAGE
}

async fn execute(api: &ApiClient, command: Command) -> anyhow::Result<Value> {
    match command {
        Command::Background { run_id, command } => background::execute(api, run_id, command).await,
        Command::Work(command) => commands::execute(api, command).await,
        Command::DevWorkspace { command } => dev_workspace::execute(api, command).await,
        // Completions is handled in main() before the API client exists.
        Command::Completions { .. } => Ok(Value::Null),
        Command::Project { command } => project(api, command).await,
        Command::Pipeline { command } => pipeline(api, command).await,
        Command::Job { command } => job(api, command).await,
        Command::Runner { command } => runner(api, command).await,
        Command::Secret { command } => secret(api, command).await,
        Command::Artifact { command } => artifact(api, command).await,
        Command::Environment { command } => environment(api, command).await,
        Command::Deployment { command } => deployment(api, command).await,
        Command::Schedule { command } => schedule(api, command).await,
        Command::Webhook { command } => webhook(api, command).await,
        Command::Notification { command } => notification(api, command).await,
        Command::Outbox { command } => outbox(api, command).await,
        Command::Report { command } => report(api, command).await,
        Command::Audit { command } => audit(api, command).await,
        Command::User { command } => user(api, command).await,
        Command::Member { command } => member(api, command).await,
        Command::Token { command } => token(api, command).await,
    }
}

async fn project(api: &ApiClient, command: ProjectCommand) -> anyhow::Result<Value> {
    match command {
        ProjectCommand::List { limit, offset } => {
            let request = api.get_query(
                "/projects",
                &[
                    ("limit", limit.map(|value| value.to_string())),
                    ("offset", offset.map(|value| value.to_string())),
                ],
            )?;
            api.json(request).await
        }
        ProjectCommand::Create {
            name,
            repository_url,
            branch,
        } => {
            api.json(api.post("/projects")?.json(&json!({
                "name": name,
                "repository_url": repository_url,
                "default_branch": branch,
            })))
            .await
        }
    }
}

async fn pipeline(api: &ApiClient, command: PipelineCommand) -> anyhow::Result<Value> {
    match command {
        PipelineCommand::Cancel { id } => {
            api.json(api.post(&format!("/pipelines/{id}/cancel"))?)
                .await
        }
        PipelineCommand::Retry { id } => {
            api.json(api.post(&format!("/pipelines/{id}/retry"))?).await
        }
        PipelineCommand::Wait {
            id,
            wait_timeout_seconds,
            poll_interval_seconds,
        } => commands::wait_pipeline(api, &id, wait_timeout_seconds, poll_interval_seconds).await,
        PipelineCommand::List {
            project,
            limit,
            offset,
        } => {
            let request = api.get_query(
                &format!("/projects/{project}/pipelines"),
                &[
                    ("limit", limit.map(|value| value.to_string())),
                    ("offset", offset.map(|value| value.to_string())),
                ],
            )?;
            let page = api.json(request).await?;
            page.get("items")
                .filter(|items| items.is_array())
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("Invalid pipeline page"))
        }
        PipelineCommand::Run {
            project,
            git_ref,
            idempotency_key,
            variables,
            task_intent,
            credential_context,
        } => {
            if task_intent.is_some() && idempotency_key.is_none() {
                anyhow::bail!("Task intent требует explicit original --idempotency-key");
            }
            if task_intent.as_deref() == Some("-") && credential_context.as_deref() == Some("-") {
                anyhow::bail!("Task intent и credential context требуют разные input streams");
            }
            let mut body = json!({"git_ref":git_ref,"variables":variables.into_iter().collect::<std::collections::BTreeMap<_,_>>()});
            if let Some(file) = task_intent {
                let raw = pdlc_cli_core::command::read_text(&file)?;
                if raw.len() > 16 * 1024 {
                    anyhow::bail!("Task intent превышает16KiB");
                }
                let value: serde_json::Value = serde_json::from_str(&raw)
                    .map_err(|_| anyhow::anyhow!("Некорректный task intent JSON"))?;
                if !value.is_object() {
                    anyhow::bail!("Ожидается task intent object");
                }
                body["task_intent"] = value;
            }
            if let Some(file) = credential_context {
                let raw = pdlc_cli_core::command::read_text(&file)?;
                if raw.len() > 16 * 1024 {
                    anyhow::bail!("Credential context превышает16KiB");
                }
                let value: Value = serde_json::from_str(&raw)
                    .map_err(|_| anyhow::anyhow!("Некорректный credential context JSON"))?;
                if !value.is_object() {
                    anyhow::bail!("Ожидается credential context object");
                }
                body["credential_context"] = value;
            }
            let idempotency_key =
                idempotency_key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            api.json(
                api.post(&format!("/projects/{project}/pipelines"))?
                    .header("Idempotency-Key", idempotency_key)
                    .json(&body),
            )
            .await
        }
        PipelineCommand::Show { id } => api.json(api.get(&format!("/pipelines/{id}"))?).await,
        PipelineCommand::TaskWorkspace { project, id } => {
            api.json(api.get(&format!(
                "/projects/{project}/pipelines/{id}/task-workspace"
            ))?)
            .await
        }
    }
}

async fn job(api: &ApiClient, command: JobCommand) -> anyhow::Result<Value> {
    match command {
        JobCommand::Play { id } => api.json(api.post(&format!("/jobs/{id}/start"))?).await,
        JobCommand::Retry { id } => api.json(api.post(&format!("/jobs/{id}/retry"))?).await,
        JobCommand::LogsPage {
            id,
            attempt,
            after,
            before,
            limit,
            q,
        } => {
            let path = job_log_page_path(&id, attempt.as_deref());
            api.json(api.get_query(
                &path,
                &[
                    ("after", after.map(|v| v.to_string())),
                    ("before", before.map(|v| v.to_string())),
                    ("limit", limit.map(|v| v.to_string())),
                    ("q", q),
                ],
            )?)
            .await
        }
        JobCommand::Start { id } => set_job_status(api, &id, "running").await,
        JobCommand::Pass { id } => set_job_status(api, &id, "success").await,
        JobCommand::Fail { id } => set_job_status(api, &id, "failed").await,
        JobCommand::Logs { id, attempt } => job_log_snapshot(api, &id, attempt).await,
        JobCommand::Log { id, message } => {
            api.json(
                api.post(&format!("/jobs/{id}/logs"))?
                    .json(&json!({"message": message})),
            )
            .await
        }
        JobCommand::Attempts { id } => {
            list_resource_rows(api, &format!("/jobs/{id}/attempts")).await
        }
    }
}

fn job_log_page_path(job: &str, attempt: Option<&str>) -> String {
    match attempt {
        Some(attempt) => format!("/jobs/{job}/attempts/{attempt}/logs/page"),
        None => format!("/jobs/{job}/logs/page"),
    }
}

async fn job_log_snapshot(
    api: &ApiClient,
    job: &str,
    mut attempt: Option<String>,
) -> anyhow::Result<Value> {
    let mut after = 0;
    let mut snapshot_total = None;
    let mut logs = Vec::new();
    loop {
        let path = job_log_page_path(job, attempt.as_deref());
        let page = api
            .json(api.get(&path)?.query(&[("after", after), ("limit", 200)]))
            .await?;
        let items = page["items"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Expected log page items"))?;
        let total = page["total"]
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| anyhow::anyhow!("Expected log page total"))?;
        // Keep the size and attempt from the first request while appends or retries continue.
        let snapshot_size = *snapshot_total.get_or_insert(total);
        logs.extend(items.iter().take(snapshot_size - logs.len()).cloned());
        if logs.len() == snapshot_size {
            return Ok(Value::Array(logs));
        }
        after = page["next_after"]
            .as_i64()
            .filter(|next| *next > after && !items.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Log page stopped before the snapshot was complete"))?;
        if attempt.is_none() {
            let attempt_id = items
                .first()
                .and_then(|item| item["attempt_id"].as_str())
                .ok_or_else(|| anyhow::anyhow!("Expected the snapshot attempt ID"))?;
            attempt = Some(uuid::Uuid::parse_str(attempt_id)?.to_string());
        }
    }
}

async fn set_job_status(api: &ApiClient, id: &str, status: &str) -> anyhow::Result<Value> {
    api.json(
        api.post(&format!("/jobs/{id}/status"))?
            .json(&json!({"status": status})),
    )
    .await
}

async fn list_resource_rows(api: &ApiClient, path: &str) -> anyhow::Result<Value> {
    let mut rows = Vec::new();
    let limit = 100;
    loop {
        let page = api
            .json(
                api.get(path)?
                    .query(&[("limit", limit), ("offset", rows.len())]),
            )
            .await?;
        let items = page["items"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Expected resource page items"))?;
        let total = page["total"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("Expected resource page total"))?;
        rows.extend_from_slice(items);
        if rows.len() as u64 >= total {
            return Ok(Value::Array(rows));
        }
        anyhow::ensure!(
            !items.is_empty(),
            "Resource page ended before the reported total"
        );
    }
}

async fn runner(api: &ApiClient, command: RunnerCommand) -> anyhow::Result<Value> {
    match command {
        RunnerCommand::List => list_resource_rows(api, "/runners").await,
        RunnerCommand::Register { name, tags } => {
            api.json(api.post("/runners")?.json(&json!({
                "name": name,
                "tags": clean_values(tags),
            })))
            .await
        }
        RunnerCommand::Delete { id } => api.json(api.delete(&format!("/runners/{id}"))?).await,
    }
}

async fn secret(api: &ApiClient, command: SecretCommand) -> anyhow::Result<Value> {
    match command {
        SecretCommand::List { project } => {
            list_resource_rows(api, &format!("/projects/{project}/secrets")).await
        }
        SecretCommand::Set {
            project,
            key,
            value,
            from_file,
        } => {
            api.json(
                api.post(&format!("/projects/{project}/secrets"))?
                    .json(&json!({"key": key, "value": pdlc_cli_core::command::text_input(value,from_file)?.ok_or_else(||anyhow::anyhow!("Secret обязателен"))?})),
            )
            .await
        }
        SecretCommand::Delete { id } => api.json(api.delete(&format!("/secrets/{id}"))?).await,
    }
}

async fn artifact(api: &ApiClient, command: ArtifactCommand) -> anyhow::Result<Value> {
    match command {
        ArtifactCommand::List { job } => {
            list_resource_rows(api, &format!("/jobs/{job}/artifacts")).await
        }
        ArtifactCommand::Upload {
            job,
            file,
            name,
            content_type,
        } => {
            let bytes = std::fs::read(&file)?;
            let artifact_name = name.unwrap_or_else(|| {
                file.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("artifact.bin")
                    .to_string()
            });
            api.json(
                api.post(&format!("/jobs/{job}/artifacts"))?
                    .header("X-Artifact-Name", artifact_name)
                    .header(header::CONTENT_TYPE, content_type)
                    .body(bytes),
            )
            .await
        }
        ArtifactCommand::Download {
            id,
            output,
            overwrite,
        } => {
            pdlc_cli_core::command::check_destination(&output, overwrite)?;
            let bytes = api
                .download(api.get(&format!("/artifacts/{id}/download"))?)
                .await?;
            pdlc_cli_core::command::save_download(&output, &bytes, overwrite)?;
            Ok(json!({"saved": output.display().to_string(), "bytes": bytes.len()}))
        }
    }
}

async fn environment(api: &ApiClient, command: EnvironmentCommand) -> anyhow::Result<Value> {
    match command {
        EnvironmentCommand::List { project } => {
            list_resource_rows(api, &format!("/projects/{project}/environments")).await
        }
        EnvironmentCommand::Create {
            project,
            name,
            url,
            protected,
            required_approvals,
            kubernetes_target_file,
        } => {
            let mut body = json!({"name":name,"url":url,"protected":protected,"required_approvals":required_approvals});
            if let Some(path) = kubernetes_target_file {
                body["kubernetes_target"] = read_environment_target(path)?;
            }
            api.json(
                api.post(&format!("/projects/{project}/environments"))?
                    .json(&body),
            )
            .await
        }
        EnvironmentCommand::Update {
            id,
            name,
            url,
            status,
            protected,
            required_approvals,
            kubernetes_target_file,
        } => {
            let mut body = Map::new();
            insert_optional(&mut body, "name", name);
            insert_optional(&mut body, "url", url);
            insert_optional(&mut body, "status", status);
            insert_optional_bool(&mut body, "protected", protected);
            insert_optional_i32(&mut body, "required_approvals", required_approvals);
            if let Some(path) = kubernetes_target_file {
                body.insert("kubernetes_target".into(), read_environment_target(path)?);
            }
            api.json(
                api.patch(&format!("/environments/{id}"))?
                    .json(&Value::Object(body)),
            )
            .await
        }
        EnvironmentCommand::Delete { id } => {
            api.json(api.delete(&format!("/environments/{id}"))?).await
        }
    }
}

fn read_environment_target(path: PathBuf) -> anyhow::Result<Value> {
    use std::io::Read;
    let input: Box<dyn Read> = if path.as_os_str() == "-" {
        Box::new(std::io::stdin())
    } else {
        Box::new(std::fs::File::open(path)?)
    };
    let mut bytes = Vec::new();
    input.take(65537).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 65536, "Kubernetes target exceeds 64 KiB");
    Ok(serde_json::from_slice(&bytes)?)
}

async fn deployment(api: &ApiClient, command: DeploymentCommand) -> anyhow::Result<Value> {
    match command {
        DeploymentCommand::List { environment } => {
            list_resource_rows(api, &format!("/environments/{environment}/deployments")).await
        }
        DeploymentCommand::Create {
            environment,
            git_ref,
            pipeline,
            source_pipeline,
            status,
        } => {
            let mut body = Map::new();
            body.insert("git_ref".into(), Value::String(git_ref));
            insert_optional(&mut body, "pipeline_id", pipeline);
            insert_optional(&mut body, "source_pipeline_id", source_pipeline);
            insert_optional(&mut body, "status", status);
            api.json(
                api.post(&format!("/environments/{environment}/deployments"))?
                    .json(&Value::Object(body)),
            )
            .await
        }
        DeploymentCommand::Approvals { id } => {
            api.json(api.get(&format!("/deployments/{id}/approvals"))?)
                .await
        }
        DeploymentCommand::Approve { id, actor, comment } => {
            deployment_approval(api, &id, "approved", actor, comment).await
        }
        DeploymentCommand::Reject { id, actor, comment } => {
            deployment_approval(api, &id, "rejected", actor, comment).await
        }
        DeploymentCommand::Rollback { id, git_ref } => {
            let mut body = Map::new();
            insert_optional(&mut body, "git_ref", git_ref);
            api.json(
                api.post(&format!("/deployments/{id}/rollback"))?
                    .json(&Value::Object(body)),
            )
            .await
        }
    }
}

async fn deployment_approval(
    api: &ApiClient,
    id: &str,
    decision: &str,
    actor: Option<String>,
    comment: Option<String>,
) -> anyhow::Result<Value> {
    let mut body = Map::new();
    body.insert("decision".into(), Value::String(decision.to_owned()));
    insert_optional(&mut body, "actor", actor);
    insert_optional(&mut body, "comment", comment);
    api.json(
        api.post(&format!("/deployments/{id}/approvals"))?
            .json(&Value::Object(body)),
    )
    .await
}

async fn schedule(api: &ApiClient, command: ScheduleCommand) -> anyhow::Result<Value> {
    match command {
        ScheduleCommand::List { project } => {
            list_resource_rows(api, &format!("/projects/{project}/schedules")).await
        }
        ScheduleCommand::Create {
            project,
            cron,
            git_ref,
            enabled,
        } => {
            api.json(
                api.post(&format!("/projects/{project}/schedules"))?
                    .json(&json!({"cron": cron, "git_ref": git_ref, "enabled": enabled})),
            )
            .await
        }
        ScheduleCommand::Update {
            id,
            cron,
            git_ref,
            enabled,
        } => {
            api.json(
                api.patch(&format!("/schedules/{id}"))?
                    .json(&json!({"cron": cron, "git_ref": git_ref, "enabled": enabled})),
            )
            .await
        }
        ScheduleCommand::Delete { id } => api.json(api.delete(&format!("/schedules/{id}"))?).await,
    }
}

async fn webhook(api: &ApiClient, command: WebhookCommand) -> anyhow::Result<Value> {
    match command {
        WebhookCommand::List { project } => {
            api.json(api.get(&format!("/projects/{project}/webhooks"))?)
                .await
        }
        WebhookCommand::Create {
            project,
            url,
            events,
            enabled,
            secret,
        } => {
            api.json(
                api.post(&format!("/projects/{project}/webhooks"))?
                    .json(&json!({
                        "url": url,
                        "events": clean_values(events),
                        "enabled": enabled,
                        "secret": secret,
                    })),
            )
            .await
        }
        WebhookCommand::Delete { id } => api.json(api.delete(&format!("/webhooks/{id}"))?).await,
    }
}

async fn notification(api: &ApiClient, command: NotificationCommand) -> anyhow::Result<Value> {
    match command {
        NotificationCommand::List { project } => {
            api.json(api.get(&format!("/projects/{project}/notifications"))?)
                .await
        }
        NotificationCommand::Replace { project, configs } => {
            let body = configs
                .into_iter()
                .map(parse_notification_config)
                .collect::<anyhow::Result<Vec<_>>>()?;
            api.json(
                api.put(&format!("/projects/{project}/notifications"))?
                    .json(&body),
            )
            .await
        }
        NotificationCommand::Events { project, limit } => {
            let request = api.get_query(
                &format!("/projects/{project}/notification-events"),
                &[("limit", limit.map(|value| value.to_string()))],
            )?;
            api.json(request).await
        }
    }
}

async fn outbox(api: &ApiClient, command: OutboxCommand) -> anyhow::Result<Value> {
    match command {
        OutboxCommand::List {
            project,
            limit,
            status,
            channel,
        } => {
            let request = api.get_query(
                &format!("/projects/{project}/outbox-deliveries"),
                &[
                    ("limit", limit.map(|value| value.to_string())),
                    ("status", status),
                    ("channel", channel),
                ],
            )?;
            api.json(request).await
        }
        OutboxCommand::Show { id } => {
            api.json(api.get(&format!("/outbox-deliveries/{id}"))?)
                .await
        }
        OutboxCommand::Requeue { id } => {
            api.json(api.post(&format!("/outbox-deliveries/{id}/requeue"))?)
                .await
        }
    }
}

async fn report(api: &ApiClient, command: ReportCommand) -> anyhow::Result<Value> {
    match command {
        ReportCommand::Summary { project } => {
            api.json(api.get(&format!("/projects/{project}/reports/summary"))?)
                .await
        }
    }
}

async fn audit(api: &ApiClient, command: AuditCommand) -> anyhow::Result<Value> {
    match command {
        AuditCommand::List => api.json(api.get("/audit-log")?).await,
    }
}

async fn user(api: &ApiClient, command: UserCommand) -> anyhow::Result<Value> {
    match command {
        UserCommand::List => api.json(api.get("/users")?).await,
        UserCommand::Create {
            username,
            role,
            enabled,
            password,
        } => {
            api.json(api.post("/users")?.json(&json!({
                "username": username,
                "role": role,
                "enabled": enabled,
                "password": password,
            })))
            .await
        }
        UserCommand::Update {
            id,
            username,
            role,
            enabled,
            password,
        } => {
            api.json(api.patch(&format!("/users/{id}"))?.json(&json!({
                "username": username,
                "role": role,
                "enabled": enabled,
                "password": password,
            })))
            .await
        }
    }
}

async fn member(api: &ApiClient, command: MemberCommand) -> anyhow::Result<Value> {
    match command {
        MemberCommand::List { project } => {
            api.json(api.get(&format!("/projects/{project}/memberships"))?)
                .await
        }
        MemberCommand::Upsert {
            project,
            user,
            role,
        } => {
            api.json(
                api.post(&format!("/projects/{project}/memberships"))?
                    .json(&json!({"user_id": user, "role": role})),
            )
            .await
        }
        MemberCommand::Remove { project, user } => {
            api.json(api.delete(&format!("/projects/{project}/memberships/{user}"))?)
                .await
        }
    }
}

async fn token(api: &ApiClient, command: TokenCommand) -> anyhow::Result<Value> {
    match command {
        TokenCommand::List => api.json(api.get("/api-tokens")?).await,
        TokenCommand::Create {
            name,
            user,
            project,
            scopes,
            expires_in_days,
        } => {
            let mut body = Map::new();
            body.insert("name".into(), Value::String(name));
            insert_optional(&mut body, "user_id", user);
            insert_optional(&mut body, "project_id", project);
            insert_optional_i32(&mut body, "expires_in_days", expires_in_days);
            let scopes = clean_values(scopes);
            if !scopes.is_empty() {
                body.insert(
                    "scopes".into(),
                    Value::Array(scopes.into_iter().map(Value::String).collect()),
                );
            }
            api.json(api.post("/api-tokens")?.json(&Value::Object(body)))
                .await
        }
        TokenCommand::Revoke { id } => api.json(api.delete(&format!("/api-tokens/{id}"))?).await,
    }
}

fn insert_optional(body: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(value) = value {
        body.insert(key.to_string(), Value::String(value));
    }
}

fn insert_optional_i32(body: &mut Map<String, Value>, key: &str, value: Option<i32>) {
    if let Some(value) = value {
        body.insert(key.to_string(), Value::Number(value.into()));
    }
}

fn insert_optional_bool(body: &mut Map<String, Value>, key: &str, value: Option<bool>) {
    if let Some(value) = value {
        body.insert(key.to_string(), Value::Bool(value));
    }
}

fn clean_values(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

fn parse_notification_config(raw: String) -> anyhow::Result<Value> {
    let Some((channel, target)) = raw.split_once('=') else {
        anyhow::bail!("notification config must use CHANNEL=TARGET");
    };
    let channel = channel.trim();
    let target = target.trim();
    if channel.is_empty() || target.is_empty() {
        anyhow::bail!("notification channel and target are required");
    }
    Ok(json!({"channel": channel, "target": target, "enabled": true}))
}

fn print_output(value: &Value, format: OutputFormat) -> anyhow::Result<()> {
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(value)?),
        // K5: one compact JSON document per line — array items stream as
        // records, single objects print once. jq/ndjson-friendly.
        OutputFormat::Ndjson => match value {
            Value::Array(items) => {
                for item in items {
                    println!("{}", serde_json::to_string(item)?);
                }
            }
            single => println!("{}", serde_json::to_string(single)?),
        },
        OutputFormat::Table => print_table(value),
    }
    Ok(())
}

fn print_table(value: &Value) {
    match value {
        Value::Array(items) => print_array_table(items),
        Value::Object(map) => {
            for (key, value) in map {
                println!("{key}\t{}", table_cell(value));
            }
        }
        value => println!("{}", table_cell(value)),
    }
}

fn print_array_table(items: &[Value]) {
    if items.is_empty() {
        return;
    }
    let Some(columns) = items.iter().find_map(|item| {
        item.as_object()
            .map(|map| map.keys().cloned().collect::<Vec<_>>())
    }) else {
        for item in items {
            println!("{}", table_cell(item));
        }
        return;
    };
    println!("{}", columns.join("\t"));
    for item in items {
        let Some(map) = item.as_object() else {
            println!("{}", table_cell(item));
            continue;
        };
        let row = columns
            .iter()
            .map(|column| map.get(column).map(table_cell).unwrap_or_default())
            .collect::<Vec<_>>();
        println!("{}", row.join("\t"));
    }
}

fn table_cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string(value).unwrap_or_else(|_| String::new())
        }
    }
}
