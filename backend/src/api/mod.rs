use std::sync::Arc;

use axum::{Json, Router, extract::State, http::StatusCode, response::IntoResponse};
use sqlx::PgPool;
#[cfg(test)]
use uuid::Uuid;

tokio::task_local! {
    static REQUEST_ID: uuid::Uuid;
}

pub(crate) mod audit_routes;
pub(crate) mod auth_routes;
pub(crate) mod authz_mw;
pub(crate) mod delivery_config_routes;
pub(crate) mod dto;
pub(crate) mod identity_deletion;
pub(crate) mod jobs_routes;
pub(crate) mod pipelines_routes;
pub(crate) mod projects_routes;
pub(crate) mod readiness;
pub(crate) mod release_routes;
pub(crate) mod report_routes;
pub mod repository_sync_routes;
pub(crate) mod router;
pub(crate) mod runner_inventory_routes;
pub(crate) mod sdlc_workspace;
#[cfg(test)]
use authz_mw::{
    ProjectScopeRef, RateLimitRule, api_token_scope_allows, project_scope_ref, rate_limit_client,
    rate_limit_rule,
};
pub(crate) use authz_mw::{rate_limit_mw, request_id_mw};
#[cfg(test)]
use axum::http::{Method, header};
#[cfg(test)]
use cicd_infra::project_access::ProjectResource;
pub(crate) use dto::PageParams;
use router::build_router_from_env;
pub use router::{app_with_auth_secret, app_with_git_and_auth_secret, app_with_git_and_config};
#[cfg(test)]
use router::{build_router_with_cors, cors_layer_from_allowed_origins};

pub struct AppState {
    pub pool: Option<PgPool>,
    /// Two bounded admission connections keep Git/hooks from exhausting the
    /// primary pool while an archive fence is held across filesystem writes.
    pub namespace_admission_pool: Option<PgPool>,
    pub auth_secret: Option<String>,
    pub git: crate::git_host::GitConfig,
    pub config: crate::config::RuntimeConfig,
    pub running_jobs: Option<crate::runner::RunningJobs>,
    pub rate_limiter: Arc<crate::rate_limit::RateLimiter>,
}

type ApiResult<T> = Result<Json<T>, ApiError>;
const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";
pub(super) const AUTH_REFRESH_COOKIE: &str = "forge_refresh";
pub(super) const AUTH_CSRF_COOKIE: &str = "forge_csrf";
pub(super) const AUTH_CSRF_HEADER: &str = "x-csrf-token";

/// OpenAPI 3 document for the current API surface (API_CONTRACT, utoipa).
#[derive(utoipa::OpenApi)]
#[openapi(
    info(
        title = "Forge CI/CD API",
        version = "0.1.0",
        description = "Self-hosted CI/CD control plane. Array responses, error envelope and in-process rate limits follow docs/contracts/API_CONTRACT.md and docs/API.md current compatibility mode.",
        license(
            name = "FerrPOINT Proprietary Source-Available Evaluation License v1.0",
            url = "https://github.com/FerrPOINT/CI-CD/blob/main/LICENSE"
        )
    ),
    paths(
        crate::background_source::tree,
        crate::background_source::blob,
        crate::background_source::architecture::evidence,
        crate::development_workspaces::list,
        crate::development_workspaces::profiles,
        crate::development_workspaces::registration_projects,
        crate::development_workspaces::detail,
        crate::development_workspaces::register,
        crate::development_workspaces::submit,
        crate::development_workspaces::operations,
        crate::development_workspaces::operation,
        crate::development_workspaces::reconcile,
        repository_sync_routes::list, repository_sync_routes::get_connection,
        repository_sync_routes::save_connection, repository_sync_routes::check,
        repository_sync_routes::start, repository_sync_routes::runs,
        repository_sync_routes::run, repository_sync_routes::refs,
        repository_sync_routes::get_schedule, repository_sync_routes::save_schedule,
        crate::workspace_spaces::all_pipelines,
        crate::workspace_spaces::all_summary,
        crate::repository_catalog::all,
        delivery_config_routes::readback,
        crate::workspace_spaces::list,
        crate::workspace_spaces::view_projects,
        crate::workspace_spaces::view_spaces,
        crate::workspace_spaces::get,
        crate::workspace_spaces::summary,
        crate::workspace_spaces::pipelines,
        crate::workspace_spaces::deployments,
        crate::workspace_spaces::stands,
        crate::workspace_spaces::development_workspaces,
        crate::workspace_spaces::repository_pipelines,
        crate::workspace_spaces::repository_deployments,
        delivery_config_routes::unbound,
        delivery_config_routes::get,
        delivery_config_routes::list,
        delivery_config_routes::create,
        delivery_config_routes::push_get,
        delivery_config_routes::push_put,
        crate::space_owner::apply,
        crate::source_provision::create,
        crate::space_owner::readback,
        crate::space_owner::attach_group,
        crate::task_links::link,
        crate::task_links::list,
        crate::task_links::evidence,
        crate::task_links::deployment_evidence,
        crate::task_links::task_pulls,
        crate::task_links::lookup,
        crate::pull_comments::create,
        crate::pull_comments::list,
        crate::pull_comments::review_context,
        crate::pull_comments::patch,
        crate::pull_comments::checks,
        crate::repository_catalog::verified_repository,
        crate::repository_catalog::verified_repository_source,
        crate::registered_devops_evidence::readback,
        crate::repository_catalog::verified_repositories,
        crate::repository_catalog::list,
        crate::repository_catalog::create,
        delivery_config_routes::connect,
        crate::repository_catalog::get,
        crate::repository_catalog::available,
        crate::repository_catalog::attach,
        crate::repository_catalog::pulls,
        crate::repository_catalog::pull,
        crate::repository_catalog::create_pull,
        crate::repository_catalog::pull_action,
        sdlc_workspace::prepare_workspace_operation, sdlc_workspace::get_workspace_operation,
        sdlc_workspace::get_candidate_evidence,
        sdlc_workspace::task_pipeline::read_receipt,
        sdlc_workspace::task_pipeline::renewal::renew,
        sdlc_workspace::task_pipeline::renewal::readback,
        crate::task_delivery::execute_task_delivery, crate::task_delivery::get_local_delivery,
        crate::api::readiness::health, crate::api::readiness::readiness, metrics, serve_openapi_json,
        crate::api::auth_routes::auth_login, crate::api::auth_routes::auth_refresh,
        crate::api::auth_routes::auth_logout,
        crate::api::projects_routes::list_projects, crate::api::projects_routes::create_project,
        crate::api::projects_routes::get_project, crate::api::projects_routes::update_project,
        crate::api::projects_routes::delete_project,
        crate::api::projects_routes::list_project_memberships,
        crate::api::projects_routes::upsert_project_membership,
        crate::api::projects_routes::delete_project_membership,
        crate::api::pipelines_routes::trigger_pipeline, crate::api::pipelines_routes::list_pipelines,
        crate::api::pipelines_routes::get_pipeline,
        crate::api::jobs_routes::cancel_pipeline, crate::api::jobs_routes::retry_pipeline,
        crate::api::jobs_routes::change_job_status, crate::api::jobs_routes::retry_job,
        crate::api::jobs_routes::start_manual_job, crate::api::jobs_routes::list_job_attempts,
        crate::api::jobs_routes::list_attempt_logs_page, crate::api::jobs_routes::job_log_stream,
        crate::api::jobs_routes::list_logs_page,
        crate::api::jobs_routes::append_log,
        crate::api::runner_inventory_routes::list_runners, crate::api::runner_inventory_routes::register_runner,
        crate::api::runner_inventory_routes::delete_runner,
        crate::api::runner_inventory_routes::get_dispatch_grant,
        crate::api::runner_inventory_routes::put_dispatch_grant,
        crate::api::runner_inventory_routes::revoke_dispatch_grant,
        crate::runner_protocol::register_runner_protocol,
        crate::runner_protocol::runner_protocol_heartbeat,
        crate::runner_protocol::poll_runner_work, crate::runner_protocol::ack_runner_lease,
        crate::runner_protocol::renew_runner_lease, crate::runner_protocol::poll_runner_lease_control,
        crate::runner_protocol::resolve_runner_lease_secrets,
        crate::runner_protocol::upload_runner_lease_artifact,
        crate::runner_protocol::begin_artifact_upload_session,
        crate::runner_protocol::append_artifact_upload_chunk,
        crate::runner_protocol::complete_artifact_upload_session,
        crate::runner_protocol::abort_artifact_upload_session,
        crate::runner_protocol::append_runner_lease_logs,
        crate::runner_protocol::complete_runner_lease,
        crate::runner_protocol::read_runner_lease_receipt,
        crate::platform::list_secrets, crate::platform::create_secret, crate::platform::delete_secret,
        crate::platform::list_artifacts, crate::platform::upload_artifact, crate::platform::download_artifact,
        crate::platform::list_environments, crate::platform::create_environment,
        crate::platform::update_environment, crate::platform::delete_environment,
        crate::platform::list_deployments, crate::platform::create_deployment,
        crate::platform::get_deployment, crate::platform::get_deployment_request, crate::platform::cancel_deployment,
        crate::platform::list_deployment_approvals,
        crate::platform::record_deployment_approval,
        crate::platform::rollback_deployment,
        crate::platform::list_schedules, crate::platform::create_schedule,
        crate::platform::update_schedule, crate::platform::delete_schedule,
        crate::platform::list_webhooks, crate::platform::create_webhook, crate::platform::delete_webhook,
        crate::platform::list_outbox_deliveries,
        crate::platform::get_outbox_delivery,
        crate::platform::requeue_outbox_delivery,
        crate::platform::list_notifications, crate::platform::replace_notifications,
        crate::platform::list_destination_alerts,
        crate::platform::acknowledge_destination_alert,
        crate::platform::list_notification_rules,
        crate::platform::replace_notification_rules,
        crate::platform::get_notification_preferences,
        crate::platform::put_notification_preferences,
        crate::platform::list_notification_templates,
        crate::platform::replace_notification_templates,
        crate::platform::list_notification_events, crate::platform::notification_stream,
        crate::api::report_routes::project_report, crate::api::audit_routes::list_audit_log,
        crate::api::report_routes::architecture::read_snapshot,
        crate::api::report_routes::architecture::configuration_choices,
        crate::api::report_routes::architecture::read_repository_report,
        crate::api::report_routes::architecture::start_scan,
        crate::api::report_routes::architecture::scan_progress,
        crate::api::audit_routes::list_audit_log_page,
        crate::platform::list_users, crate::platform::create_user, crate::platform::update_user,
        crate::platform::list_tokens, crate::platform::create_token, crate::platform::delete_token,
        crate::platform::list_tenants,
        crate::platform::create_tenant,
        crate::platform::get_tenant,
        crate::platform::add_tenant_membership,
        crate::platform::remove_tenant_membership,
        crate::platform::list_service_accounts, crate::platform::create_service_account,
        crate::platform::update_service_account, crate::platform::issue_service_account_token,
        crate::platform::auth_principal,
        crate::git_host::list_repositories, crate::git_host::create_repository,
        crate::git_host::delete_repository,
        crate::git_host::git_info_refs, crate::git_host::git_service_endpoint,
        crate::git_host::git_receive_pack_openapi, crate::git_host::internal_git_push,
        crate::development_workspaces::machine_git::callback,
        crate::pulls::list_refs, crate::pulls::list_tree, crate::pulls::get_blob,
        crate::pulls::list_tags, crate::pulls::list_commits, crate::pulls::compare_refs, crate::pulls::compare_files,
        crate::pulls::browser::revision_info, crate::pulls::browser::commit_detail, crate::pulls::browser::compare_commits,
        crate::pulls::list_pull_requests,
        crate::pulls::get_pull_request,
        crate::pulls::create_pull_request, crate::pulls::pr_action,
        crate::git_host::proposals::create,
        crate::api::release_routes::list_releases, crate::api::release_routes::create_release,
        crate::api::release_routes::get_release, crate::api::release_routes::update_release, crate::api::release_routes::delete_release,
        crate::api::pipelines_routes::pipeline_badge, crate::api::pipelines_routes::pipeline_variables,
        crate::api::report_routes::get_test_report, crate::api::report_routes::upload_test_report,
    ),
    modifiers(&BearerSecurity, &ResponseDescriptions),
    components(schemas(
        pdlc_shared::space_lifecycle::SpaceOwnerCommandV2,
        pdlc_shared::space_lifecycle::SpaceOwnerReadbackV2,
        crate::registered_source::VerifiedSource,
        crate::registered_source::DeliveryConfigurationReadback,
        crate::registered_devops_evidence::DevopsEvidence,
        crate::task_delivery::owner_evidence::TargetEvidence,
        crate::task_delivery::owner_evidence::ManifestEvidence,
        crate::task_delivery::owner_selection::Selection,
        crate::task_delivery::owner_selection::Action,
        cicd_domain::repository_sync::Provider,cicd_domain::repository_sync::Direction,
        cicd_domain::repository_sync::ProtectedBranchUpdates,
        cicd_domain::repository_sync::Settings,cicd_domain::repository_sync::SaveConnection,
        cicd_domain::repository_sync::CheckConnection,cicd_domain::repository_sync::CheckResult,
        cicd_domain::repository_sync::Connection,cicd_domain::repository_sync::SyncRun,
        cicd_domain::repository_sync::RefResult,repository_sync_routes::ConnectionPage,
        repository_sync_routes::RunPage,repository_sync_routes::RefPage,
        cicd_domain::repository_sync::Schedule,cicd_domain::repository_sync::SaveSchedule,
        repository_sync_routes::ScheduleStatus,
        cicd_domain::sdlc_workspace::WorkspaceOperationRequest,
        cicd_domain::sdlc_workspace::WorkspaceTaskBinding,
        cicd_domain::sdlc_workspace::TaskWorkspaceIntent,
        crate::delegated_credentials::TaskCredentialContext,
        sdlc_workspace::task_pipeline::renewal::RenewalRequest,
        cicd_infra::sdlc_workspace::credentials::RenewalReadback,
        crate::development_workspaces::machine_git::CandidateCheckReadback,
        cicd_domain::sdlc_workspace::WorkspaceOperationReceipt,
        cicd_domain::sdlc_workspace::WorkspaceOperationReadback,
        cicd_domain::sdlc_workspace::WorkspaceOperationLookup,
        cicd_domain::sdlc_workspace::CandidateEvidenceReadback,
        cicd_domain::sdlc_workspace::CandidateArtifactEvidence,
        cicd_domain::task_delivery::DeliveryCommand,
        cicd_domain::task_delivery::DeliveryAction,
        cicd_domain::task_delivery::DeliveryManifest,
        cicd_domain::task_delivery::DeliveryReceipt,
        cicd_domain::task_delivery::DeliveryReadback,
        crate::task_delivery::TaskDeliveryReadback,
        crate::task_delivery::oci::Receipt,
        crate::task_delivery::oci::Readback,
        cicd_domain::task_delivery::DeliveryStatus,
        cicd_domain::task_delivery::DeliveryProbe,
        cicd_domain::sdlc_workspace::WorkspaceRole,
        cicd_domain::sdlc_workspace::WorkspaceAccess,
        cicd_domain::sdlc_workspace::WorkspaceOperationStatus,
        cicd_domain::sdlc_workspace::WorkspaceOperationBlocker,
        cicd_app::auth::LoginRequest, cicd_app::auth::LogoutRequest, cicd_app::auth::LogoutResponse, cicd_app::auth::RefreshRequest, cicd_app::auth::TokenPair,
        cicd_infra::projects::Project, crate::execution::projects::CreateProject, crate::execution::projects::UpdateProject, cicd_infra::projects::memberships::ProjectMembership, dto::ProjectMembershipInput,
        crate::database_readiness::Readiness,
        crate::database_readiness::MigrationReadiness,
        pipelines_routes::TaskTriggerPipeline, cicd_infra::pipelines::Pipeline, cicd_infra::pipelines::Stage, cicd_infra::pipelines::Job,
        cicd_infra::pipelines::PipelineDetail, cicd_infra::pipelines::PipelinePlan, cicd_infra::pipelines::StageDetail,
        cicd_infra::job_logs::JobAttempt, cicd_infra::job_logs::JobAttemptPage, cicd_infra::job_logs::JobLog, cicd_infra::job_logs::JobLogPage, jobs_routes::ChangeStatus, jobs_routes::AppendLog,
        jobs_routes::CanceledPipelineResult, jobs_routes::RetriedPipelineResult, jobs_routes::ManualJobStartResult,
        cicd_infra::releases::Release, cicd_infra::releases::ReleasePage, release_routes::CreateRelease, release_routes::ReleaseMetadata,
        cicd_infra::reports::TestReport, cicd_infra::reports::TestReportPage, cicd_infra::reports::TestReportSummary,
        crate::runner_protocol::RunnerRegisterRequest, crate::runner_protocol::RunnerRegisterResponse,
        crate::runner_protocol::RunnerHeartbeatRequest, crate::runner_protocol::RunnerCapacity,
        crate::runner_protocol::RunnerPollRequest, crate::runner_protocol::RunnerPollCapacity,
        crate::runner_protocol::RunnerLeaseOffer, crate::runner_protocol::RunnerAttemptSpec,
        crate::runner_protocol::RunnerWorkspace, crate::runner_protocol::RunnerLeaseControlRequest,
        crate::runner_protocol::RunnerLeaseControlResponse, crate::runner_protocol::RunnerCompleteRequest,
        crate::runner_protocol::RunnerSecretResolveRequest, crate::runner_protocol::RunnerSecretResolveResponse,
        crate::runner_protocol::RunnerSecretItem,
        crate::runner_protocol::RunnerCompleteResponse, crate::runner_protocol::RunnerLeaseReceipt,
        crate::runner_protocol::RunnerLogAppendRequest,
        crate::runner_protocol::RunnerLogLine, crate::runner_protocol::RunnerLogAppendResponse,
        cicd_infra::runner_inventory::Runner, crate::api::runner_inventory_routes::RegisterRunner,
        crate::platform::SecretMetadata, crate::platform::CreateSecret,
        crate::platform::Artifact,
        crate::platform::Environment, crate::platform::StandBinding, crate::platform::CreateEnvironment, crate::platform::UpdateEnvironment,
        crate::platform::Deployment, crate::platform::CreateDeployment,
        crate::platform::DeploymentApproval, crate::platform::RecordDeploymentApproval,
        crate::platform::RollbackDeployment,
        crate::platform::Schedule, crate::platform::ScheduleInput,
        crate::platform::Webhook, crate::platform::CreateWebhook,
        crate::platform::OutboxDelivery,
        crate::platform::OutboxDeliveryAttempt,
        crate::platform::OutboxDeliveryDetail, crate::platform::RequeuedOutboxDelivery,
        crate::platform::Notification, crate::platform::NotificationInput,
        crate::platform::DestinationAlert,
        crate::platform::NotificationRule,
        crate::platform::NotificationRuleInput,
        crate::platform::NotificationPreference,
        crate::platform::NotificationPreferenceInput,
        crate::platform::NotificationTemplate,
        crate::platform::NotificationTemplateInput,
        crate::platform::NotificationEvent,
        cicd_infra::reports::Report, cicd_infra::audit_log::AuditEvent, cicd_infra::audit_log::AuditLogPage,
        crate::platform::User, crate::platform::UserInput,
        crate::platform::ApiToken, crate::platform::CreatedToken, crate::platform::CreateToken,
        crate::git_host::Repository, crate::git_host::CreateRepositoryBody,
        crate::git_host::DeletedRepository, crate::git_host::GitPushEvent,
        crate::pulls::RefInfo, crate::pulls::TreeEntry, crate::pulls::BlobContent,
        crate::pulls::TagInfo, crate::pulls::CommitInfo, crate::pulls::DiffResult, crate::pulls::DiffFile,
        crate::pulls::browser::RevisionInfo, crate::pulls::browser::CommitMetadata, crate::pulls::browser::CommitDetail,
        crate::pulls::PullRequest, crate::pulls::PullRequestPage,
        crate::pulls::CreatePullRequest, crate::pulls::PrAction,
        crate::git_host::proposals::DiagramProposal, crate::git_host::proposals::ProposalReceipt,
        ApiErrorEnvelope, ApiErrorDetail,
    )),
    tags(
        (name = "health", description = "Liveness/readiness"),
        (name = "auth", description = "Login, token refresh and logout"),
        (name = "projects", description = "Project registry"),
        (name = "memberships", description = "Project-scoped user roles"),
        (name = "pipelines", description = "Pipeline lifecycle"),
        (name = "jobs", description = "Jobs, logs and retries"),
        (name = "runners", description = "Runner registration and heartbeats"),
        (name = "runner-protocol", description = "External runner protocol"),
        (name = "secrets", description = "Encrypted project secrets"),
        (name = "artifacts", description = "Job artifact upload and download"),
        (name = "environments", description = "Environments and deployments"),
        (name = "schedules", description = "Cron-style pipeline schedules"),
        (name = "webhooks", description = "Outgoing project webhooks"),
        (name = "outbox", description = "Outbox delivery history and replay"),
        (name = "notifications", description = "Notification channel configuration"),
        (name = "reports", description = "Project delivery reports"),
        (name = "audit", description = "Audit log"),
        (name = "users", description = "User management"),
        (name = "tokens", description = "Personal API tokens"),
        (name = "git", description = "Git Smart HTTP and internal push events"),
        (name = "repos", description = "Repository refs, commits and diff"),
        (name = "releases", description = "Repository release metadata"),
        (name = "pulls", description = "Pull requests"),
        (name = "background", description = "Source reads for a Fleet research run"),
    )
)]
pub struct ApiDoc;

struct BearerSecurity;

impl utoipa::Modify for BearerSecurity {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "bearer_auth",
                SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
            );
    }
}

struct ResponseDescriptions;

impl utoipa::Modify for ResponseDescriptions {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::RefOr;

        for path in openapi.paths.paths.values_mut() {
            for operation in [
                &mut path.get,
                &mut path.put,
                &mut path.post,
                &mut path.delete,
                &mut path.options,
                &mut path.head,
                &mut path.patch,
                &mut path.trace,
                &mut path.query,
            ]
            .into_iter()
            .flatten()
            {
                for (status, response) in &mut operation.responses.responses {
                    if let RefOr::T(response) = response
                        && response.description.is_empty()
                        && let Some(reason) = StatusCode::from_bytes(status.as_bytes())
                            .ok()
                            .and_then(|code| code.canonical_reason())
                    {
                        response.description = reason.to_owned();
                    }
                }
            }
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    tag = "health",
    responses((status = 200, description = "OpenAPI JSON document"))
)]
pub(crate) async fn serve_openapi_json() -> Json<serde_json::Value> {
    use utoipa::OpenApi as _;
    Json(serde_json::to_value(ApiDoc::openapi()).expect("serialize openapi"))
}

/// Canonical YAML serialization of the OpenAPI document (openapi-dump bin).
pub fn openapi_yaml() -> Result<String, serde_yaml::Error> {
    use utoipa::OpenApi as _;
    serde_yaml::to_string(&ApiDoc::openapi())
}

#[utoipa::path(
    get,
    path = "/metrics",
    tag = "health",
    responses((status = 200, description = "Prometheus text exposition"))
)]
async fn metrics(State(state): State<std::sync::Arc<AppState>>) -> impl IntoResponse {
    // K6.1: refresh state gauges from the database before rendering so a
    // scrape reflects current pipeline/job/runner reality.
    if let Some(pool) = state.pool.as_ref() {
        crate::metrics::refresh_state_gauges(pool, state.config.runner.embedded_enabled).await;
    }

    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        crate::metrics::render(),
    )
}

#[derive(Debug)]
pub struct ApiError {
    pub(crate) status: StatusCode,
    pub(crate) message: String,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub(crate) struct ApiErrorEnvelope {
    error: ApiErrorDetail,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub(crate) struct ApiErrorDetail {
    code: String,
    message: String,
    request_id: String,
}
impl ApiError {
    pub(crate) fn resource_delete(error: sqlx::Error) -> Self {
        if error.as_database_error().is_some_and(|db| {
            db.code().as_deref() == Some("23503")
                && db
                    .constraint()
                    .is_some_and(|name| name.starts_with("sdlc_workspace_operations_"))
        }) {
            Self::conflict("resource is retained by immutable SDLC workspace history")
        } else {
            Self::internal(error)
        }
    }
    pub(crate) fn unavailable() -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "database is unavailable".into(),
        }
    }
    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
    pub(crate) fn not_found_named(what: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: what.into(),
        }
    }
    pub(crate) fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: "resource not found".into(),
        }
    }
    pub(crate) fn too_many_requests() -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "rate limit exceeded".into(),
        }
    }
    pub(crate) fn payload_too_large(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: message.into(),
        }
    }
    pub(crate) fn forbidden() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: "forbidden".into(),
        }
    }
    pub(crate) fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: "unauthorized".into(),
        }
    }
    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }
    pub(crate) fn gone(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::GONE,
            message: message.into(),
        }
    }
    pub(crate) fn service_unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: message.into(),
        }
    }
    fn code(&self) -> &'static str {
        match self.status {
            StatusCode::BAD_REQUEST => "invalid_request",
            StatusCode::UNAUTHORIZED => "unauthorized",
            StatusCode::FORBIDDEN => "permission_denied",
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::CONFLICT => "conflict",
            StatusCode::GONE => "expired",
            StatusCode::TOO_MANY_REQUESTS => "rate_limited",
            StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
            StatusCode::SERVICE_UNAVAILABLE => "unavailable",
            _ => "internal_error",
        }
    }
    pub(crate) fn internal(error: sqlx::Error) -> Self {
        if error.as_database_error().is_some_and(|database| {
            database.code().as_deref() == Some("42501")
                && database.message() == "forge_request_authority_expired"
        }) {
            return Self::service_unavailable("Original admission proof expired before COMMIT");
        }

        if let Some(database) = error.as_database_error()
            && database.code().as_deref() == Some("23505")
            && matches!(
                database.constraint(),
                Some(
                    "delivery_configuration_repository_name" | "legacy_unbound_configuration_name"
                )
            )
        {
            return Self::conflict("delivery_configuration_name_conflict");
        }
        if let Some(database) = error.as_database_error()
            && database.code().as_deref() == Some("42501")
            && matches!(
                database.message(),
                "namespace_resource_read_only"
                    | "delivery_configuration_history_protected"
                    | "delivery_checkout_identity_immutable"
            )
        {
            return Self::conflict(database.message());
        }
        tracing::error!(%error, "internal API error");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "internal server error".into(),
        }
    }

    pub(crate) fn internal_with_message(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

impl From<cicd_app::auth::AuthError> for ApiError {
    fn from(error: cicd_app::auth::AuthError) -> Self {
        match error {
            cicd_app::auth::AuthError::InvalidCredentials
            | cicd_app::auth::AuthError::Expired
            | cicd_app::auth::AuthError::Invalid
            | cicd_app::auth::AuthError::NotConfigured => ApiError::unauthorized(),
            cicd_app::auth::AuthError::Db(e) => ApiError::internal(e),
        }
    }
}

impl From<crate::central_auth::InvalidApplicationPolicy> for ApiError {
    fn from(error: crate::central_auth::InvalidApplicationPolicy) -> Self {
        Self::service_unavailable(error.to_string())
    }
}

impl From<crate::central_auth::VerificationError> for ApiError {
    fn from(error: crate::central_auth::VerificationError) -> Self {
        use crate::central_auth::VerificationError;

        match error {
            VerificationError::Forbidden => Self::forbidden(),
            VerificationError::Unauthorized => Self::unauthorized(),
            VerificationError::Unavailable | VerificationError::DelegatedUnavailable => {
                Self::service_unavailable(error.to_string())
            }
        }
    }
}

impl From<crate::delegated_credentials::CredentialError> for ApiError {
    fn from(error: crate::delegated_credentials::CredentialError) -> Self {
        use crate::delegated_credentials::CredentialError;

        match error {
            CredentialError::Invalid(message) => Self::bad_request(message),
            CredentialError::Forbidden => Self::forbidden(),
            CredentialError::EncryptionUnavailable => Self::service_unavailable(error.to_string()),
            CredentialError::Superseded => Self::conflict(error.to_string()),
            CredentialError::RenewalUnavailable => Self::unavailable(),
            CredentialError::Central(source) => source.into(),
            CredentialError::Storage(source) => Self::internal(source),
        }
    }
}

impl From<crate::request_identity::IdentityError> for ApiError {
    fn from(error: crate::request_identity::IdentityError) -> Self {
        use crate::request_identity::IdentityError;

        match error {
            IdentityError::Forbidden => Self::forbidden(),
            IdentityError::Unauthorized => Self::unauthorized(),
            IdentityError::Admission(source) => source.into(),
        }
    }
}

impl From<pdlc_auth_core::service_bridge::SpaceAdmissionError> for ApiError {
    fn from(error: pdlc_auth_core::service_bridge::SpaceAdmissionError) -> Self {
        use pdlc_auth_core::service_bridge::SpaceAdmissionError;

        match error {
            SpaceAdmissionError::Expired => Self::forbidden(),
            _ => Self::service_unavailable("space_admission_unavailable"),
        }
    }
}

impl From<crate::git_host::DeadlineError> for ApiError {
    fn from(error: crate::git_host::DeadlineError) -> Self {
        use crate::git_host::DeadlineError;

        match error {
            DeadlineError::Expired => Self::unauthorized(),
            DeadlineError::InvalidTimestamp => Self::forbidden(),
            DeadlineError::Storage(source) => Self::internal(source),
        }
    }
}

impl From<crate::pipeline_authority::AuthorityError> for ApiError {
    fn from(error: crate::pipeline_authority::AuthorityError) -> Self {
        use crate::pipeline_authority::AuthorityError;

        match error {
            AuthorityError::Forbidden => Self::forbidden(),
            AuthorityError::Conflict(message) => Self::conflict(message),
            AuthorityError::Unavailable(message) => Self::service_unavailable(message),
            AuthorityError::Identity(source) => source.into(),
            AuthorityError::Owner(source) => source.into(),
            AuthorityError::Policy(source) => source.into(),
            AuthorityError::Deadline(source) => source.into(),
            AuthorityError::Storage(source) => Self::internal(source),
        }
    }
}

impl From<crate::product_tokens::OwnerReadError> for ApiError {
    fn from(error: crate::product_tokens::OwnerReadError) -> Self {
        use crate::product_tokens::OwnerReadError;

        match error {
            OwnerReadError::Forbidden => Self::forbidden(),
            OwnerReadError::NotConfigured
            | OwnerReadError::InvalidReader
            | OwnerReadError::Unavailable => Self::service_unavailable(error.to_string()),
        }
    }
}

impl From<crate::space_owner::OwnerConfigError> for ApiError {
    fn from(error: crate::space_owner::OwnerConfigError) -> Self {
        Self::service_unavailable(error.to_string())
    }
}

impl From<crate::task_owner::TaskOwnerError> for ApiError {
    fn from(error: crate::task_owner::TaskOwnerError) -> Self {
        use crate::task_owner::TaskOwnerError;

        match error {
            TaskOwnerError::Denied => Self::forbidden(),
            TaskOwnerError::Unavailable => Self::service_unavailable(error.to_string()),
            TaskOwnerError::Reader(source) => source.into(),
        }
    }
}

impl From<crate::task_delivery::tracker::LifecycleReadError> for ApiError {
    fn from(error: crate::task_delivery::tracker::LifecycleReadError) -> Self {
        Self::service_unavailable(error.to_string())
    }
}

impl From<crate::execution::task_pipeline::TaskPipelineError> for ApiError {
    fn from(error: crate::execution::task_pipeline::TaskPipelineError) -> Self {
        use crate::execution::task_pipeline::TaskPipelineError;

        match error {
            TaskPipelineError::Forbidden => Self::forbidden(),
            TaskPipelineError::NotFound => Self::not_found(),
            TaskPipelineError::Invalid(message) => Self::bad_request(message),
            TaskPipelineError::Conflict(message) => Self::conflict(message),
            TaskPipelineError::Unavailable(message) => Self::service_unavailable(message),
            TaskPipelineError::Catalog(source) => source.into(),
            TaskPipelineError::Tracker(source) => source.into(),
            TaskPipelineError::Lifecycle(source) => source.into(),
            TaskPipelineError::Owner(source) => source.into(),
            TaskPipelineError::Credential(source) => source.into(),
            TaskPipelineError::Operation(source) => source.into(),
            TaskPipelineError::Storage(source) => Self::internal(source),
            TaskPipelineError::Detail(source) => Self::pipeline_read(source),
            TaskPipelineError::Repository(source) => source.into(),
            TaskPipelineError::Deadline(source) => source.into(),
            TaskPipelineError::Policy(source) => source.into(),
        }
    }
}

impl From<crate::execution::pipeline_trigger::PipelineTriggerError> for ApiError {
    fn from(error: crate::execution::pipeline_trigger::PipelineTriggerError) -> Self {
        use crate::execution::pipeline_trigger::PipelineTriggerError;

        match error {
            PipelineTriggerError::Invalid(message) => Self::bad_request(message),
            PipelineTriggerError::Conflict(message) => Self::conflict(message),
            PipelineTriggerError::NotFound => Self::not_found(),
            PipelineTriggerError::Forbidden => Self::forbidden(),
            PipelineTriggerError::RecipeUnavailable => Self::service_unavailable(error.to_string()),
            PipelineTriggerError::Repository(source) => source.into(),
            PipelineTriggerError::Authority(source) => source.into(),
            PipelineTriggerError::Credential(source) => source.into(),
            PipelineTriggerError::Task(source) => source.into(),
            PipelineTriggerError::Workspace(source) => source.into(),
            PipelineTriggerError::Storage(source) => Self::internal(source),
        }
    }
}

impl From<crate::development_workspaces::machine::PipelineBindingError> for ApiError {
    fn from(error: crate::development_workspaces::machine::PipelineBindingError) -> Self {
        use crate::development_workspaces::machine::PipelineBindingError;

        match error {
            PipelineBindingError::Denied => Self::forbidden(),
            PipelineBindingError::Changed => Self::conflict(error.to_string()),
            PipelineBindingError::Deadline(source) => source.into(),
            PipelineBindingError::Storage(source) => Self::internal(source),
        }
    }
}

impl From<crate::development_workspaces::tracker::TrackerReadError> for ApiError {
    fn from(error: crate::development_workspaces::tracker::TrackerReadError) -> Self {
        use crate::development_workspaces::tracker::TrackerReadError;

        match error {
            TrackerReadError::Denied => Self::forbidden(),
            TrackerReadError::TaskNotInProject | TrackerReadError::InvalidContext => {
                Self::bad_request(error.to_string())
            }
            TrackerReadError::ContextChanged(message) => Self::conflict(message),
            TrackerReadError::Unavailable => Self::service_unavailable(error.to_string()),
            TrackerReadError::Configuration(source) => source.into(),
        }
    }
}

impl From<crate::space_admission::CatalogError> for ApiError {
    fn from(error: crate::space_admission::CatalogError) -> Self {
        use crate::space_admission::CatalogError;

        match error {
            CatalogError::Forbidden => Self::forbidden(),
            CatalogError::Conflict(message) => Self::conflict(message),
            CatalogError::Unavailable(message) => Self::service_unavailable(message),
            CatalogError::Identity(source) => source.into(),
            CatalogError::Admission(source) => source.into(),
            CatalogError::Tracker(source) => source.into(),
            CatalogError::Configuration(source) => source.into(),
            CatalogError::Storage(source) => Self::internal(source),
        }
    }
}

impl From<crate::namespace::ProjectionError> for ApiError {
    fn from(error: crate::namespace::ProjectionError) -> Self {
        use crate::namespace::ProjectionError;

        match error {
            ProjectionError::Storage(source) => Self::internal(source),
            ProjectionError::Configuration(source) => source.into(),
            ProjectionError::Missing | ProjectionError::Invalid => {
                Self::service_unavailable(error.to_string())
            }
        }
    }
}

impl From<crate::repository_catalog::RepositoryAccessError> for ApiError {
    fn from(error: crate::repository_catalog::RepositoryAccessError) -> Self {
        use crate::repository_catalog::RepositoryAccessError;

        match error {
            RepositoryAccessError::NotFound => Self::not_found(),
            RepositoryAccessError::ReadOnly => Self::conflict(error.to_string()),
            RepositoryAccessError::InitializationPending => {
                Self::service_unavailable(error.to_string())
            }
            RepositoryAccessError::InvalidStorageName(message) => Self::bad_request(message),
            RepositoryAccessError::InvalidMetadata => Self::service_unavailable(error.to_string()),
            RepositoryAccessError::Origin(source) => source.into(),
            RepositoryAccessError::Projection(source) => source.into(),
            RepositoryAccessError::Storage(source) => {
                crate::repository_catalog::catalog_database_error(source)
            }
        }
    }
}

impl From<crate::repository_catalog::GitOriginError> for ApiError {
    fn from(error: crate::repository_catalog::GitOriginError) -> Self {
        Self::service_unavailable(error.to_string())
    }
}

impl ApiError {
    fn pipeline_read(error: sqlx::Error) -> Self {
        match error {
            sqlx::Error::RowNotFound => Self::not_found(),
            error => Self::internal(error),
        }
    }
}

impl From<cicd_app::repository_sync::Error> for ApiError {
    fn from(error: cicd_app::repository_sync::Error) -> Self {
        use cicd_app::repository_sync::Error;

        match error {
            Error::Invalid(message) => Self::bad_request(message),
            Error::Conflict(message) => Self::conflict(message),
            Error::NotFound => Self::not_found(),
            Error::Forbidden => Self::forbidden(),
            Error::Unavailable(message) => Self::service_unavailable(message),
        }
    }
}

impl From<crate::execution::repository_sync::RepositorySyncError> for ApiError {
    fn from(error: crate::execution::repository_sync::RepositorySyncError) -> Self {
        use crate::execution::repository_sync::RepositorySyncError;

        match error {
            RepositorySyncError::Sync(source) => source.into(),
            RepositorySyncError::Admission(source) => source.into(),
            RepositorySyncError::Repository(source) => source.into(),
            RepositorySyncError::Storage(source) => Self::internal(source),
            RepositorySyncError::Deadline(source) => source.into(),
            RepositorySyncError::Unavailable => Self::unavailable(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        // API_CONTRACT error envelope: request_id is required; code is stable snake_case.
        let request_id = REQUEST_ID
            .try_with(|u| u.to_string())
            .unwrap_or_else(|_| uuid::Uuid::nil().to_string());
        pdlc_shared::error::error_response(
            self.status,
            ApiErrorEnvelope {
                error: ApiErrorDetail {
                    code: self.code().to_owned(),
                    message: self.message,
                    request_id: request_id.clone(),
                },
            },
            Some(&request_id),
        )
    }
}

pub(crate) fn pool(state: &AppState) -> Result<&PgPool, ApiError> {
    state.pool.as_ref().ok_or_else(ApiError::unavailable)
}

pub(super) fn auth_secret(state: &AppState) -> Result<&str, ApiError> {
    state
        .auth_secret
        .as_deref()
        .ok_or_else(ApiError::unauthorized)
}

pub fn app(pool: Option<PgPool>) -> Router {
    app_with(pool, None)
}

pub fn app_with_git(
    pool: Option<PgPool>,
    git: crate::git_host::GitConfig,
    running: Option<crate::runner::RunningJobs>,
) -> Router {
    build_router_from_env(pool, git, running)
}

#[allow(dead_code)]
fn app_with(pool: Option<PgPool>, running: Option<crate::runner::RunningJobs>) -> Router {
    build_router_from_env(pool, crate::git_host::GitConfig::default(), running)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use tower::ServiceExt;
    use utoipa::OpenApi;

    use super::*;

    #[tokio::test]
    async fn readiness_reports_missing_database_with_migration_context() {
        let app = app_with_auth_secret(None, None);
        let response = app
            .oneshot(
                axum::http::Request::get("/api/v1/readiness")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["status"], "not_ready");
        assert_eq!(report["database"], "unavailable");
        assert_eq!(
            report["migrations"]["error"],
            "database pool is not configured"
        );
        assert!(
            report["migrations"]["latest_required_version"]
                .as_i64()
                .unwrap()
                > 0
        );
    }

    #[tokio::test]
    async fn pipeline_reads_and_reports_surface_missing_database() {
        let app = app_with_auth_secret(None, None);
        let project = Uuid::new_v4();
        let pipeline = Uuid::new_v4();
        let job = Uuid::new_v4();
        for path in [
            format!("/api/v1/projects/{project}/pipelines"),
            format!("/api/v1/projects/{project}/reports/summary"),
            format!("/api/v1/pipelines/{pipeline}"),
            format!("/api/v1/pipelines/{pipeline}/variables"),
            format!("/api/v1/jobs/{job}/test-report"),
        ] {
            let response = app
                .clone()
                .oneshot(axum::http::Request::get(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
    }

    #[tokio::test]
    async fn password_login_route_validates_payload_and_requires_storage() {
        let app = app_with_auth_secret(None, Some("login-fixture-signing-key".into()));
        for (body, status) in [
            (r#"{"username":"editor"}"#, StatusCode::UNPROCESSABLE_ENTITY),
            (
                r#"{"username":"editor","password":"fixture"}"#,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::post("/api/v1/auth/login")
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
        }
    }

    #[tokio::test]
    async fn release_routes_require_database() {
        let app = app_with_auth_secret(None, Some("release-fixture-signing-key".into()));
        let response = app
            .oneshot(
                axum::http::Request::post("/api/v1/repos/example/releases")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"tag_name":"v1","name":"Release"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn hosted_repository_resolution_keeps_its_http_contract() {
        use crate::repository_catalog::RepositoryAccessError;

        for (error, status, message) in [
            (
                RepositoryAccessError::NotFound,
                StatusCode::NOT_FOUND,
                "resource not found",
            ),
            (
                RepositoryAccessError::InitializationPending,
                StatusCode::SERVICE_UNAVAILABLE,
                "repository_initialization_pending",
            ),
            (
                RepositoryAccessError::InvalidStorageName(
                    "repository name must be 1-100 characters".into(),
                ),
                StatusCode::BAD_REQUEST,
                "repository name must be 1-100 characters",
            ),
        ] {
            let response = ApiError::from(error);
            assert_eq!(response.status, status);
            assert_eq!(response.message, message);
        }
    }

    #[test]
    fn pipeline_read_distinguishes_missing_pipeline_from_unavailable_database() {
        use crate::execution::task_pipeline::TaskPipelineError;

        assert_eq!(
            ApiError::pipeline_read(sqlx::Error::RowNotFound).status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiError::pipeline_read(sqlx::Error::PoolClosed).status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            ApiError::from(TaskPipelineError::Detail(sqlx::Error::RowNotFound)).status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiError::from(TaskPipelineError::Detail(sqlx::Error::PoolClosed)).status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn retired_namespace_readers_are_absent_from_router_and_openapi() {
        let app = app_with_auth_secret(None, None);
        let document = ApiDoc::openapi();
        let space = Uuid::nil();
        for (schema_path, request_path) in [
            (
                "/api/v1/namespace-available-resources",
                "/api/v1/namespace-available-resources".to_string(),
            ),
            (
                "/api/v1/namespace-resources/git_group/{id}",
                format!("/api/v1/namespace-resources/git_group/{space}"),
            ),
            (
                "/api/v1/namespace-contexts",
                "/api/v1/namespace-contexts".to_string(),
            ),
            (
                "/api/v1/namespace-contexts/{registry}/{namespace}",
                format!("/api/v1/namespace-contexts/{space}/{space}"),
            ),
            (
                "/api/v1/namespace-stats/{registry}/{namespace}",
                format!("/api/v1/namespace-stats/{space}/{space}"),
            ),
            (
                "/api/v1/namespace-repositories",
                "/api/v1/namespace-repositories".to_string(),
            ),
            (
                "/api/v1/namespace-task-evidence/{tracker}/{task}",
                format!("/api/v1/namespace-task-evidence/{space}/{space}"),
            ),
        ] {
            assert!(!document.paths.paths.contains_key(schema_path));
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::get(request_path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        assert!(
            document
                .paths
                .paths
                .contains_key("/api/v1/workspace-spaces/{registry}/{space}")
        );
    }

    #[test]
    fn credential_renewal_routes_have_distinct_generated_operations_and_schemas() {
        let document = serde_json::to_value(ApiDoc::openapi()).unwrap();
        let paths = document["paths"].as_object().unwrap();
        for (path, method, id) in [
            (
                "/api/v1/projects/{project_id}/pipelines/{pipeline_id}/credential-renewals",
                "post",
                "renew_task_pipeline_credential",
            ),
            (
                "/api/v1/projects/{project_id}/pipelines/{pipeline_id}/credential-renewals/{renewal_key}",
                "get",
                "read_task_pipeline_credential_renewal",
            ),
        ] {
            assert_eq!(paths[path][method]["operationId"], id);
            assert_eq!(
                paths
                    .values()
                    .filter_map(serde_json::Value::as_object)
                    .flat_map(|item| item.values())
                    .filter(|operation| operation["operationId"] == id)
                    .count(),
                1
            );
        }
        for name in ["RenewalRequest", "RenewalReadback"] {
            assert!(document["components"]["schemas"][name].is_object());
        }
    }

    #[test]
    fn internal_errors_hide_database_details_from_clients() {
        let error = ApiError::internal(sqlx::Error::Protocol(
            "duplicate key value violates unique constraint \"users_username_key\"".to_string(),
        ));

        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.message, "internal server error");
        assert_eq!(error.code(), "internal_error");
    }

    #[test]
    fn project_scope_ref_maps_project_owned_routes() {
        let project_id = Uuid::new_v4();
        let pipeline_id = Uuid::new_v4();
        let job_id = Uuid::new_v4();
        let artifact_id = Uuid::new_v4();
        let secret_id = Uuid::new_v4();
        let environment_id = Uuid::new_v4();
        let deployment_id = Uuid::new_v4();
        let schedule_id = Uuid::new_v4();
        let webhook_id = Uuid::new_v4();

        assert_eq!(
            project_scope_ref(&format!("/api/v1/projects/{project_id}/secrets")),
            Some(ProjectScopeRef::Resource(ProjectResource::Project(
                project_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/projects/{project_id}/memberships")),
            Some(ProjectScopeRef::Resource(ProjectResource::Project(
                project_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!(
                "/api/v1/projects/{project_id}/notification-events"
            )),
            Some(ProjectScopeRef::Resource(ProjectResource::Project(
                project_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/projects/{project_id}/outbox-deliveries")),
            Some(ProjectScopeRef::Resource(ProjectResource::Project(
                project_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!(
                "/api/v1/projects/{project_id}/notifications/stream"
            )),
            Some(ProjectScopeRef::Resource(ProjectResource::Project(
                project_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/outbox-deliveries/{webhook_id}")),
            Some(ProjectScopeRef::Resource(ProjectResource::OutboxDelivery(
                webhook_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/outbox-deliveries/{webhook_id}/requeue")),
            Some(ProjectScopeRef::Resource(ProjectResource::OutboxDelivery(
                webhook_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/pipelines/{pipeline_id}/retry")),
            Some(ProjectScopeRef::Resource(ProjectResource::Pipeline(
                pipeline_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/jobs/{job_id}/attempts")),
            Some(ProjectScopeRef::Resource(ProjectResource::Job(job_id)))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/artifacts/{artifact_id}/download")),
            Some(ProjectScopeRef::Resource(ProjectResource::Artifact(
                artifact_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/secrets/{secret_id}")),
            Some(ProjectScopeRef::Resource(ProjectResource::Secret(
                secret_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!(
                "/api/v1/environments/{environment_id}/deployments"
            )),
            Some(ProjectScopeRef::Resource(ProjectResource::Environment(
                environment_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/deployments/{deployment_id}/approvals")),
            Some(ProjectScopeRef::Resource(ProjectResource::Deployment(
                deployment_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/deployments/{deployment_id}/rollback")),
            Some(ProjectScopeRef::Resource(ProjectResource::Deployment(
                deployment_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/schedules/{schedule_id}")),
            Some(ProjectScopeRef::Resource(ProjectResource::Schedule(
                schedule_id
            )))
        );
        assert_eq!(
            project_scope_ref(&format!("/api/v1/webhooks/{webhook_id}")),
            Some(ProjectScopeRef::Resource(ProjectResource::Webhook(
                webhook_id
            )))
        );
        assert_eq!(
            project_scope_ref("/api/v1/repos/demo/refs"),
            Some(ProjectScopeRef::Repository("demo".to_string()))
        );
        assert_eq!(
            project_scope_ref("/api/v1/repositories/demo"),
            Some(ProjectScopeRef::Repository("demo".to_string()))
        );
        assert_eq!(project_scope_ref("/api/v1/projects"), None);
        assert_eq!(project_scope_ref("/api/v1/repositories"), None);
    }

    #[test]
    fn pat_scopes_are_enforced_by_method() {
        let claims = cicd_app::auth::AccessClaims {
            service_account_name: None,
            sub: Uuid::new_v4(),
            sid: None,
            token_id: Some(Uuid::new_v4()),
            token_project_id: Some(Uuid::new_v4()),
            token_scopes: vec!["api:read".to_string()],
            role: "admin".to_string(),
            ver: 0,
            iat: 0,
            exp: Some(900),
        };
        assert!(api_token_scope_allows(&claims, "GET"));
        assert!(!api_token_scope_allows(&claims, "POST"));
    }

    #[test]
    fn rate_limit_rules_cover_api_git_and_artifact_routes() {
        assert_eq!(rate_limit_rule(&Method::GET, "/api/v1/health"), None);
        assert_eq!(rate_limit_rule(&Method::GET, "/api/v1/readiness"), None);
        assert_eq!(
            rate_limit_rule(&Method::POST, "/api/v1/auth/login"),
            Some(RateLimitRule {
                class: "auth-login",
                limit: 30,
                window_secs: 60
            })
        );
        assert_eq!(
            rate_limit_rule(&Method::POST, "/api/v1/internal/git-push")
                .expect("internal hook limit")
                .class,
            "internal-git-push"
        );
        assert_eq!(
            rate_limit_rule(
                &Method::POST,
                "/api/v1/internal/development-workspace-git-check"
            ),
            rate_limit_rule(&Method::POST, "/api/v1/internal/git-push")
        );
        assert_eq!(
            rate_limit_rule(&Method::POST, "/api/v1/auth/logout")
                .expect("logout limit")
                .class,
            "auth-logout"
        );
        assert_eq!(
            rate_limit_rule(&Method::POST, "/git/demo.git/git-receive-pack")
                .expect("git push limit")
                .class,
            "git-push"
        );
        assert_eq!(
            rate_limit_rule(
                &Method::POST,
                "/api/v1/jobs/00000000-0000-0000-0000-000000000001/artifacts"
            )
            .expect("artifact upload limit")
            .class,
            "artifact-upload"
        );
        assert_eq!(
            rate_limit_rule(
                &Method::PATCH,
                "/api/v1/projects/00000000-0000-0000-0000-000000000001"
            )
            .expect("api write limit")
            .class,
            "api-write"
        );
    }

    #[test]
    fn rate_limit_client_uses_socket_ip_not_port() {
        let mut extensions = axum::http::Extensions::new();
        assert_eq!(rate_limit_client(&extensions), "unknown");
        for port in [1234, 4321] {
            let peer: std::net::SocketAddr = format!("198.51.100.7:{port}").parse().unwrap();
            extensions.insert(axum::extract::ConnectInfo(peer));
            assert_eq!(rate_limit_client(&extensions), "198.51.100.7");
        }
    }

    #[test]
    fn cors_allowlist_rejects_wildcard_and_invalid_origins() {
        assert!(cors_layer_from_allowed_origins(None).is_ok());
        assert!(cors_layer_from_allowed_origins(Some(" ")).is_ok());
        assert!(cors_layer_from_allowed_origins(Some("*")).is_err());
        assert!(cors_layer_from_allowed_origins(Some("cicd.example.com")).is_err());
        assert!(cors_layer_from_allowed_origins(Some("https://cicd.example.com/app")).is_err());
        assert!(
            cors_layer_from_allowed_origins(Some(
                "https://cicd.example.com, http://localhost:22802",
            ))
            .is_ok()
        );
    }

    #[tokio::test]
    async fn cors_allowlist_marks_only_configured_origins() {
        let config = crate::config::RuntimeConfig::test_default();
        let app = build_router_with_cors(
            None,
            crate::git_host::GitConfig::default(),
            None,
            config,
            cors_layer_from_allowed_origins(Some("https://cicd.example.com")).unwrap(),
        );

        let response = app
            .clone()
            .oneshot(cors_preflight("https://cicd.example.com"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "https://cicd.example.com"
        );
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
                .unwrap(),
            "true"
        );

        let response = app
            .oneshot(cors_preflight("https://evil.example.com"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    #[tokio::test]
    async fn cors_allowlist_preflight_bypasses_auth_on_protected_routes() {
        let config = crate::config::RuntimeConfig::test_default()
            .with_auth_secret(Some("test-auth-secret".to_string()));
        let app = build_router_with_cors(
            None,
            crate::git_host::GitConfig::default(),
            None,
            config,
            cors_layer_from_allowed_origins(Some("https://cicd.example.com")).unwrap(),
        );

        let response = app
            .oneshot(cors_preflight_for(
                "/api/v1/projects",
                "https://cicd.example.com",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "https://cicd.example.com"
        );
    }

    #[tokio::test]
    async fn cors_allowlist_permits_sync_put_without_allowing_foreign_origin() {
        let config = crate::config::RuntimeConfig::test_default()
            .with_auth_secret(Some("test-auth-secret".to_string()));
        let app = build_router_with_cors(
            None,
            crate::git_host::GitConfig::default(),
            None,
            config,
            cors_layer_from_allowed_origins(Some("https://cicd.example.com")).unwrap(),
        );
        for origin in ["https://cicd.example.com", "https://evil.example.com"] {
            let response = app.clone().oneshot(
                axum::http::Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/api/v1/catalog/repositories/00000000-0000-4000-8000-000000000001/sync")
                    .header(header::ORIGIN, origin)
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PUT")
                    .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization,content-type,idempotency-key")
                    .body(Body::empty()).unwrap(),
            ).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            if origin == "https://cicd.example.com" {
                assert_eq!(
                    response
                        .headers()
                        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                        .unwrap(),
                    origin
                );
                assert!(
                    response
                        .headers()
                        .get(header::ACCESS_CONTROL_ALLOW_METHODS)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .split(',')
                        .any(|method| method.trim() == "PUT")
                );
            } else {
                assert!(
                    response
                        .headers()
                        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                        .is_none()
                );
            }
        }
    }

    #[tokio::test]
    async fn login_rate_limit_returns_429_per_socket_peer() {
        let app = app(None);
        for _ in 0..30 {
            let response = app
                .clone()
                .oneshot(login_request_from_peer("203.0.113.10", "198.51.100.1:1234"))
                .await
                .unwrap();
            assert_ne!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        }

        let response = app
            .clone()
            .oneshot(login_request_from_peer("203.0.113.10", "198.51.100.1:4321"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);

        let response = app
            .oneshot(login_request_from_peer("203.0.113.10", "198.51.100.2:1234"))
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn spoofed_forwarding_headers_do_not_reset_login_budget() {
        let app = app(None);
        let peer: std::net::SocketAddr = "127.0.0.1:1234".parse().unwrap();
        for attempt in 0..=30 {
            let mut request = login_request(&format!("203.0.113.{}", attempt + 1));
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(peer));
            let response = app.clone().oneshot(request).await.unwrap();
            if attempt == 30 {
                assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            } else {
                assert_ne!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            }
        }
    }

    #[tokio::test]
    async fn missing_peer_metadata_uses_a_shared_budget() {
        let app = app(None);
        for attempt in 0..=30 {
            let response = app
                .clone()
                .oneshot(login_request(&format!("203.0.113.{}", attempt + 1)))
                .await
                .unwrap();
            if attempt == 30 {
                assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            } else {
                assert_ne!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            }
        }
    }

    #[tokio::test]
    async fn live_http_limiter_distinguishes_real_peers_not_forwarding_headers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app(None).into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
        });
        let client = |ip: &str| {
            reqwest::Client::builder()
                .no_proxy()
                .local_address(ip.parse::<std::net::IpAddr>().unwrap())
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap()
        };
        let first = client("127.0.0.1");
        let second = client("127.0.0.2");
        let url = format!("http://{address}/api/v1/auth/login");
        let credentials = serde_json::json!({"username": "nobody", "password": "bad"});
        for attempt in 0..=30 {
            let status = first
                .post(&url)
                .header("x-forwarded-for", format!("203.0.113.{}", attempt + 1))
                .header("x-real-ip", format!("198.51.100.{}", attempt + 1))
                .json(&credentials)
                .send()
                .await
                .unwrap()
                .status();
            if attempt == 30 {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            } else {
                assert_ne!(status, StatusCode::TOO_MANY_REQUESTS);
            }
        }
        let other_peer = second.post(&url).json(&credentials).send().await.unwrap();
        assert_ne!(other_peer.status(), StatusCode::TOO_MANY_REQUESTS);
        stop.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }

    fn login_request_from_peer(client: &str, peer: &str) -> axum::http::Request<Body> {
        let mut request = login_request(client);
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            peer.parse::<std::net::SocketAddr>().unwrap(),
        ));
        request
    }

    fn login_request(client: &str) -> axum::http::Request<Body> {
        axum::http::Request::post("/api/v1/auth/login")
            .header("content-type", "application/json")
            .header("x-forwarded-for", client)
            .body(Body::from(r#"{"username":"nobody","password":"bad"}"#))
            .unwrap()
    }

    fn cors_preflight(origin: &'static str) -> axum::http::Request<Body> {
        cors_preflight_for("/api/v1/health", origin)
    }

    fn cors_preflight_for(path: &'static str, origin: &'static str) -> axum::http::Request<Body> {
        axum::http::Request::options(path)
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .body(Body::empty())
            .unwrap()
    }
}
