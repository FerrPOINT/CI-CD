//! Project membership rules for explicit grants and default agents.

use cicd_app::Role;
use cicd_infra::{
    audit_log,
    projects::memberships::{self as store, ProjectMembership},
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    api::{ApiError, authz_mw::VerifiedRequestIdentity},
    config::SdlcWorkspaceConfig,
};

pub(crate) async fn list(pool: &PgPool, project: Uuid) -> Result<Vec<ProjectMembership>, ApiError> {
    ensure_project_exists(pool, project).await?;
    store::list(pool, project).await.map_err(ApiError::internal)
}

pub(crate) async fn grant(
    pool: Option<&PgPool>,
    project: Uuid,
    user: Uuid,
    role: &str,
    identity: Option<&VerifiedRequestIdentity>,
) -> Result<ProjectMembership, ApiError> {
    let role = role.trim();
    if !valid_project_role(role) {
        return Err(ApiError::bad_request(
            "role (maintainer, developer, viewer) is required",
        ));
    }
    let pool = pool.ok_or_else(ApiError::unavailable)?;
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    lock_project(&mut tx, project).await?;
    if !store::user_exists(&mut tx, user)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::not_found_named("user"));
    }

    let owner = central_machine_membership_owner(&mut tx, identity, user, true).await?;
    if role != "maintainer" {
        let current = store::role(&mut tx, project, user)
            .await
            .map_err(ApiError::internal)?;
        ensure_maintainer_remains(&mut tx, project, current.as_deref()).await?;
    }
    let membership = store::upsert(&mut *tx, project, user, role)
        .await
        .map_err(ApiError::internal)?;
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
    tx.commit().await.map_err(ApiError::internal)?;
    Ok(membership)
}

pub(crate) async fn revoke(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    identity: Option<&VerifiedRequestIdentity>,
) -> Result<(), ApiError> {
    let mut tx = pool.begin().await.map_err(ApiError::internal)?;
    lock_project(&mut tx, project).await?;
    let owner = central_machine_membership_owner(&mut tx, identity, user, false).await?;
    let role = store::role(&mut tx, project, user)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    ensure_maintainer_remains(&mut tx, project, Some(&role)).await?;
    store::delete(&mut tx, project, user)
        .await
        .map_err(ApiError::internal)?;
    record_manual_change(
        &mut tx,
        project,
        user,
        owner,
        "project_membership.deleted",
        &user.to_string(),
    )
    .await?;
    tx.commit().await.map_err(ApiError::internal)
}

async fn lock_project(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<(), ApiError> {
    store::lock_project(connection, project)
        .await
        .map_err(ApiError::internal)?
        .then_some(())
        .ok_or_else(ApiError::not_found)
}

// Both writers hold the project row lock through the check and the write.
async fn ensure_maintainer_remains(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
    current: Option<&str>,
) -> Result<(), ApiError> {
    if current == Some("maintainer")
        && store::maintainer_count(connection, project)
            .await
            .map_err(ApiError::internal)?
            <= 1
    {
        return Err(ApiError::conflict(
            "project must keep at least one maintainer",
        ));
    }
    Ok(())
}

/// Both HTTP mutations audit the affected identity and bind the same authority
/// clock before their transaction commits.
async fn record_manual_change(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    user: Uuid,
    owner: Option<(Uuid, crate::git_host::GitDeadline)>,
    action: &str,
    target: &str,
) -> Result<(), ApiError> {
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
    .await
    .map_err(ApiError::internal)?;
    if let Some((_, clock)) = owner {
        clock.bind_commit_clock(tx).await?;
    }
    Ok(())
}

async fn ensure_project_exists(pool: &PgPool, project: Uuid) -> Result<(), ApiError> {
    if !cicd_infra::projects::project_exists(pool, project)
        .await
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::not_found());
    }
    Ok(())
}

fn valid_project_role(role: &str) -> bool {
    Role::parse(role).is_some_and(Role::is_project_role)
}

pub(crate) async fn grant_creator(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
    creator: Uuid,
    global_role: &str,
) -> Result<(), ApiError> {
    if let Some(role) = default_project_role(global_role) {
        store::upsert(connection, project, creator, role)
            .await
            .map_err(ApiError::internal)?;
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
) -> Result<Option<(Uuid, crate::git_host::GitDeadline)>, ApiError> {
    if std::env::var_os("CICD_AUTH__CENTRAL_JWKS_URI").is_none() {
        return Ok(None);
    }
    let identity = identity.ok_or_else(ApiError::forbidden)?;
    let central = identity.central.as_ref().ok_or_else(ApiError::forbidden)?;
    if identity.product_personal.is_some()
        || identity.claims.service_account_name.is_some()
        || identity.claims.role == "service_account"
        || !central.is_human()
        || identity.claims.sub == target
    {
        return Err(ApiError::forbidden());
    }
    identity.require_scope("ci-cd:write")?;
    let (kind, enabled, subject): (String, bool, Option<String>) =
        store::lock_target(&mut *tx, target)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::not_found_named("user"))?;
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
        return Err(ApiError::forbidden());
    }
    let clock = crate::git_host::GitDeadline::native(
        identity
            .original_deadline()?
            .ok_or_else(ApiError::forbidden)?,
    )?;
    Ok(Some((identity.claims.sub, clock)))
}

fn default_agent_subjects(
    raw: Option<&str>,
    required: bool,
) -> Result<std::collections::BTreeMap<Uuid, String>, ApiError> {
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
            Err(ApiError::service_unavailable(
                "default_agent_projection_required",
            ))
        } else {
            Ok(std::collections::BTreeMap::new())
        };
    };
    let mut input = serde_json::Deserializer::from_str(raw);
    let result = serde::Deserializer::deserialize_map(&mut input, Subjects)
        .map_err(|_| ApiError::service_unavailable("invalid_default_agent_projection"))?;
    input
        .end()
        .map_err(|_| ApiError::service_unavailable("invalid_default_agent_projection"))?;
    if result.is_empty() {
        return Err(ApiError::service_unavailable(
            "default_agent_projection_required",
        ));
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
) -> Result<(), ApiError> {
    let raw = std::env::var("CICD_DEFAULT_AGENT_SUBJECTS_JSON")
        .map(Some)
        .or_else(|error| match error {
            std::env::VarError::NotPresent => Ok(None),
            _ => Err(ApiError::service_unavailable(
                "invalid_default_agent_projection",
            )),
        })?;
    let subjects = default_agent_subjects(
        raw.as_deref(),
        config.tracker_read_url.is_some() || config.operation_subject.is_some(),
    )?;
    if subjects.is_empty() {
        return Ok(());
    }
    let identity = identity.ok_or_else(ApiError::forbidden)?;
    if identity.claims.role == "service_account" || identity.claims.service_account_name.is_some() {
        return Err(ApiError::forbidden());
    }
    identity.require_scope("ci-cd:write")?;
    let human = store::read_actor(&mut *tx, identity.claims.sub, project)
        .await
        .map_err(ApiError::internal)?;
    if !human.is_some_and(|(enabled, kind, role)| {
        enabled
            && kind != "service_account"
            && (role == "maintainer"
                || matches!(identity.claims.role.as_str(), "admin" | "maintainer"))
    }) {
        return Err(ApiError::forbidden());
    }
    let binding = store::lock_binding(&mut *tx, project, repository)
        .await
        .map_err(ApiError::internal)?;
    binding.ok_or_else(|| ApiError::conflict("default_agent_project_binding_required"))?;
    for (subject, profession) in subjects {
        let user = store::lock_agent(&mut *tx, subject)
            .await
            .map_err(ApiError::internal)?;
        let user = user
            .ok_or_else(|| ApiError::service_unavailable("default_agent_principal_unconfirmed"))?;
        let role = default_agent_project_role(&profession);
        let changed = store::upsert_default_agent(&mut *tx, project, user, role)
            .await
            .map_err(ApiError::internal)?;
        if changed {
            audit_log::append(
                &mut **tx,
                "project_membership.upserted",
                "project",
                project,
                Some(&format!("{}:{user}:{role}", identity.claims.sub)),
                Some(serde_json::json!([{"kind":"local_user_id","alias":user}])),
            )
            .await
            .map_err(ApiError::internal)?;
        }
    }
    let clock = match identity.central.as_ref() {
        Some(central) => crate::git_host::GitDeadline::identity(central),
        None => crate::git_host::GitDeadline::native(
            identity
                .original_deadline()?
                .ok_or_else(ApiError::forbidden)?,
        )?,
    };
    clock.bind_commit_clock(tx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_membership_roles_exclude_instance_admin() {
        assert!(valid_project_role("maintainer"));
        assert!(valid_project_role("developer"));
        assert!(valid_project_role("viewer"));
        assert!(!valid_project_role("admin"));
        assert_eq!(default_project_role("admin"), Some("maintainer"));
        assert_eq!(default_project_role("developer"), Some("developer"));
        assert_eq!(default_project_role("viewer"), None);
    }

    #[test]
    fn default_agent_projection_requires_installed_subjects_and_rejects_invalid_map() {
        assert!(default_agent_subjects(None, false).unwrap().is_empty());
        assert!(default_agent_subjects(None, true).is_err());
        let subject = Uuid::new_v4();
        for raw in [
            "{}".to_owned(),
            "[]".to_owned(),
            format!(r#"{{"{subject}":"reviewer","{subject}":"developer"}}"#),
            format!(r#"{{"{}":"reviewer"}}"#, Uuid::nil()),
            format!(r#"{{"{}":"reviewer"}}"#, subject.simple()),
            format!(r#"{{"{subject}":"Reviewer"}}"#),
            format!(r#"{{"{subject}":""}}"#),
        ] {
            assert!(default_agent_subjects(Some(&raw), true).is_err(), "{raw}");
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
