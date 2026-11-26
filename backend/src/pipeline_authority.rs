//! Immutable central owner of human-created pipelines, separate from runner credentials.
use crate::{
    api::ApiError,
    central_auth::InvalidApplicationPolicy,
    git_host::{DeadlineError, GitDeadline},
    request_identity::VerifiedRequestIdentity,
};
use cicd_infra::pipelines::authority as store;
use sqlx::{PgConnection, Postgres, Transaction};
use std::future::Future;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum AuthorityError {
    #[error("pipeline authority denied")]
    Forbidden,
    #[error("{0}")]
    Conflict(&'static str),
    #[error(transparent)]
    Policy(#[from] InvalidApplicationPolicy),
    #[error(transparent)]
    Deadline(#[from] DeadlineError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

#[derive(Clone, Copy)]
pub(crate) struct Origin {
    subject: Uuid,
    admin: bool,
    clock: GitDeadline,
}
tokio::task_local! { static ORIGIN: Option<Origin>; }
pub(crate) fn current_clock() -> Option<GitDeadline> {
    ORIGIN
        .try_with(|origin| origin.map(|origin| origin.clock))
        .ok()
        .flatten()
        .or_else(crate::development_workspaces::machine::creation_clock)
}
impl Origin {
    pub(crate) fn from_identity(
        identity: &VerifiedRequestIdentity,
    ) -> Result<Option<Self>, ApiError> {
        if identity.claims.role == "service_account"
            || identity.claims.service_account_name.is_some()
        {
            return Ok(None);
        }
        let Some(until) = identity.original_deadline()? else {
            return Ok(None);
        };
        let subject = identity.space_identity()?.subject;
        let id = Uuid::parse_str(&subject).map_err(|_| ApiError::forbidden())?;
        if id.is_nil() || id.to_string() != subject {
            return Err(ApiError::forbidden());
        }
        Ok(Some(Self {
            subject: id,
            admin: identity.claims.role == "admin",
            clock: GitDeadline::native(until)?,
        }))
    }
    pub(crate) fn from_owner(
        owner: &pdlc_auth_core::application_access::VerifiedApplicationAccess,
    ) -> Result<Self, ApiError> {
        if !owner.decision.enforced || !owner.permits(&["ci-cd"], false) {
            return Err(ApiError::forbidden());
        }
        let subject =
            Uuid::parse_str(&owner.decision.subject).map_err(|_| ApiError::forbidden())?;
        let clock = GitDeadline::owner(owner);
        clock.require()?;
        Ok(Self {
            subject,
            admin: owner.decision.role == pdlc_auth_core::application_access::HumanRole::Admin,
            clock,
        })
    }
    pub(crate) fn subject(self) -> Uuid {
        self.subject
    }
    pub(crate) async fn bind(
        self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<(), DeadlineError> {
        self.clock.bind_commit_clock(tx).await
    }
    pub(crate) fn restrict(self, clock: GitDeadline) -> Self {
        Self {
            subject: self.subject,
            admin: self.admin,
            clock: self.clock.intersect(clock),
        }
    }
}
pub(crate) async fn with_origin<T>(origin: Option<Origin>, work: impl Future<Output = T>) -> T {
    ORIGIN.scope(origin, work).await
}
pub(crate) fn current() -> Result<Option<Origin>, DeadlineError> {
    let origin = ORIGIN.try_with(|value| *value).unwrap_or(None);
    if let Some(origin) = origin {
        origin.clock.require()?;
    }
    Ok(origin)
}
pub(crate) fn require_creation(is_task: bool) -> Result<Option<Origin>, AuthorityError> {
    let origin = current()?;
    if crate::central_auth::application_policy_required()? && !is_task && origin.is_none() {
        return Err(AuthorityError::Forbidden);
    }
    Ok(origin)
}
pub(crate) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    pipeline: Uuid,
    origin: Option<Origin>,
    requires_admin: bool,
) -> Result<(), ApiError> {
    if let Some(origin) = origin {
        if requires_admin && !origin.admin {
            return Err(ApiError::forbidden());
        }
        origin.clock.bind_commit_clock(tx).await?;
        store::insert_pipeline_owner(tx, pipeline, origin.subject, requires_admin)
            .await
            .map_err(ApiError::internal)?;
        origin.clock.require()?;
    }
    Ok(())
}
pub(crate) async fn replay(
    tx: &mut Transaction<'_, Postgres>,
    pipeline: Uuid,
    origin: Option<Origin>,
) -> Result<(), ApiError> {
    if !crate::central_auth::application_policy_required()? {
        return Ok(());
    }
    if let Some(origin) = origin {
        let subject = store::pipeline_owner(tx, pipeline)
            .await
            .map_err(ApiError::internal)?;
        if subject != Some(origin.subject) {
            return Err(ApiError::conflict("Pipeline original owner differs"));
        }
        origin.clock.bind_commit_clock(tx).await?;
    }
    Ok(())
}
/// New preparation/spawn/runner stages confirm the immutable owner again.
/// Task pipelines retain their stricter native Tracker/child/lease adapter.
pub(crate) async fn confirm(
    connection: &mut PgConnection,
    pipeline: Uuid,
    attempt: Uuid,
) -> Result<Option<GitDeadline>, ApiError> {
    if let Some(clock) =
        crate::development_workspaces::machine::pipeline_clock(&mut *connection, pipeline, attempt)
            .await?
    {
        return Ok(Some(clock));
    }
    if !crate::central_auth::application_policy_required()? {
        return Ok(None);
    }
    if store::is_task_pipeline(connection, pipeline)
        .await
        .map_err(ApiError::internal)?
    {
        return Ok(None);
    }
    let (subject, admin) = store::attempt_owner(connection, pipeline, attempt)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| {
            ApiError::service_unavailable("Execution attempt central owner migration pending")
        })?;
    let owner = crate::product_tokens::current_owner(subject).await?;
    if !owner.decision.enforced || !owner.permits(&["ci-cd"], admin) {
        return Err(ApiError::forbidden());
    }
    let clock = GitDeadline::owner(&owner);
    clock.require()?;
    Ok(Some(clock))
}

/// An administrator-owned automation is a durable intent, not a durable role.
/// Its next fire reads the current owner and never selects a substitute admin.
pub(crate) async fn with_saved<T>(
    subject: Option<Uuid>,
    admin: bool,
    work: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    if !crate::central_auth::application_policy_required()? {
        return work.await;
    }
    let owner = crate::product_tokens::current_owner(subject.ok_or_else(|| {
        ApiError::service_unavailable("Automation central owner migration pending")
    })?)
    .await?;
    if !owner.decision.enforced || !owner.permits(&["ci-cd"], admin) {
        return Err(ApiError::forbidden());
    }
    let id = Uuid::parse_str(&owner.decision.subject).map_err(|_| ApiError::forbidden())?;
    let clock = GitDeadline::owner(&owner);
    clock.require()?;
    with_origin(
        Some(Origin {
            subject: id,
            admin: owner.decision.role == pdlc_auth_core::application_access::HumanRole::Admin,
            clock,
        }),
        work,
    )
    .await
}

pub(crate) struct RetryAuthority {
    pipeline: Uuid,
    owner: Option<(Origin, bool)>,
}

/// The caller holds the pipeline row through publication and COMMIT.
pub(crate) async fn authorize_retry(
    tx: &mut Transaction<'_, Postgres>,
    pipeline: Uuid,
) -> Result<RetryAuthority, AuthorityError> {
    if !store::has_plan(tx, pipeline).await? {
        return Err(AuthorityError::Conflict(
            "pipeline has no current execution plan",
        ));
    }
    // Keep the deployment decision stable until retry publication commits.
    if store::lock_deployment_cancellation(tx, pipeline).await? {
        return Err(AuthorityError::Conflict(
            "canceled deployment requires a new deployment operation",
        ));
    }
    let origin = require_creation(false)?;
    let Some(origin) = origin else {
        return Ok(RetryAuthority {
            pipeline,
            owner: None,
        });
    };
    let task = store::is_task_pipeline(tx, pipeline).await?;
    if task && crate::central_auth::application_policy_required()? {
        return Err(AuthorityError::Forbidden);
    }
    let admin = store::triggered_by_deployment_decision(tx, pipeline).await?;
    if admin && !origin.admin {
        return Err(AuthorityError::Forbidden);
    }
    Ok(RetryAuthority {
        pipeline,
        owner: Some((origin, admin)),
    })
}

impl RetryAuthority {
    pub(crate) async fn record_attempts(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        attempts: &[Uuid],
    ) -> Result<(), AuthorityError> {
        let Some((origin, admin)) = self.owner else {
            return Ok(());
        };
        if attempts.is_empty() {
            return Ok(());
        }
        origin.bind(tx).await?;
        for &attempt in attempts {
            origin.clock.require()?;
            let inserted =
                store::insert_attempt_owner(tx, self.pipeline, attempt, origin.subject, admin)
                    .await?;
            if inserted != 1 {
                return Err(AuthorityError::Conflict("Execution attempt scope changed"));
            }
        }
        origin.clock.require()?;
        Ok(())
    }
}
