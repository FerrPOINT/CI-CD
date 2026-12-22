//! Current Tracker assignment, independent from native runs and CI workspaces.
use crate::api::ApiError;
use cicd_domain::{development_workspace::WorkspaceAction, sdlc_workspace::WorkspaceRole};
use pdlc_shared::{
    project_spaces::{
        ProjectSpaceOwnerQuery, ProjectSpaceOwnerReadback, ProjectSpaceOwnerSelector,
    },
    resource_context::{NamespaceRef, TaskRef},
    space_access::SpaceRef,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkspaceAssignment {
    pub task_id: Uuid,
    pub assignment_id: Uuid,
    pub execution_id: Uuid,
    pub agent_id: Uuid,
    pub version: i64,
    pub machine_subject: Uuid,
    pub requirement_revision: i64,
    pub stage: String,
    pub role: WorkspaceRole,
    pub source: Value,
}

pub(super) struct WorkspacePreparation {
    pub(super) commit: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AssignmentAccess {
    Active,
    Preparing,
    Reading,
    OwnedSession(Uuid),
}

impl AssignmentAccess {
    pub fn for_action(action: &WorkspaceAction) -> Self {
        match action {
            WorkspaceAction::BeginSession { .. } | WorkspaceAction::Prepare { .. } => {
                Self::Preparing
            }
            WorkspaceAction::EndSession { session_id } => Self::OwnedSession(*session_id),
            _ => Self::Active,
        }
    }
}

impl WorkspaceAssignment {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read(
        context: &Value,
        space: &SpaceRef,
        tracker: Uuid,
        project: Uuid,
        task: Uuid,
        subject: Uuid,
        repository: Uuid,
        workspace: Uuid,
        access: AssignmentAccess,
    ) -> Result<(Self, Option<WorkspacePreparation>), ApiError> {
        let denied = ApiError::forbidden;
        if matches!(access, AssignmentAccess::OwnedSession(_)) {
            return Err(denied());
        }
        let query = ProjectSpaceOwnerQuery {
            space: space.clone(),
            selector: ProjectSpaceOwnerSelector::Task {
                task: TaskRef {
                    tracker_instance_id: tracker,
                    task_id: task,
                },
            },
        };
        let proof =
            ProjectSpaceOwnerReadback::deserialize(&context["relation"]).map_err(|_| denied())?;
        if !proof.valid_for(
            &query,
            tracker,
            time::OffsetDateTime::now_utc().unix_timestamp(),
        ) || proof.project.project_id != project
        {
            return Err(denied());
        }
        let execution = &context["execution"];
        let role: WorkspaceRole =
            serde_json::from_value(execution["workspace_role"].clone()).map_err(|_| denied())?;
        if !matches!(role, WorkspaceRole::Developer | WorkspaceRole::Devops) {
            return Err(denied());
        }
        let assignment = &execution["assignment"];
        let source = &execution["source_binding"];
        let source_space = NamespaceRef::deserialize(&source["namespace"]).map_err(|_| denied())?;
        let preparation = if execution["status"] == "InProgress"
            || (access == AssignmentAccess::Preparing
                && role == WorkspaceRole::Devops
                && execution["status"] == "Ready")
            || (access == AssignmentAccess::Reading && execution["status"] == "Completed")
        {
            None
        } else if matches!(
            access,
            AssignmentAccess::Preparing | AssignmentAccess::Reading
        ) && execution["status"] == "Ready"
        {
            if role != WorkspaceRole::Developer
                || execution["workspace_preparation_authorized"] != true
            {
                return Err(denied());
            }
            let commit = match execution.get("workspace_preparation_commit") {
                Some(Value::String(sha)) if commit_sha(sha) => Some(sha.clone()),
                Some(Value::Null) => None,
                _ => return Err(denied()),
            };
            Some(WorkspacePreparation { commit })
        } else {
            return Err(denied());
        };
        if execution["interaction_protocol"] != "configured-cli-v1"
            || execution["root_task_id"] != task.to_string()
            || assignment["machine_subject"] != subject.to_string()
            || subject.is_nil()
            || source["contract_version"] != 1
            || source["task_id"] != task.to_string()
            || source["root_task_id"] != task.to_string()
            || source["project_id"] != project.to_string()
            || source["tracker_instance_id"]
                .as_str()
                .is_none_or(str::is_empty)
            || source["repository_id"] != repository.to_string()
            || source["development_workspace_id"] != workspace.to_string()
            || source_space.registry_instance_id != space.registry_instance_id
            || source_space.namespace_id != space.space_id
            || source["requirement_revision"] != execution["requirement_revision"]
            || !source["base_ref"]
                .as_str()
                .is_some_and(crate::registered_source::full_branch)
            || !source["candidate_ref"]
                .as_str()
                .is_some_and(crate::registered_source::full_branch)
            || source["base_ref"] == source["candidate_ref"]
        {
            return Err(denied());
        }
        let id = |key: &str| -> Result<Uuid, ApiError> {
            let raw = assignment[key].as_str().ok_or_else(denied)?;
            Uuid::parse_str(raw)
                .ok()
                .filter(|id| !id.is_nil() && id.to_string() == raw)
                .ok_or_else(denied)
        };
        let version = |value: &Value| -> Result<i64, ApiError> {
            value
                .as_i64()
                .filter(|v| *v > 0 && *v <= 9_007_199_254_740_991)
                .ok_or_else(denied)
        };
        Ok((
            Self {
                task_id: task,
                assignment_id: id("assignment_id")?,
                execution_id: id("execution_id")?,
                agent_id: id("agent_id")?,
                version: version(&assignment["version"])?,
                machine_subject: subject,
                requirement_revision: version(&execution["requirement_revision"])?,
                stage: execution["stage"]
                    .as_str()
                    .filter(|stage| !stage.is_empty())
                    .ok_or_else(denied)?
                    .to_owned(),
                role,
                source: source.clone(),
            },
            preparation,
        ))
    }

    pub(super) fn is_developer(&self) -> bool {
        self.role == WorkspaceRole::Developer
    }

    pub(super) fn is_devops(&self) -> bool {
        self.role == WorkspaceRole::Devops
    }

    pub(super) fn require_action(
        &self,
        action: &WorkspaceAction,
        profile: &Value,
    ) -> Result<(), ApiError> {
        let allowed = match action {
            WorkspaceAction::Check {
                recipe,
                source_pipeline_id,
                ..
            } => profile["checks"].as_array().is_some_and(|checks| {
                checks.iter().any(|check| {
                    check["key"] == *recipe
                        && if self.is_developer() {
                            source_pipeline_id.is_none()
                                && check["requiresRuntime"] == false
                                && (check["executor"] == "forge"
                                    || (check["executor"] == "forge-build"
                                        && check["kind"] == "build"
                                        && check.get("commands").is_none()))
                        } else {
                            self.is_devops()
                                && source_pipeline_id.is_some_and(|id| !id.is_nil())
                                && check["executor"] == "forge-delivery"
                        }
                })
            }),
            WorkspaceAction::BeginSession { .. } | WorkspaceAction::EndSession { .. } => true,
            WorkspaceAction::Prepare { .. } => self.is_developer(),
            _ => false,
        };
        if allowed {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }

    pub(super) fn require_same(&self, saved: &Self) -> Result<(), ApiError> {
        if self == saved {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }
}

fn commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn machine_action(action: &WorkspaceAction) -> bool {
    matches!(
        action,
        WorkspaceAction::BeginSession { .. }
            | WorkspaceAction::EndSession { .. }
            | WorkspaceAction::Prepare { .. }
            | WorkspaceAction::Check { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context(
        space: &SpaceRef,
        tracker: Uuid,
        project: Uuid,
        task: Uuid,
        actor: Uuid,
        repository: Uuid,
        workspace: Uuid,
    ) -> Value {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        json!({"relation": {
                "space":space,
                "project":{"tracker_instance_id":tracker,"project_id":project},
                "task":{"tracker_instance_id":tracker,"task_id":task},"task_key":"DEV-1",
                "links_revision":1,"lifecycle_revision":1,"archived":false,
                "validity":{"observed_at":now,"valid_until":now+60}},
            "execution":{"interaction_protocol":"configured-cli-v1","root_task_id":task,
                "stage":"build-candidate","workspace_role":"developer","status":"InProgress","requirement_revision":3,
                "workspace_preparation_commit":null,
                "source_binding":{"contract_version":1,"task_id":task,"root_task_id":task,
                    "development_workspace_id":workspace,
                    "project_id":project,"tracker_instance_id":tracker,"repository_id":repository,
                    "forge_instance_id":Uuid::new_v4(),"namespace":{"registry_instance_id":space.registry_instance_id,"namespace_id":space.space_id},"requirement_revision":3,
                    "base_ref":"refs/heads/main","base_commit":"a".repeat(40),
                    "candidate_ref":format!("refs/heads/workspace/{task}")},
                "assignment":{"assignment_id":Uuid::new_v4(),"execution_id":Uuid::new_v4(),
                    "agent_id":Uuid::new_v4(),"version":7,"machine_subject":actor}}})
    }

    #[test]
    fn current_assignment_accepts_initial_and_rework_and_rejects_foreign_or_stale_context() {
        let space = SpaceRef {
            registry_instance_id: Uuid::new_v4(),
            space_id: Uuid::new_v4(),
        };
        let (tracker, project, task, actor) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let repository = Uuid::new_v4();
        let workspace = Uuid::new_v4();
        let lifecycle_tracker = Uuid::new_v4();
        let mut initial = context(&space, tracker, project, task, actor, repository, workspace);
        initial["execution"]["source_binding"]["tracker_instance_id"] = json!(lifecycle_tracker);
        let read = |v: &Value| {
            WorkspaceAssignment::read(
                v,
                &space,
                tracker,
                project,
                task,
                actor,
                repository,
                workspace,
                AssignmentAccess::Active,
            )
            .map(|(assignment, _)| assignment)
        };
        let saved = read(&initial).unwrap();
        assert_eq!(
            saved.source["tracker_instance_id"],
            json!(lifecycle_tracker)
        );
        saved.require_same(&saved).unwrap();
        let mut completed = initial.clone();
        completed["execution"]["status"] = json!("Completed");
        for access in [
            AssignmentAccess::Active,
            AssignmentAccess::Preparing,
            AssignmentAccess::Reading,
            AssignmentAccess::OwnedSession(Uuid::new_v4()),
        ] {
            let result = WorkspaceAssignment::read(
                &completed, &space, tracker, project, task, actor, repository, workspace, access,
            );
            if access == AssignmentAccess::Reading {
                let (closing, deadline) = result.unwrap();
                closing.require_same(&saved).unwrap();
                assert!(deadline.is_none());
            } else {
                assert!(result.is_err());
            }
        }
        let mut rework = initial.clone();
        rework["execution"]["stage"] = json!("Rework");
        let repaired = read(&rework).unwrap();
        assert!(repaired.require_same(&saved).is_err());
        let mut reserved = initial.clone();
        reserved["execution"]["status"] = json!("Ready");
        let read_preparation = |v: &Value| {
            WorkspaceAssignment::read(
                v,
                &space,
                tracker,
                project,
                task,
                actor,
                repository,
                workspace,
                AssignmentAccess::Preparing,
            )
        };
        assert!(read_preparation(&reserved).is_err());
        assert!(
            WorkspaceAssignment::read(
                &reserved,
                &space,
                tracker,
                project,
                task,
                actor,
                repository,
                workspace,
                AssignmentAccess::OwnedSession(Uuid::new_v4()),
            )
            .is_err()
        );
        reserved["execution"]["workspace_preparation_expires_at"] = json!(
            (time::OffsetDateTime::now_utc() + time::Duration::seconds(30))
                .format(&time::format_description::well_known::Rfc3339)
                .expect("UTC timestamp")
        );
        reserved["execution"]["workspace_preparation_commit"] = json!("a".repeat(40));
        assert!(read(&reserved).is_err());
        assert!(
            read_preparation(&reserved).is_err(),
            "an old expiry is not authorization"
        );
        reserved["execution"]["workspace_preparation_authorized"] = json!(true);
        reserved["execution"]["workspace_preparation_expires_at"] = Value::Null;
        let (preparing, deadline) = read_preparation(&reserved).unwrap();
        preparing.require_same(&saved).unwrap();
        assert!(deadline.is_some());
        reserved["execution"]["workspace_preparation_expires_at"] = json!(
            (time::OffsetDateTime::now_utc() - time::Duration::seconds(1))
                .format(&time::format_description::well_known::Rfc3339)
                .expect("UTC timestamp")
        );
        assert!(
            read_preparation(&reserved).is_ok(),
            "historical expiry is not an ownership deadline"
        );
        reserved["execution"]["workspace_preparation_authorized"] = json!(false);
        assert!(read_preparation(&reserved).is_err());
        for (pointer, value) in [
            (
                "/relation/project/tracker_instance_id",
                json!(Uuid::new_v4()),
            ),
            ("/relation/space/space_id", json!(Uuid::new_v4())),
            (
                "/relation/space/registry_instance_id",
                json!(Uuid::new_v4()),
            ),
            ("/relation/project/project_id", json!(Uuid::new_v4())),
            ("/relation/task/task_id", json!(Uuid::new_v4())),
            ("/relation/task/tracker_instance_id", json!(Uuid::new_v4())),
            ("/relation/archived", json!(true)),
            ("/relation/links_revision", json!(0)),
            ("/relation/validity/valid_until", json!(0)),
            ("/execution", Value::Null),
            ("/execution/root_task_id", json!(Uuid::new_v4())),
            ("/execution/interaction_protocol", json!("legacy")),
            ("/execution/status", json!("Completed")),
            ("/execution/stage", json!("")),
            ("/execution/workspace_role", json!("tester")),
            ("/execution/workspace_role", Value::Null),
            (
                "/execution/assignment/machine_subject",
                json!(Uuid::new_v4()),
            ),
            ("/execution/assignment/agent_id", json!(Uuid::nil())),
            ("/execution/assignment/version", json!(0)),
            (
                "/execution/assignment/version",
                json!(9_007_199_254_740_992_i64),
            ),
            ("/execution/requirement_revision", Value::Null),
            ("/execution/source_binding", Value::Null),
            (
                "/execution/source_binding/development_workspace_id",
                Value::Null,
            ),
            (
                "/execution/source_binding/development_workspace_id",
                json!(Uuid::new_v4()),
            ),
            (
                "/execution/source_binding/repository_id",
                json!(Uuid::new_v4()),
            ),
            ("/execution/source_binding/task_id", json!(Uuid::new_v4())),
            ("/execution/source_binding/tracker_instance_id", Value::Null),
            (
                "/execution/source_binding/namespace/namespace_id",
                json!(Uuid::new_v4()),
            ),
            ("/execution/source_binding/requirement_revision", json!(4)),
            ("/execution/source_binding/base_ref", json!("main")),
            (
                "/execution/source_binding/candidate_ref",
                json!("refs/heads/main"),
            ),
            (
                "/execution/source_binding/candidate_ref",
                json!("refs/heads/../other"),
            ),
        ] {
            let mut changed = initial.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(read(&changed).is_err(), "accepted {pointer}");
        }
        for pointer in [
            "/execution/assignment/assignment_id",
            "/execution/assignment/execution_id",
            "/execution/assignment/agent_id",
            "/execution/assignment/version",
            "/execution/requirement_revision",
            "/execution/source_binding/tracker_instance_id",
        ] {
            let mut changed = initial.clone();
            *changed.pointer_mut(pointer).unwrap() = if pointer.ends_with("version") {
                json!(8)
            } else if pointer.ends_with("revision") {
                json!(4)
            } else {
                json!(Uuid::new_v4())
            };
            if pointer.ends_with("revision") {
                changed["execution"]["source_binding"]["requirement_revision"] = json!(4);
            }
            assert!(
                read(&changed).unwrap().require_same(&saved).is_err(),
                "replayed {pointer}"
            );
        }
    }

    #[test]
    fn deployment_assignment_uses_its_own_session_and_only_published_delivery_checks() {
        let space = SpaceRef {
            registry_instance_id: Uuid::new_v4(),
            space_id: Uuid::new_v4(),
        };
        let (tracker, project, task, actor, repository, workspace) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let mut value = context(&space, tracker, project, task, actor, repository, workspace);
        let developer = WorkspaceAssignment::read(
            &value,
            &space,
            tracker,
            project,
            task,
            actor,
            repository,
            workspace,
            AssignmentAccess::Active,
        )
        .unwrap()
        .0;
        value["execution"]["stage"] = json!("publish-to-preview");
        value["execution"]["workspace_role"] = json!("devops");
        let read = |value: &Value, access| {
            WorkspaceAssignment::read(
                value, &space, tracker, project, task, actor, repository, workspace, access,
            )
        };
        let deployment = read(&value, AssignmentAccess::Active).unwrap().0;
        assert!(!deployment.is_developer());
        assert!(deployment.is_devops());
        assert!(deployment.require_same(&developer).is_err());
        let profile = json!({"checks":[{"key":"unit","executor":"forge","requiresRuntime":false},
            {"key":"release","executor":"forge-delivery","requiresRuntime":true},
            {"key":"publish","kind":"build","executor":"forge-build","requiresRuntime":false}]});
        let release = WorkspaceAction::Check {
            recipe: "release".into(),
            source_commit: "a".repeat(40),
            source_pipeline_id: Some(Uuid::new_v4()),
        };
        assert!(deployment.require_action(&release, &profile).is_ok());
        assert!(developer.require_action(&release, &profile).is_err());
        let publication = WorkspaceAction::Check {
            recipe: "publish".into(),
            source_commit: "a".repeat(40),
            source_pipeline_id: None,
        };
        assert!(developer.require_action(&publication, &profile).is_ok());
        assert!(deployment.require_action(&publication, &profile).is_err());
        let mut runtime_profile = profile.clone();
        runtime_profile["checks"][2]["requiresRuntime"] = json!(true);
        assert!(
            developer
                .require_action(&publication, &runtime_profile)
                .is_err()
        );
        for (recipe, source_pipeline_id) in [
            ("release", None),
            ("release", Some(Uuid::nil())),
            ("unit", None),
            ("unit", Some(Uuid::new_v4())),
            ("unknown", Some(Uuid::new_v4())),
        ] {
            assert!(
                deployment
                    .require_action(
                        &WorkspaceAction::Check {
                            recipe: recipe.into(),
                            source_commit: "a".repeat(40),
                            source_pipeline_id
                        },
                        &profile
                    )
                    .is_err()
            );
        }
        assert!(
            deployment
                .require_action(
                    &WorkspaceAction::BeginSession {
                        task: task.to_string()
                    },
                    &profile
                )
                .is_ok()
        );
        assert!(
            deployment
                .require_action(&WorkspaceAction::Start {}, &profile)
                .is_err()
        );
        for (pointer, replacement) in [
            (
                "/execution/assignment/machine_subject",
                json!(Uuid::new_v4()),
            ),
            (
                "/execution/source_binding/development_workspace_id",
                json!(Uuid::new_v4()),
            ),
            (
                "/execution/source_binding/repository_id",
                json!(Uuid::new_v4()),
            ),
        ] {
            let mut foreign = value.clone();
            *foreign.pointer_mut(pointer).unwrap() = replacement;
            assert!(read(&foreign, AssignmentAccess::Active).is_err());
        }
        value["execution"]["status"] = json!("Completed");
        assert!(read(&value, AssignmentAccess::Active).is_err());
        assert!(read(&value, AssignmentAccess::Reading).is_ok());
        value["execution"]["status"] = json!("Ready");
        assert!(
            read(&value, AssignmentAccess::Preparing)
                .unwrap()
                .1
                .is_none(),
            "DevOps BeginSession has no Developer preparation grant"
        );
        value["execution"]["workspace_preparation_authorized"] = json!(true);
        value["execution"]["workspace_preparation_commit"] = json!("a".repeat(40));
        assert!(read(&value, AssignmentAccess::Preparing).is_ok());
        assert!(read(&value, AssignmentAccess::Active).is_err());
        let prepare = WorkspaceAction::Prepare {
            sources: vec![],
            local: cicd_domain::development_workspace::LocalPreparation {
                machine_id: Uuid::new_v4(),
                profile_hash: "a".repeat(64),
                repositories: vec![],
                tools: vec![],
            },
        };
        assert!(deployment.require_action(&prepare, &profile).is_err());
    }

    #[test]
    fn deployment_assignment_rejects_runtime_free_forge_checks_without_changing_developer_access() {
        let space = SpaceRef {
            registry_instance_id: Uuid::new_v4(),
            space_id: Uuid::new_v4(),
        };
        let (tracker, project, task, actor, repository, workspace) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let mut value = context(&space, tracker, project, task, actor, repository, workspace);
        let developer = WorkspaceAssignment::read(
            &value,
            &space,
            tracker,
            project,
            task,
            actor,
            repository,
            workspace,
            AssignmentAccess::Active,
        )
        .unwrap()
        .0;
        value["execution"]["stage"] = json!("Deployment");
        value["execution"]["workspace_role"] = json!("devops");
        let deployment = WorkspaceAssignment::read(
            &value,
            &space,
            tracker,
            project,
            task,
            actor,
            repository,
            workspace,
            AssignmentAccess::Active,
        )
        .unwrap()
        .0;
        for recipe in ["application-acceptance", "checkout-verification"] {
            let check = WorkspaceAction::Check {
                recipe: recipe.into(),
                source_commit: "a".repeat(40),
                source_pipeline_id: None,
            };
            let profile = json!({"checks":[{
                "key":recipe, "executor":"forge", "kind":"delivery",
                "requiresRuntime":false, "commands":["./verify-application.sh"]
            }]});
            assert!(deployment.require_action(&check, &profile).is_err());
            assert!(developer.require_action(&check, &profile).is_ok());
            let with_publication = WorkspaceAction::Check {
                recipe: recipe.into(),
                source_commit: "a".repeat(40),
                source_pipeline_id: Some(Uuid::new_v4()),
            };
            assert!(
                deployment
                    .require_action(&with_publication, &profile)
                    .is_err()
            );
            assert!(
                developer
                    .require_action(&with_publication, &profile)
                    .is_err()
            );
        }
    }

    #[test]
    fn machine_actions_do_not_include_workspace_operator_actions() {
        assert!(machine_action(&WorkspaceAction::BeginSession {
            task: "R1-7".into()
        }));
        assert!(machine_action(&WorkspaceAction::EndSession {
            session_id: Uuid::new_v4()
        }));
        assert!(machine_action(&WorkspaceAction::Check {
            recipe: "backend-unit".into(),
            source_commit: "a".repeat(40),
            source_pipeline_id: None,
        }));
        for action in [
            WorkspaceAction::Register {},
            WorkspaceAction::Create {},
            WorkspaceAction::Observe {},
            WorkspaceAction::Start {},
            WorkspaceAction::Stop {},
            WorkspaceAction::RecoverSession {
                session_id: Uuid::new_v4(),
            },
            WorkspaceAction::Build {
                source_commit: "a".repeat(40),
            },
        ] {
            assert!(!machine_action(&action));
        }
    }
}
