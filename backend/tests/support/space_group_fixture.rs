use axum::{
    Extension, Json,
    extract::{Path, State},
};
use cicd::{
    api::AppState,
    space_owner::{self, GitGroupAttachment},
};
use pdlc_shared::{
    space_access::{AdmissionValidity, CentralIdentity, SpaceRef},
    space_lifecycle::{
        DesiredSpaceState, SpaceMetadata, SpaceOwnerAuthority, SpaceOwnerCommandV2,
        SpaceOwnerReadbackV2,
    },
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

pub(crate) fn authority() -> SpaceOwnerAuthority {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    SpaceOwnerAuthority::confirmed(
        CentralIdentity {
            issuer: "https://owner.fixture.invalid".into(),
            subject: "forge-test-owner".into(),
        },
        AdmissionValidity::confirmed(now, now + 300, now + 300).unwrap(),
    )
    .unwrap()
}

pub(crate) fn state(pool: &PgPool) -> Arc<AppState> {
    let config = cicd::config::RuntimeConfig::from_env_source(|_| None, false).unwrap();
    Arc::new(AppState {
        pool: Some(pool.clone()),
        namespace_admission_pool: Some(pool.clone()),
        auth_secret: None,
        git: config.git.to_git_config(),
        config,
        running_jobs: None,
        rate_limiter: Arc::new(cicd::rate_limit::RateLimiter::default()),
    })
}

pub(crate) async fn apply(
    state: Arc<AppState>,
    command: SpaceOwnerCommandV2,
) -> SpaceOwnerReadbackV2 {
    let path = (command.space.registry_instance_id, command.space.space_id);
    let Json(receipt) = space_owner::apply(
        State(state),
        Extension(authority()),
        Path(path),
        Json(command),
    )
    .await
    .unwrap_or_else(|error| panic!("current space owner apply failed: {error:?}"));
    receipt
}

pub(crate) fn next(command: &mut SpaceOwnerCommandV2, desired_state: DesiredSpaceState) {
    command.revision += 1;
    command.operation_id = Uuid::new_v4();
    command.desired_state = desired_state;
}

pub(crate) async fn attach(
    state: Arc<AppState>,
    space: Uuid,
    group: Uuid,
    slug: &str,
    name: &str,
) -> SpaceOwnerCommandV2 {
    let command = SpaceOwnerCommandV2 {
        schema_version: 2,
        space: SpaceRef {
            registry_instance_id: std::env::var("CICD_NAMESPACE__REGISTRY_INSTANCE_ID")
                .unwrap()
                .parse()
                .unwrap(),
            space_id: space,
        },
        participant_instance_id: std::env::var("CICD_NAMESPACE__INSTANCE_ID")
            .unwrap()
            .parse()
            .unwrap(),
        operation_id: Uuid::new_v4(),
        revision: 1,
        desired_state: DesiredSpaceState::Active,
        metadata: SpaceMetadata {
            slug: format!("space-{}", space.simple()),
            name: name.into(),
            description: String::new(),
            responsible_subject: "forge-test-owner".into(),
        },
    };
    assert!(
        apply(state.clone(), command.clone())
            .await
            .matches(&command)
    );
    let input = GitGroupAttachment {
        group_id: group,
        slug: slug.into(),
        expected_space_revision: command.revision,
    };
    let Json(resource) = space_owner::attach_group(
        State(state),
        Extension(authority()),
        Path((command.space.registry_instance_id, space)),
        Json(input),
    )
    .await
    .unwrap_or_else(|error| panic!("current space group attachment failed: {error:?}"));
    assert_eq!(resource.resource_id, group);
    command
}
