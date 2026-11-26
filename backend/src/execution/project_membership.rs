//! Enrollment of the configured default agents in a project.

use cicd_infra::projects::memberships as store;
use uuid::Uuid;

use crate::{
    api::{ApiError, authz_mw::VerifiedRequestIdentity},
    config::SdlcWorkspaceConfig,
};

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
            cicd_infra::audit_log::append(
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
