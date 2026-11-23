//! The owner HTTP lifecycle in its own process because the SDK caches the issuer.
#[path = "support/central_profile_fixture.rs"]
mod central_profile_fixture;
#[allow(dead_code)] // This target only uses the runner fixture shared with its own test.
#[path = "support/group_drain.rs"]
mod group_drain;
#[path = "support/pull_fixture.rs"]
mod pull_fixture;
#[path = "support/space_owner.rs"]
mod space_owner;

use central_profile_fixture::{CentralProfileFixture, Profile};
use cicd::central_auth::{link_central_user, try_verified_central};

#[tokio::test]
#[ignore = "requires owned forge_space_test PostgreSQL"]
async fn space_owner_confirms_existing_archived_group_and_preserves_guards() {
    let fixture = CentralProfileFixture::start().await;
    // The catalog readbacks reuse a local human profile already mapped to the issuer.
    let verified = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    link_central_user(&fixture.pool, &verified).await.unwrap();
    space_owner::verify(&fixture.pool, fixture.profile.clone()).await;
    fixture.close().await;
}
