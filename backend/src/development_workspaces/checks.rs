//! Read back existing checks without submitting a new workspace operation.
use super::{catalog, error, pool};
use crate::{
    api::{ApiError, AppState},
    request_identity::VerifiedRequestIdentity,
};
use cicd_domain::development_workspace::WorkspaceAction;
use cicd_infra::development_workspace::{self as store, Operation, Session, Workspace};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Serialize, utoipa::ToSchema)]
pub struct CurrentSessionChecks {
    pub session_id: Uuid,
    pub operations: Vec<Operation>,
    /// Existing receipts cannot be selected until the accepted configuration is readable.
    pub configuration_error: Option<String>,
}

pub(super) async fn read(
    state: &AppState,
    workspace: &Workspace,
    session: Option<&Session>,
    identity: &VerifiedRequestIdentity,
) -> Result<Option<CurrentSessionChecks>, ApiError> {
    let Some(session) = session.filter(|session| session.actor_id == identity.claims.sub) else {
        return Ok(None);
    };
    let owner = if identity.central.is_some() || identity.product_personal.is_some() {
        identity
            .space_identity()?
            .subject
            .parse()
            .map_err(|_| ApiError::forbidden())?
    } else {
        identity.claims.sub
    };
    if session.owner_subject != owner {
        return Ok(None);
    }
    let receipts = store::session_checks(
        pool(state)?,
        workspace.id,
        session.id,
        session.actor_id,
        owner,
    )
    .await
    .map_err(error)?;
    let mut readback = CurrentSessionChecks {
        session_id: session.id,
        operations: Vec::new(),
        configuration_error: None,
    };
    match matching_checks(state, workspace, receipts).await {
        Ok(operations) => readback.operations = operations,
        Err(error) => readback.configuration_error = Some(error.message),
    }
    Ok(Some(readback))
}

async fn matching_checks(
    state: &AppState,
    workspace: &Workspace,
    receipts: Vec<store::SessionCheck>,
) -> Result<Vec<Operation>, ApiError> {
    if receipts.is_empty() {
        return Ok(Vec::new());
    }
    let mut connection = pool(state)?.acquire().await.map_err(ApiError::internal)?;
    let mut operations = Vec::new();
    for receipt in receipts {
        let action: WorkspaceAction = serde_json::from_value(receipt.operation.request.clone())
            .map_err(|_| ApiError::conflict("workspace_saved_command_invalid"))?;
        let WorkspaceAction::Check {
            recipe,
            source_pipeline_id: None,
            ..
        } = &action
        else {
            continue;
        };
        if !is_reusable_recipe(&workspace.profile, recipe) {
            continue;
        }
        let mut current =
            catalog::operation_plan(state, &mut connection, workspace, &action).await?;
        catalog::bind_execution_environment(&mut connection, workspace, &mut current).await?;
        if same_check_plan(receipt.execution_plan, &current) {
            operations.push(receipt.operation);
        }
    }
    Ok(operations)
}

fn same_check_plan(mut original: Value, current: &Value) -> bool {
    // The sealed execution authority is specific to the original operation.
    // The build inputs are fully described by the remaining plan.
    if let Some(plan) = original.as_object_mut() {
        plan.remove("developerAuthority");
    }
    original == *current
}

fn is_reusable_recipe(profile: &Value, recipe: &str) -> bool {
    profile["checks"].as_array().is_some_and(|checks| {
        checks.iter().any(|check| {
            check["key"] == recipe
                && matches!(check["executor"].as_str(), Some("forge" | "forge-build"))
                && check["requiresRuntime"] == false
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reuse_requires_every_frozen_check_input() {
        let current = json!({
            "catalogHash":"catalog", "profileHash":"profile", "recipeHash":"recipe",
            "recipe":"publish", "repositories":[{"id":"repo"}],
            "pipeline":{"version":1,"jobs":{"publish":{"image_publish":{"tag":"qa"}}}},
            "environmentHash":"environment", "environment":{"id":"stand"}
        });
        let mut original = current.clone();
        original["developerAuthority"] = json!({"sealed":"operation-specific"});
        assert!(same_check_plan(original.clone(), &current));
        for field in [
            "catalogHash",
            "profileHash",
            "recipeHash",
            "recipe",
            "repositories",
            "pipeline",
            "environmentHash",
            "environment",
        ] {
            let mut changed = current.clone();
            changed[field] = json!("changed");
            assert!(!same_check_plan(original.clone(), &changed), "{field}");
        }
        let profile = json!({"checks":[
            {"key":"publish","executor":"forge-build","requiresRuntime":false},
            {"key":"source","executor":"forge","requiresRuntime":false},
            {"key":"runtime","executor":"forge","requiresRuntime":true},
            {"key":"deploy","executor":"forge-delivery","requiresRuntime":false}
        ]});
        assert!(is_reusable_recipe(&profile, "publish"));
        assert!(is_reusable_recipe(&profile, "source"));
        assert!(!is_reusable_recipe(&profile, "runtime"));
        assert!(!is_reusable_recipe(&profile, "deploy"));
        assert!(!is_reusable_recipe(&profile, "unknown"));
    }
}
