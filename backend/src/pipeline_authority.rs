//! Immutable central owner of human-created pipelines, separate from runner credentials.
use crate::{
    api::ApiError,
    central_auth::InvalidApplicationPolicy,
    git_host::{DeadlineError, GitDeadline},
    product_tokens::OwnerReadError,
    request_identity::{IdentityError, VerifiedRequestIdentity},
};
use cicd_infra::pipelines::authority as store;
use pdlc_auth_core::application_access::{HumanRole, VerifiedApplicationAccess};
use sqlx::{PgConnection, Postgres, Transaction};
use std::future::Future;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum AuthorityError {
    #[error("pipeline authority denied")]
    Forbidden,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    Unavailable(&'static str),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Owner(#[from] OwnerReadError),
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
    ) -> Result<Option<Self>, AuthorityError> {
        if identity.claims.role == "service_account"
            || identity.claims.service_account_name.is_some()
        {
            return Ok(None);
        }
        let Some(until) = identity.original_deadline()? else {
            return Ok(None);
        };
        let subject = identity.space_identity()?.subject;
        let id = Uuid::parse_str(&subject).map_err(|_| AuthorityError::Forbidden)?;
        if id.is_nil() || id.to_string() != subject {
            return Err(AuthorityError::Forbidden);
        }
        Ok(Some(Self {
            subject: id,
            admin: identity.claims.role == "admin",
            clock: GitDeadline::native(until)?,
        }))
    }
    pub(crate) fn from_owner(
        owner: &VerifiedApplicationAccess,
        requires_admin: bool,
    ) -> Result<Self, AuthorityError> {
        require_owner_access(owner, requires_admin)?;
        let subject =
            Uuid::parse_str(&owner.decision.subject).map_err(|_| AuthorityError::Forbidden)?;
        let clock = GitDeadline::owner(owner);
        clock.require()?;
        Ok(Self {
            subject,
            admin: owner.decision.role == HumanRole::Admin,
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

fn require_owner_access(
    owner: &VerifiedApplicationAccess,
    requires_admin: bool,
) -> Result<(), AuthorityError> {
    if !owner.decision.enforced || !owner.permits(&["ci-cd"], requires_admin) {
        return Err(AuthorityError::Forbidden);
    }
    Ok(())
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
) -> Result<(), AuthorityError> {
    if let Some(origin) = origin {
        if requires_admin && !origin.admin {
            return Err(AuthorityError::Forbidden);
        }
        origin.clock.bind_commit_clock(tx).await?;
        store::insert_pipeline_owner(tx, pipeline, origin.subject, requires_admin).await?;
        origin.clock.require()?;
    }
    Ok(())
}
pub(crate) async fn replay(
    tx: &mut Transaction<'_, Postgres>,
    pipeline: Uuid,
    origin: Option<Origin>,
) -> Result<(), AuthorityError> {
    if !crate::central_auth::application_policy_required()? {
        return Ok(());
    }
    if let Some(origin) = origin {
        let subject = store::pipeline_owner(tx, pipeline).await?;
        if subject != Some(origin.subject) {
            return Err(AuthorityError::Conflict("Pipeline original owner differs"));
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
    let (subject, admin, architecture_scan) = store::attempt_owner(connection, pipeline, attempt)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| {
            ApiError::service_unavailable("Execution attempt central owner migration pending")
        })?;
    let owner = crate::product_tokens::current_owner(subject).await?;
    require_owner_access(&owner, admin)?;
    let mut clock = GitDeadline::owner(&owner);
    if let Some(scan) = architecture_scan {
        let repositories =
            cicd_infra::reports::architecture::execution_repositories(&mut *connection, scan)
                .await
                .map_err(ApiError::internal)?
                .ok_or_else(ApiError::forbidden)?;
        let proof =
            crate::space_admission::architecture_owner_read(connection, repositories, &owner, true)
                .await?;
        clock = clock.intersect(GitDeadline::admission(&proof));
    }
    clock.require()?;
    Ok(Some(clock))
}

/// An administrator-owned automation is a durable intent, not a durable role.
/// Its next fire reads the current owner and never selects a substitute admin.
pub(crate) async fn with_saved<T, E: From<AuthorityError>>(
    subject: Option<Uuid>,
    admin: bool,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    if !crate::central_auth::application_policy_required().map_err(AuthorityError::from)? {
        return work.await;
    }
    let subject = subject.ok_or(AuthorityError::Unavailable(
        "Automation central owner migration pending",
    ))?;
    let owner = crate::product_tokens::current_owner(subject)
        .await
        .map_err(AuthorityError::from)?;
    let origin = Origin::from_owner(&owner, admin)?;
    with_origin(Some(origin), work).await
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
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM pipeline_plans
         WHERE pipeline_id=$1 AND config_source='architecture_scan')",
    )
    .bind(pipeline)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(AuthorityError::Conflict(
            "start a new architecture scan to retry",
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

#[cfg(test)]
mod tests {
    use super::*;
    use pdlc_auth_core::application_access::ApplicationAccessV1;
    use std::time::Instant;

    #[test]
    fn owner_origin_preserves_the_subject_window_and_current_role() {
        let subject = Uuid::new_v4();
        let issuer = "https://auth.example.test";
        let observed_at = time::OffsetDateTime::now_utc();
        let expires_at = observed_at + time::Duration::seconds(30);
        for (role, application, enforced, requires_admin, allowed) in [
            (HumanRole::User, "ci-cd", true, false, true),
            (HumanRole::User, "ci-cd", true, true, false),
            (HumanRole::User, "wiki", true, false, false),
            (HumanRole::Admin, "wiki", true, true, true),
            (HumanRole::Admin, "ci-cd", false, true, false),
        ] {
            let decision = ApplicationAccessV1 {
                schema_version: 1,
                issuer: issuer.into(),
                subject: subject.to_string(),
                role,
                applications: vec![application.into()],
                revision: 1,
                enforced,
                observed_at,
                expires_at,
            };
            let proof = VerifiedApplicationAccess::confirm(
                decision,
                issuer,
                &subject.to_string(),
                Instant::now(),
                observed_at,
            )
            .expect("current owner decision");
            let origin = Origin::from_owner(&proof, requires_admin);
            if allowed {
                let origin = origin.expect("owner authorized for this operation");
                assert_eq!(origin.subject(), subject);
                assert_eq!(origin.admin, role == HumanRole::Admin);
                assert_eq!(
                    origin
                        .clock
                        .valid_until()
                        .unwrap()
                        .unwrap()
                        .unix_timestamp(),
                    expires_at.unix_timestamp()
                );
            } else {
                assert!(matches!(origin, Err(AuthorityError::Forbidden)));
            }
        }
    }
}
