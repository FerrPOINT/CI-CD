//! Read the existing Tracker lifecycle; never claim, renew, release or dispatch.
use super::{files::sha, probes::TaskExecutionPolicy};
use crate::api::{ApiError, AppState};
use crate::config::SdlcWorkspaceConfig;
use anyhow::ensure;
use cicd_domain::{sdlc_workspace::WorkspaceOperationReceipt, task_delivery::TaskDeliveryFence};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) struct Permit {
    until: Option<Instant>,
}

impl Permit {
    #[cfg(test)]
    pub(super) fn test_until(until: Instant) -> Self {
        Self { until: Some(until) }
    }

    pub(super) fn bounded(self, until: Instant) -> Self {
        Self {
            until: Some(self.until.map_or(until, |current| current.min(until))),
        }
    }

    pub(super) fn check(&self) -> anyhow::Result<()> {
        ensure!(
            self.until.is_none_or(|until| Instant::now() < until),
            "Current owner admission expired before effect"
        );
        Ok(())
    }
}

fn canonical(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: std::collections::BTreeMap<_, _> = object
                .into_iter()
                .map(|(key, value)| (key, canonical(value)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(array) => Value::Array(array.into_iter().map(canonical).collect()),
        value => value,
    }
}

pub(crate) fn assignment_hash(assignment: &Value) -> anyhow::Result<String> {
    let mut body = assignment.clone();
    body.as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("assignment absent"))?
        .remove("assignment_hash");
    Ok(sha(&serde_json::to_vec(&canonical(body))?))
}

fn validate(
    value: &Value,
    policy: &TaskExecutionPolicy,
    original: &WorkspaceOperationReceipt,
    fence: &TaskDeliveryFence,
    reconciliation: bool,
) -> anyhow::Result<()> {
    let b = &original.request.binding;
    let task = &value["receipt"]["task"];
    let assignment = &value["receipt"]["assignment"];
    let lease = &value["receipt"]["lease"];
    let routing = &task["routing"];
    let run = &value["receipt"]["binding"];
    ensure!(
        policy.environment == "nonproduction"
            && policy.repository_id == original.request.repository_id
            && policy.tracker_instance_id == b.tracker_instance_id
            && policy.tracker_project_id == b.tracker_project_id
            && b.task_id == b.root_task_id
            && task["task_id"] == json!(b.task_id)
            && task["stage"]
                .as_str()
                .is_some_and(|stage| !stage.is_empty())
            && task["status"] == "InProgress"
            && task["runtime"] == "running"
            && value["runtime_state"] == "running"
            && task["cycle"].as_u64().is_some_and(|cycle| cycle <= 3)
            && task["version"]
                .as_i64()
                .is_some_and(|version| (1..=9007199254740991).contains(&version))
            && task.get("waiting_reason") == Some(&Value::Null)
            && task["owner_subject"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && task["owner_subject"] == assignment["owner_subject"],
        "current single-task DevOps owner required"
    );
    ensure!(
        routing["tracker_instance_id"] == policy.tracker_instance_id
            && routing["project_id"] == json!(policy.tracker_project_id)
            && routing["task_id"] == json!(b.task_id)
            && routing["root_task_id"] == json!(b.task_id)
            && routing["snapshot_id"] == json!(b.routing_snapshot_id)
            && routing["requirement_revision"] == b.requirement_revision
            && routing["policy"]["tracker_instance_id"] == policy.tracker_instance_id
            && routing["policy"]["project_id"] == json!(policy.tracker_project_id)
            && routing["policy"]["routes"]["devops"]["agent_id"] == json!(fence.agent_id)
            && assignment["routing"] == *routing,
        "confirmed task routing changed"
    );
    ensure!(
        assignment["role"] == "devops"
            && assignment["stage"] == task["stage"]
            && assignment["task_id"] == json!(b.task_id)
            && assignment["assignment_id"] == json!(fence.assignment_id)
            && assignment["execution_id"] == json!(fence.execution_id)
            && assignment["agent_id"] == json!(fence.agent_id)
            && assignment["lease_id"] == json!(fence.lease_id)
            && assignment["fencing_token"] == fence.fencing_token
            && assignment["attempt"]
                .as_u64()
                .is_some_and(|attempt| attempt > 0)
            && assignment["assignment_hash"] == fence.assignment_hash
            && assignment["cycle"] == task["cycle"],
        "current assignment differs from delivery fence"
    );
    ensure!(
        assignment_hash(assignment)? == fence.assignment_hash,
        "assignment hash differs from accepted input"
    );
    ensure!(
        lease["lease_id"] == json!(fence.lease_id)
            && lease["version"].as_i64().is_some_and(|version| {
                if !(1..=9007199254740991).contains(&version) {
                    false
                } else if reconciliation {
                    version >= fence.expected_lease_version
                } else {
                    version == fence.expected_lease_version
                }
            })
            && lease["holder_subject"] == policy.holder_subject
            && run["machine_subject"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            && run["machine_subject"] != policy.holder_subject
            && run["machine_subject"] != task["owner_subject"]
            && ["run_id", "chat_id"].iter().all(|key| run[*key]
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .is_some_and(|id| !id.is_nil())),
        "current holder, run or lease version differs"
    );
    Ok(())
}

fn validate_source(
    result: &Value,
    original: &WorkspaceOperationReceipt,
    fence: &TaskDeliveryFence,
    cycle: &Value,
) -> anyhow::Result<()> {
    let accepted = &result["receipt"];
    ensure!(
        result["source"] == "delivery"
            && accepted["result_id"] == json!(fence.development_result_id)
            && accepted["task_id"] == json!(original.request.binding.task_id)
            && accepted["cycle"] == *cycle
            && accepted["output"]["role"] == "developer"
            && accepted["output"]["commit_sha"] == original.request.source_commit
            && accepted["next_status"] == "Ready"
            && accepted["next_stage"]
                .as_str()
                .is_some_and(|stage| !stage.is_empty()),
        "accepted Developer result does not bind this build"
    );
    match original.request.role {
        cicd_domain::sdlc_workspace::WorkspaceRole::Developer => ensure!(
            accepted["assignment_id"] == json!(original.request.binding.assignment_id),
            "build assignment changed"
        ),
        cicd_domain::sdlc_workspace::WorkspaceRole::Devops => ensure!(
            original.request.binding.assignment_id == fence.assignment_id
                && original.request.binding.execution_id == fence.execution_id
                && original.request.binding.assignment_hash == fence.assignment_hash
                && original.request.binding.fencing_token == fence.fencing_token,
            "DevOps source context changed"
        ),
        _ => anyhow::bail!("only Developer build or DevOps read-only source context allowed"),
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LifecycleReadError {
    #[error("Tracker lifecycle недоступен")]
    Settings,
    #[error("Readback жизненного цикла Tracker недоступен")]
    Readback,
}

struct TrackerReader<'a> {
    client: reqwest::Client,
    origin: reqwest::Url,
    token: &'a str,
}

impl<'a> TrackerReader<'a> {
    fn new(config: &'a SdlcWorkspaceConfig) -> Result<Self, LifecycleReadError> {
        let raw = config
            .tracker_read_url
            .as_deref()
            .ok_or(LifecycleReadError::Settings)?;
        let origin = reqwest::Url::parse(raw).map_err(|_| LifecycleReadError::Settings)?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.host_str().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(LifecycleReadError::Settings);
        }
        let token = config
            .tracker_read_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or(LifecycleReadError::Settings)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| LifecycleReadError::Settings)?;
        Ok(Self {
            client,
            origin,
            token,
        })
    }

    async fn get(&self, path: &str) -> Result<Value, LifecycleReadError> {
        const LIMIT: usize = 262_144;
        let mut url = self.origin.clone();
        url.set_path(path);
        let mut response = self
            .client
            .get(url)
            .bearer_auth(self.token)
            .header("accept-encoding", "identity")
            .header("cache-control", "no-store")
            .send()
            .await
            .map_err(|_| LifecycleReadError::Readback)?;
        if response.status() != reqwest::StatusCode::OK
            || response
                .headers()
                .get("content-encoding")
                .is_some_and(|v| v != "identity")
            || response.content_length().is_some_and(|n| n > LIMIT as u64)
        {
            return Err(LifecycleReadError::Readback);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| LifecycleReadError::Readback)?
        {
            if bytes.len().saturating_add(chunk.len()) > LIMIT {
                return Err(LifecycleReadError::Readback);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| LifecycleReadError::Readback)
    }
}

fn lifecycle_path(task: uuid::Uuid) -> String {
    format!("/api/v1/issues/{task}/sdlc/lifecycle")
}

pub(crate) async fn read_lifecycle(
    config: &SdlcWorkspaceConfig,
    task: uuid::Uuid,
) -> Result<Value, LifecycleReadError> {
    TrackerReader::new(config)?.get(&lifecycle_path(task)).await
}

pub(super) async fn read(
    state: &AppState,
    policy: &TaskExecutionPolicy,
    original: &WorkspaceOperationReceipt,
    fence: &TaskDeliveryFence,
    reconciliation: bool,
) -> Result<Permit, ApiError> {
    read_bound(state, policy, original, fence, reconciliation, None).await
}

pub(super) async fn read_bound(
    state: &AppState,
    policy: &TaskExecutionPolicy,
    original: &WorkspaceOperationReceipt,
    fence: &TaskDeliveryFence,
    reconciliation: bool,
    expected_result_hash: Option<&str>,
) -> Result<Permit, ApiError> {
    let reader = TrackerReader::new(&state.config.sdlc_workspace)
        .map_err(|_| LifecycleReadError::Readback)?;
    let path = lifecycle_path(original.request.binding.task_id);
    let accepted = reader
        .get(&format!("{path}/results/{}", fence.development_result_id))
        .await?;
    if let Some(expected) = expected_result_hash
        && crate::delegated_credentials::digest(&accepted["receipt"])? != expected
    {
        return Err(ApiError::conflict("Accepted Developer result changed"));
    }
    let value = reader.get(&path).await?;
    validate(&value, policy, original, fence, reconciliation)
        .map_err(|_| ApiError::conflict("Текущее назначение DevOps Tracker не совпадает"))?;
    validate_source(
        &accepted,
        original,
        fence,
        &value["receipt"]["task"]["cycle"],
    )
    .map_err(|_| {
        ApiError::conflict("Принятый Developer commit не совпадает с исходниками pipeline")
    })?;
    // Tracker ownership is current state; only independent owner/credential proofs expire.
    let permit = Permit {
        until: crate::task_owner::intersect(
            value["receipt"]["task"]["owner_subject"]
                .as_str()
                .ok_or_else(ApiError::forbidden)?,
            None,
        )
        .await?,
    };
    permit
        .check()
        .map_err(|_| ApiError::conflict("Допуск владельца истёк во время readback"))?;
    Ok(permit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cicd_domain::sdlc_workspace::*;
    use time::OffsetDateTime;
    use uuid::Uuid;

    fn fixture() -> (
        Value,
        TaskExecutionPolicy,
        WorkspaceOperationReceipt,
        TaskDeliveryFence,
    ) {
        let task = Uuid::new_v4();
        let agent = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let policy = TaskExecutionPolicy {
            environment: "nonproduction".into(),
            environment_id: Uuid::new_v4(),
            repository_id: Uuid::new_v4(),
            tracker_instance_id: "tracker-qa".into(),
            tracker_project_id: Uuid::new_v4(),
            holder_subject: "fleet-delivery".into(),
        };
        let mut fence = TaskDeliveryFence {
            development_result_id: Uuid::new_v4(),
            assignment_id: Uuid::new_v4(),
            execution_id: Uuid::new_v4(),
            agent_id: agent,
            lease_id: Uuid::new_v4(),
            fencing_token: 2,
            expected_lease_version: 3,
            assignment_hash: String::new(),
        };
        let original = WorkspaceOperationReceipt {
            schema: "forge/workspace-operation-receipt/v1".into(),
            operation_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            request_hash: "a".repeat(64),
            recorded_at: OffsetDateTime::now_utc(),
            status: WorkspaceOperationStatus::Blocked,
            dispatch_allowed: false,
            physical_source_observed: true,
            blockers: vec![
                WorkspaceOperationBlocker::TrackerAdmissionUnavailable,
                WorkspaceOperationBlocker::TrackerWorkspaceBindingUnavailable,
            ],
            request: WorkspaceOperationRequest {
                contract_version: 1,
                operation_key: "prepare".into(),
                repository_id: policy.repository_id,
                source_commit: "b".repeat(40),
                lease_id: Uuid::new_v4(),
                attempt_id: attempt,
                workspace_generation: 1,
                workspace_id: format!("attempt-{attempt}-1-{}", Uuid::new_v4().simple()),
                role: WorkspaceRole::Developer,
                access: WorkspaceAccess::ReadWrite,
                binding: WorkspaceTaskBinding {
                    tracker_instance_id: policy.tracker_instance_id.clone(),
                    tracker_project_id: policy.tracker_project_id,
                    task_id: task,
                    root_task_id: task,
                    assignment_id: Uuid::new_v4(),
                    execution_id: Uuid::new_v4(),
                    routing_snapshot_id: Uuid::new_v4(),
                    requirement_revision: 1,
                    fencing_token: 1,
                    assignment_hash: "c".repeat(64),
                    workflow_task_ref: "SDLC-1".into(),
                },
            },
        };
        let now = OffsetDateTime::now_utc();
        let route = json!({"agent_id":agent,"fleet_config_revision":1,"package_commit":"a".repeat(40),
            "package_manifest_sha256":"b".repeat(64),"namespace_id":"1","namespace_name":"QA",
            "workflow_id":"1","workflow_key":"hermes-sdlc:devops","profile":"hermes-sdlc-operations",
            "workflow_catalog_version":4,"workflow_catalog_sha256":"d".repeat(64)});
        let routes: serde_json::Map<String, Value> = [
            "project_manager",
            "analyst",
            "architect",
            "developer",
            "reviewer",
            "tester",
            "devops",
        ]
        .into_iter()
        .map(|key| (key.into(), route.clone()))
        .collect();
        let routing = json!({"contract_version":1,"snapshot_id":original.request.binding.routing_snapshot_id,
            "tracker_instance_id":policy.tracker_instance_id,"project_id":policy.tracker_project_id,
            "task_id":task,"root_task_id":task,"confirmation_id":Uuid::new_v4(),"requirement_revision":1,
            "content_hash":"e".repeat(64),"created_at":now.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"policy":{"contract_version":1,
                "tracker_instance_id":policy.tracker_instance_id,"project_id":policy.tracker_project_id,
                "version":1,"routing_hash":sha(&serde_json::to_vec(&canonical(json!(routes))).unwrap()),
                "routes":routes,"verification":"declared","native_ready":false,"dispatch_allowed":false,
                "author_subject":"owner","created_at":now.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")}});
        let mut assignment = json!({"assignment_id":fence.assignment_id,"execution_id":fence.execution_id,
            "task_id":task,"owner_subject":"owner","role":"devops","stage":"publish-to-preview","cycle":0,
            "attempt":1,"agent_id":agent,"routing":routing,"previous_result_id":Uuid::new_v4(),
            "fencing_token":fence.fencing_token,"lease_id":fence.lease_id});
        fence.assignment_hash = sha(&serde_json::to_vec(&canonical(assignment.clone())).unwrap());
        assignment["assignment_hash"] = json!(fence.assignment_hash);
        let value = json!({"observed_at":now.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"runtime_state":"running","receipt":{"task":{"task_id":task,"owner_subject":"owner",
            "version":1,"stage":"publish-to-preview","status":"InProgress","cycle":0,"transient_retries":0,
            "waiting_reason":null,"runtime":"running","routing":routing,"previous_result_id":assignment["previous_result_id"]},
            "assignment":assignment,"lease":{"lease_id":fence.lease_id,"version":3,"holder_subject":policy.holder_subject,
                "claimed_at":now.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"heartbeat_at":now.format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp"),"expires_at":(now+time::Duration::seconds(30)).format(&time::format_description::well_known::Rfc3339).expect("UTC timestamp")},
            "binding":{"chat_id":Uuid::new_v4(),"run_id":Uuid::new_v4(),"machine_subject":"devops-agent",
                "dispatch_receipt":{"reference":"fleet:original","sha256":"f".repeat(64)}},"result":null}});
        (value, policy, original, fence)
    }

    #[test]
    fn current_devops_uses_persistent_ownership_not_old_build_lease() {
        let (mut value, policy, original, fence) = fixture();
        assert_ne!(original.request.lease_id, fence.lease_id);
        assert_ne!(original.request.binding.assignment_id, fence.assignment_id);
        for expires in [Value::Null, json!("2020-01-01T00:00:00Z")] {
            value["receipt"]["lease"]["expires_at"] = expires;
            validate(&value, &policy, &original, &fence, false).unwrap();
        }
    }

    #[test]
    fn stale_foreign_unknown_and_human_hold_never_authorize_effect() {
        let (value, policy, original, fence) = fixture();
        for (pointer, replacement) in [
            ("/runtime_state", json!("unknown")),
            ("/receipt/task/stage", json!("Testing")),
            ("/receipt/task/runtime", json!("unknown")),
            ("/receipt/task/waiting_reason", json!("owner_stop")),
            ("/receipt/task/owner_subject", json!("foreign")),
            ("/receipt/task/cycle", json!(null)),
            ("/receipt/assignment/role", json!("developer")),
            ("/receipt/assignment/assignment_id", json!(Uuid::new_v4())),
            ("/receipt/lease/holder_subject", json!("foreign")),
            ("/receipt/lease/version", json!(2)),
            ("/receipt/binding/run_id", json!(Uuid::nil())),
            ("/receipt/task/routing/requirement_revision", json!(2)),
        ] {
            let mut changed = value.clone();
            *changed.pointer_mut(pointer).unwrap() = replacement;
            assert!(
                validate(&changed, &policy, &original, &fence, false).is_err(),
                "{pointer}"
            );
        }
        let mut foreign = policy.clone();
        foreign.repository_id = Uuid::new_v4();
        assert!(validate(&value, &foreign, &original, &fence, false).is_err());
        let mut child = original.clone();
        child.request.binding.root_task_id = Uuid::new_v4();
        assert!(validate(&value, &policy, &child, &fence, false).is_err());
    }

    #[test]
    fn heartbeat_cas_advance_can_only_reconcile_original_effect() {
        let (mut value, policy, original, fence) = fixture();
        value["receipt"]["lease"]["version"] = json!(4);
        assert!(validate(&value, &policy, &original, &fence, false).is_err());
        assert!(validate(&value, &policy, &original, &fence, true).is_ok());
        value["receipt"]["lease"]["lease_id"] = json!(Uuid::new_v4());
        assert!(validate(&value, &policy, &original, &fence, true).is_err());
    }

    #[test]
    fn expired_permit_and_assignment_tampering_are_closed() {
        let (mut value, policy, original, fence) = fixture();
        value["receipt"]["assignment"]["attempt"] = json!(2);
        assert!(validate(&value, &policy, &original, &fence, false).is_err());
        assert!(
            Permit {
                until: Some(Instant::now())
            }
            .check()
            .is_err()
        );
        assert!(
            Permit {
                until: Some(Instant::now() - Duration::from_secs(1))
            }
            .check()
            .is_err()
        );
    }

    fn state(url: String) -> AppState {
        let mut config = crate::config::RuntimeConfig::test_default();
        config.sdlc_workspace.tracker_read_url = Some(url);
        config.sdlc_workspace.tracker_read_token =
            Some("fixture-reader-not-a-production-token".into());
        AppState {
            pool: None,
            namespace_admission_pool: None,
            auth_secret: None,
            git: config.git.to_git_config(),
            config,
            running_jobs: None,
            rate_limiter: std::sync::Arc::new(crate::rate_limit::RateLimiter::default()),
        }
    }

    fn accepted(original: &WorkspaceOperationReceipt, fence: &TaskDeliveryFence) -> Value {
        json!({"source":"delivery","receipt":{"result_id":fence.development_result_id,
            "assignment_id":original.request.binding.assignment_id,"task_id":original.request.binding.task_id,
            "cycle":0,"output":{"role":"developer","commit_sha":original.request.source_commit},
            "next_stage":"verify-change","next_status":"Ready"}})
    }

    #[test]
    fn accepted_developer_result_binds_exact_task_cycle_assignment_and_commit() {
        let (_, _, original, fence) = fixture();
        let good = accepted(&original, &fence);
        validate_source(&good, &original, &fence, &json!(0)).unwrap();
        for (path, value) in [
            ("/receipt/task_id", json!(Uuid::new_v4())),
            ("/receipt/assignment_id", json!(Uuid::new_v4())),
            ("/receipt/cycle", json!(1)),
            ("/receipt/output/commit_sha", json!("c".repeat(40))),
            ("/receipt/output/role", json!("tester")),
            ("/receipt/next_stage", json!("")),
            ("/receipt/next_status", json!("Completed")),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(
                validate_source(&bad, &original, &fence, &json!(0)).is_err(),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn committed_developer_result_hash_uses_actual_http_receipt_and_denies_change() {
        use axum::{Json, Router, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        for changed in [false, true] {
            let (live, policy, original, fence) = fixture();
            let mut result = accepted(&original, &fence);
            let expected = crate::delegated_credentials::digest(&result["receipt"]).unwrap();
            if changed {
                result["receipt"]["output"]["commit_sha"] = json!("9".repeat(40));
            }
            let hits = Arc::new(AtomicUsize::new(0));
            let counted = hits.clone();
            let app = Router::new().fallback(get(move |uri: axum::http::Uri| {
                let body = if uri.path().contains("/results/") {
                    result.clone()
                } else {
                    live.clone()
                };
                counted.fetch_add(1, Ordering::SeqCst);
                async move { Json(body) }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let state = state(format!("http://{}", listener.local_addr().unwrap()));
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let permit =
                read_bound(&state, &policy, &original, &fence, false, Some(&expected)).await;
            server.abort();
            assert_eq!(permit.is_ok(), !changed);
            assert_eq!(hits.load(Ordering::SeqCst), if changed { 1 } else { 2 });
        }
    }

    #[test]
    fn configured_reader_credential_is_not_formatted_in_runtime_debug() {
        assert!(
            !format!("{:?}", state("http://localhost:7711".into()).config)
                .contains("fixture-reader-not-a-production-token")
        );
    }

    #[tokio::test]
    async fn existing_lifecycle_transport_is_get_only_bounded_and_redacts_upstream_errors() {
        use axum::{Router, http::HeaderMap, response::IntoResponse, routing::get};
        for (status, body) in [
            (200, None),
            (403, Some(b"private-sql-token-path".to_vec())),
            (200, Some(vec![b'x'; 262_145])),
            (200, Some(b"{malformed private-token".to_vec())),
        ] {
            let (value, policy, original, fence) = fixture();
            let valid = status == 200 && body.is_none();
            let body = body.unwrap_or_else(|| serde_json::to_vec(&value).unwrap());
            let result_body = serde_json::to_vec(&accepted(&original, &fence)).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let observed = hits.clone();
            let app =
                Router::new().fallback(get(move |headers: HeaderMap, uri: axum::http::Uri| {
                    let body = if valid && uri.path().contains("/results/") {
                        result_body.clone()
                    } else {
                        body.clone()
                    };
                    let hits = observed.clone();
                    async move {
                        assert_eq!(
                            headers["authorization"],
                            "Bearer fixture-reader-not-a-production-token"
                        );
                        assert_eq!(headers["accept-encoding"], "identity");
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        axum::http::Response::builder()
                            .status(status)
                            .body(axum::body::Body::from(body))
                            .unwrap()
                    }
                }));
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let state = state(url);
            let result = read(&state, &policy, &original, &fence, false).await;
            let lifecycle = read_lifecycle(
                &state.config.sdlc_workspace,
                original.request.binding.task_id,
            )
            .await;
            server.abort();
            assert_eq!(
                hits.load(std::sync::atomic::Ordering::SeqCst),
                if valid { 3 } else { 2 }
            );
            if valid {
                assert!(result.is_ok());
                assert_eq!(lifecycle.unwrap(), value);
                continue;
            }
            assert!(matches!(lifecycle, Err(LifecycleReadError::Readback)));
            let error = match result {
                Err(error) => error,
                Ok(_) => panic!("unsafe upstream response accepted"),
            };
            let bytes = axum::body::to_bytes(error.into_response().into_body(), 4096)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("private"));
            assert!(!String::from_utf8_lossy(&bytes).contains("fixture-reader"));
        }
    }

    #[tokio::test]
    async fn persistent_current_readback_does_not_add_a_task_clock() {
        use axum::{Json, Router, routing::get};
        let (mut value, policy, original, fence) = fixture();
        let now = OffsetDateTime::now_utc();
        value["observed_at"] = json!(
            now.format(&time::format_description::well_known::Rfc3339)
                .expect("UTC timestamp")
        );
        value["receipt"]["lease"]["expires_at"] = Value::Null;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let accepted = accepted(&original, &fence);
        let app = Router::new().fallback(get(move |uri: axum::http::Uri| {
            let value = value.clone();
            let accepted = accepted.clone();
            async move {
                if uri.path().contains("/results/") {
                    return Json(accepted);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
                Json(value)
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        assert!(
            read(&state(url), &policy, &original, &fence, false)
                .await
                .is_ok()
        );
        server.abort();
    }
}
