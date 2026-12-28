//! Project membership rules for explicit grants and default agents.

use cicd_app::Role;
use cicd_infra::{
    audit_log,
    projects::memberships::{self as store, ProjectMembership},
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    config::SdlcWorkspaceConfig,
    git_host::{DeadlineError, GitDeadline},
    request_identity::{IdentityError, VerifiedRequestIdentity},
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum MembershipError {
    #[error("role (maintainer, developer, viewer) is required")]
    InvalidRole,
    #[error("project or membership not found")]
    NotFound,
    #[error("user not found")]
    UserNotFound,
    #[error("project must keep at least one maintainer")]
    LastMaintainer,
    #[error("project membership operation is forbidden")]
    Forbidden,
    #[error("database is unavailable")]
    Unavailable,
    #[error("default_agent_projection_required")]
    ProjectionRequired,
    #[error("invalid_default_agent_projection")]
    InvalidProjection,
    #[error("default_agent_project_binding_required")]
    AgentBindingRequired,
    #[error("default_agent_principal_unconfirmed")]
    AgentUnconfirmed,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Deadline(#[from] DeadlineError),
}

pub(crate) async fn list(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<ProjectMembership>, MembershipError> {
    ensure_project_exists(pool, project).await?;
    Ok(store::list(pool, project).await?)
}

pub(crate) async fn grant(
    pool: Option<&PgPool>,
    project: Uuid,
    user: Uuid,
    role: &str,
    identity: Option<&VerifiedRequestIdentity>,
) -> Result<ProjectMembership, MembershipError> {
    let role = role.trim();
    if !matches!(role, "maintainer" | "developer" | "viewer") {
        return Err(MembershipError::InvalidRole);
    }
    let pool = pool.ok_or(MembershipError::Unavailable)?;
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, project).await?;
    if !store::user_exists(&mut tx, user).await? {
        return Err(MembershipError::UserNotFound);
    }

    let owner = central_machine_membership_owner(&mut tx, identity, user, true).await?;
    if role != "maintainer" {
        let current = store::role(&mut tx, project, user).await?;
        ensure_maintainer_remains(&mut tx, project, current.as_deref()).await?;
    }
    let membership = store::upsert(&mut *tx, project, user, role).await?;
    let target = format!("{}:{}", membership.user_id, membership.role);
    record_manual_change(
        &mut tx,
        project,
        membership.user_id,
        owner,
        "project_membership.upserted",
        &target,
    )
    .await?;
    tx.commit().await?;
    Ok(membership)
}

pub(crate) async fn revoke(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    identity: Option<&VerifiedRequestIdentity>,
) -> Result<(), MembershipError> {
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, project).await?;
    let owner = central_machine_membership_owner(&mut tx, identity, user, false).await?;
    let role = store::role(&mut tx, project, user)
        .await?
        .ok_or(MembershipError::NotFound)?;
    ensure_maintainer_remains(&mut tx, project, Some(&role)).await?;
    store::delete(&mut tx, project, user).await?;
    record_manual_change(
        &mut tx,
        project,
        user,
        owner,
        "project_membership.deleted",
        &user.to_string(),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn lock_project(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<(), MembershipError> {
    store::lock_project(connection, project)
        .await?
        .then_some(())
        .ok_or(MembershipError::NotFound)
}

// Both writers hold the project row lock through the check and the write.
async fn ensure_maintainer_remains(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
    current: Option<&str>,
) -> Result<(), MembershipError> {
    if current == Some("maintainer") && store::maintainer_count(connection, project).await? <= 1 {
        return Err(MembershipError::LastMaintainer);
    }
    Ok(())
}

/// Both membership mutations audit the affected identity and bind the same authority
/// clock before their transaction commits.
async fn record_manual_change(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    user: Uuid,
    owner: Option<(Uuid, GitDeadline)>,
    action: &str,
    target: &str,
) -> Result<(), MembershipError> {
    let actor = owner.as_ref().map(|(actor, _)| *actor);
    let audit_actor = match actor {
        Some(actor) => format!("{actor}:{target}"),
        None => target.to_owned(),
    };
    let identity_refs: Vec<_> = actor
        .into_iter()
        .chain([user])
        .map(|id| serde_json::json!({"kind":"local_user_id","alias":id}))
        .collect();
    audit_log::append(
        &mut **tx,
        action,
        "project",
        project,
        Some(&audit_actor),
        Some(serde_json::json!(identity_refs)),
    )
    .await?;
    if let Some((_, clock)) = owner {
        clock.bind_commit_clock(tx).await?;
    }
    Ok(())
}

async fn ensure_project_exists(pool: &PgPool, project: Uuid) -> Result<(), MembershipError> {
    if !cicd_infra::projects::project_exists(pool, project).await? {
        return Err(MembershipError::NotFound);
    }
    Ok(())
}

pub(crate) async fn grant_creator(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
    creator: Uuid,
    global_role: &str,
) -> Result<(), sqlx::Error> {
    if let Some(role) = default_project_role(global_role) {
        store::upsert(connection, project, creator, role).await?;
    }
    Ok(())
}

fn default_project_role(global_role: &str) -> Option<&'static str> {
    match Role::parse(global_role)? {
        Role::Admin | Role::Maintainer => Some("maintainer"),
        Role::Developer => Some("developer"),
        Role::Viewer => None,
    }
}

/// Human project authority may enroll an already authenticated central machine.
/// Central human grants remain owned by Auth, not this local membership API.
async fn central_machine_membership_owner(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    identity: Option<&VerifiedRequestIdentity>,
    target: Uuid,
    grant: bool,
) -> Result<Option<(Uuid, GitDeadline)>, MembershipError> {
    if std::env::var_os("CICD_AUTH__CENTRAL_JWKS_URI").is_none() {
        return Ok(None);
    }
    let identity = identity.ok_or(MembershipError::Forbidden)?;
    let central = identity
        .central
        .as_ref()
        .ok_or(MembershipError::Forbidden)?;
    if identity.product_personal.is_some()
        || identity.claims.service_account_name.is_some()
        || identity.claims.role == "service_account"
        || !central.is_human()
        || identity.claims.sub == target
    {
        return Err(MembershipError::Forbidden);
    }
    identity.require_scope("ci-cd:write")?;
    let (kind, enabled, subject): (String, bool, Option<String>) =
        store::lock_target(&mut *tx, target)
            .await?
            .ok_or(MembershipError::UserNotFound)?;
    let subject = subject.as_deref().and_then(|value| {
        Uuid::parse_str(value)
            .ok()
            .filter(|id| !id.is_nil() && id.to_string() == value)
    });
    if kind != "service_account"
        || (grant && !enabled)
        || subject.is_none()
        || subject.is_some_and(|id| id.to_string() == central.context.user_id)
    {
        return Err(MembershipError::Forbidden);
    }
    let clock = GitDeadline::native(
        identity
            .original_deadline()?
            .ok_or(MembershipError::Forbidden)?,
    )?;
    Ok(Some((identity.claims.sub, clock)))
}

fn default_agent_subjects(
    raw: Option<&str>,
    required: bool,
) -> Result<std::collections::BTreeMap<Uuid, String>, MembershipError> {
    use serde::de::{MapAccess, Visitor};
    struct Subjects;
    impl<'de> Visitor<'de> for Subjects {
        type Value = std::collections::BTreeMap<Uuid, String>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("unique canonical subjects mapped to catalog professions")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
            let mut result = Self::Value::new();
            while let Some((subject, role)) = input.next_entry::<String, String>()? {
                let id = subject
                    .parse::<Uuid>()
                    .ok()
                    .filter(|id| !id.is_nil() && id.to_string() == subject);
                let valid_role = role.len() >= 2
                    && role.len() <= 32
                    && role.as_bytes()[0].is_ascii_lowercase()
                    && role
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                let id = id.filter(|_| valid_role).ok_or_else(|| {
                    <A::Error as serde::de::Error>::custom("invalid catalog subject or profession")
                })?;
                if result.insert(id, role).is_some() {
                    return Err(<A::Error as serde::de::Error>::custom(
                        "duplicate catalog subject",
                    ));
                }
            }
            Ok(result)
        }
    }
    let Some(raw) = raw else {
        return if required {
            Err(MembershipError::ProjectionRequired)
        } else {
            Ok(std::collections::BTreeMap::new())
        };
    };
    let mut input = serde_json::Deserializer::from_str(raw);
    let result = serde::Deserializer::deserialize_map(&mut input, Subjects)
        .map_err(|_| MembershipError::InvalidProjection)?;
    input
        .end()
        .map_err(|_| MembershipError::InvalidProjection)?;
    if result.is_empty() {
        return Err(MembershipError::ProjectionRequired);
    }
    Ok(result)
}

fn default_agent_project_role(profession: &str) -> &'static str {
    match profession {
        "developer" | "devops" => "developer",
        _ => "viewer",
    }
}

/// Base publishes installed catalog identities; this project owner grants only
/// the existing project membership, atomically with its real repository binding.
pub(crate) async fn enroll_default_agents(
    config: &SdlcWorkspaceConfig,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    repository: Uuid,
    identity: Option<&VerifiedRequestIdentity>,
) -> Result<(), MembershipError> {
    let subjects = configured_default_subjects(config)?;
    if subjects.is_empty() {
        return Ok(());
    }
    let identity = identity.ok_or(MembershipError::Forbidden)?;
    if identity.claims.role == "service_account" || identity.claims.service_account_name.is_some() {
        return Err(MembershipError::Forbidden);
    }
    identity.require_scope("ci-cd:write")?;
    let human = store::read_actor(&mut *tx, identity.claims.sub, project).await?;
    if !human.is_some_and(|(enabled, kind, role)| {
        enabled
            && kind != "service_account"
            && (role == "maintainer"
                || matches!(identity.claims.role.as_str(), "admin" | "maintainer"))
    }) {
        return Err(MembershipError::Forbidden);
    }
    let clock = match identity.central.as_ref() {
        Some(central) => GitDeadline::identity(central),
        None => GitDeadline::native(
            identity
                .original_deadline()?
                .ok_or(MembershipError::Forbidden)?,
        )?,
    };
    clock.bind_commit_clock(tx).await?;
    grant_default_agents(
        tx,
        project,
        repository,
        subjects,
        &identity.claims.sub.to_string(),
    )
    .await
}

fn configured_default_subjects(
    config: &SdlcWorkspaceConfig,
) -> Result<std::collections::BTreeMap<Uuid, String>, MembershipError> {
    let raw = match std::env::var("CICD_DEFAULT_AGENT_SUBJECTS_JSON") {
        Ok(raw) => Some(raw),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return Err(MembershipError::InvalidProjection),
    };
    default_agent_subjects(
        raw.as_deref(),
        config.tracker_read_url.is_some() || config.operation_subject.is_some(),
    )
}

async fn grant_default_agents(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    repository: Uuid,
    subjects: std::collections::BTreeMap<Uuid, String>,
    actor: &str,
) -> Result<(), MembershipError> {
    store::lock_binding(&mut *tx, project, repository)
        .await?
        .ok_or(MembershipError::AgentBindingRequired)?;
    for (subject, profession) in subjects {
        let user = store::lock_agent(&mut *tx, subject)
            .await?
            .ok_or(MembershipError::AgentUnconfirmed)?;
        let role = default_agent_project_role(&profession);
        if store::upsert_default_agent(&mut *tx, project, user, role).await? {
            audit_log::append(
                &mut **tx,
                "project_membership.upserted",
                "project",
                project,
                Some(&format!("{actor}:{user}:{role}")),
                Some(serde_json::json!([{"kind":"local_user_id","alias":user}])),
            )
            .await?;
        }
    }
    Ok(())
}

pub(crate) async fn enroll_planned_source_agents(
    config: &SdlcWorkspaceConfig,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    repository: Uuid,
    maintainer: Uuid,
    authority: &pdlc_shared::space_lifecycle::SpaceOwnerAuthority,
) -> Result<(), MembershipError> {
    if !authority.is_current() {
        return Err(MembershipError::Forbidden);
    }
    let human = store::read_actor(&mut *tx, maintainer, project).await?;
    if !human.is_some_and(|(enabled, kind, role)| {
        enabled && kind != "service_account" && role == "maintainer"
    }) {
        return Err(MembershipError::Forbidden);
    }
    GitDeadline::native(authority.monotonic_deadline())?
        .bind_commit_clock(tx)
        .await?;
    let subjects = configured_default_subjects(config)?;
    if subjects.is_empty() {
        return Ok(());
    }
    grant_default_agents(
        tx,
        project,
        repository,
        subjects,
        &authority.identity().subject,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creator_membership_is_derived_from_instance_role() {
        assert_eq!(default_project_role("admin"), Some("maintainer"));
        assert_eq!(default_project_role("maintainer"), Some("maintainer"));
        assert_eq!(default_project_role("developer"), Some("developer"));
        assert_eq!(default_project_role("viewer"), None);
    }

    #[test]
    fn default_agent_projection_requires_installed_subjects_and_rejects_invalid_map() {
        assert!(default_agent_subjects(None, false).unwrap().is_empty());
        for raw in [None, Some("{}")] {
            assert!(matches!(
                default_agent_subjects(raw, true),
                Err(MembershipError::ProjectionRequired)
            ));
        }
        let subject = Uuid::new_v4();
        for raw in [
            "[]".to_owned(),
            format!(r#"{{"{subject}":"reviewer","{subject}":"developer"}}"#),
            format!(r#"{{"{}":"reviewer"}}"#, Uuid::nil()),
            format!(r#"{{"{}":"reviewer"}}"#, subject.simple()),
            format!(r#"{{"{subject}":"Reviewer"}}"#),
            format!(r#"{{"{subject}":""}}"#),
            format!(r#"{{"{subject}":"reviewer"}} true"#),
        ] {
            assert!(
                matches!(
                    default_agent_subjects(Some(&raw), true),
                    Err(MembershipError::InvalidProjection)
                ),
                "{raw}"
            );
        }
    }

    #[test]
    fn default_agent_projection_uses_stage_write_policy_without_fixed_catalog_size() {
        let subject = Uuid::new_v4();
        let map =
            default_agent_subjects(Some(&format!(r#"{{"{subject}":"release_auditor"}}"#)), true)
                .unwrap();
        assert_eq!(map.get(&subject).unwrap(), "release_auditor");
        for role in [
            "project_manager",
            "analyst",
            "architect",
            "reviewer",
            "tester",
            "release_auditor",
        ] {
            assert_eq!(default_agent_project_role(role), "viewer");
        }
        for role in ["developer", "devops"] {
            assert_eq!(default_agent_project_role(role), "developer");
        }
    }
}
