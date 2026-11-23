//! Native profile persistence plus the real fresh SDK HTTP verification path.
#[path = "support/central_profile_fixture.rs"]
mod central_profile_fixture;
#[path = "support/git_pr_admission.rs"]
mod git_pr_admission;
#[path = "support/git_scope.rs"]
mod git_scope;
#[path = "support/git_space_admission.rs"]
mod git_space_admission;
#[path = "support/group_drain.rs"]
mod group_drain;
#[path = "support/pull_fixture.rs"]
mod pull_fixture;
#[path = "support/space_owner.rs"]
mod space_owner;
use central_profile_fixture::{CentralProfileFixture, Profile};
use cicd::central_auth::{link_central_user, try_verified_central};
use uuid::Uuid;
#[tokio::test]
#[ignore = "requires owned forge_space_test PostgreSQL and isolated test process"]
async fn unified_central_profile_keeps_local_roles_and_rejects_machine_or_expired_identity() {
    let fixture = CentralProfileFixture::start().await;
    let pool = fixture.pool.clone();
    let profile = fixture.profile.clone();
    let actor = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    let central = profile.read().unwrap().subject;
    let local = Uuid::new_v4();
    sqlx::query("INSERT INTO users(id,username,role,enabled,central_sub) VALUES($1,'Preserved user','viewer',true,$2)").bind(local).bind(central.to_string()).execute(&pool).await.unwrap();
    for role in ["viewer", "developer", "maintainer", "admin"] {
        sqlx::query("UPDATE users SET role=$1 WHERE id=$2")
            .bind(role)
            .bind(local)
            .execute(&pool)
            .await
            .unwrap();
        if matches!(role, "admin" | "maintainer") {
            sqlx::query("INSERT INTO forge_confirmed_user_roles(user_id,role,provenance) VALUES($1,$2,'Explicit native role fixture') ON CONFLICT(user_id) DO UPDATE SET role=EXCLUDED.role")
                .bind(local).bind(role).execute(&pool).await.unwrap();
        }
        let claims = link_central_user(&pool, &actor).await.unwrap();
        assert_eq!(
            claims.sub, local,
            "immutable subject retains the existing random local UUID"
        );
        assert_eq!(
            claims.role, "user",
            "only current central role grants authority; local assignments remain data"
        );
        assert_eq!(
            claims.exp,
            actor.lifetime.local_valid_until(),
            "local claims cannot outlive the original token"
        );
        let stored: (String, String) =
            sqlx::query_as("SELECT username,role FROM users WHERE id=$1")
                .bind(local)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored, ("Preserved user".into(), role.into()));
    }
    let row_lock = pool.begin().await.unwrap();
    let mut row_lock = row_lock;
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
        .bind(local)
        .execute(&mut *row_lock)
        .await
        .unwrap();
    let unchanged = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        link_central_user(&pool, &actor),
    )
    .await
    .expect("existing profile mapping must remain a read")
    .unwrap();
    assert_eq!(unchanged.sub, local);
    row_lock.rollback().await.unwrap();
    // Unknown historical SSO privilege is retained as data, not current authority.
    sqlx::query("DELETE FROM forge_confirmed_user_roles WHERE user_id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(link_central_user(&pool, &actor).await.unwrap().role, "user");
    let stored: String = sqlx::query_scalar("SELECT role FROM users WHERE id=$1")
        .bind(local)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        stored, "admin",
        "do not rewrite unknown assignments to repair authority"
    );
    sqlx::query("INSERT INTO forge_confirmed_user_roles(user_id,role,provenance) VALUES($1,'admin','Explicit preserved assignment')").bind(local).execute(&pool).await.unwrap();
    assert_eq!(link_central_user(&pool, &actor).await.unwrap().role, "user");
    sqlx::query("UPDATE users SET role='viewer' WHERE id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    let markers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM forge_confirmed_user_roles WHERE user_id=$1")
            .bind(local)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(markers, 0, "role changes retire old confirmation");
    // Current central admin grants administration without rewriting local history.
    profile.write().unwrap().role = "admin".into();
    sqlx::query("UPDATE users SET role='viewer' WHERE id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    let platform_admin = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        link_central_user(&pool, &platform_admin)
            .await
            .unwrap()
            .role,
        "admin"
    );
    sqlx::query("UPDATE users SET enabled=false WHERE id=$1")
        .bind(local)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        link_central_user(&pool, &platform_admin).await.is_err(),
        "SSO cannot re-enable the local profile"
    );
    let machine = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: machine,
        role: "service_account".into(),
        expires_in: 300,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let machine = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    assert!(link_central_user(&pool, &machine).await.is_err());
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE central_sub=$1")
        .bind(&machine.context.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "machine authentication cannot JIT a human profile");
    let fresh = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: fresh,
        role: "member".into(),
        expires_in: 300,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let fresh = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        link_central_user(&pool, &fresh).await.unwrap().role,
        "user",
        "new shadow profiles do not create a third human role or administration"
    );
    let expired = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: expired,
        role: "member".into(),
        expires_in: 2,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let expired = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    assert!(link_central_user(&pool, &expired).await.is_err());
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE central_sub=$1")
        .bind(&expired.context.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "expired authority cannot create a profile");
    let waiting_subject = Uuid::new_v4();
    *profile.write().unwrap() = Profile {
        subject: waiting_subject,
        role: "member".into(),
        expires_in: 2,
        scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
    };
    let waiting_proof = try_verified_central("sdlc_pat_fixture_product_roles")
        .await
        .unwrap()
        .unwrap();
    let mut table_lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE users IN SHARE MODE")
        .execute(&mut *table_lock)
        .await
        .unwrap();
    let writer_pool = pool.clone();
    let waiting =
        tokio::spawn(async move { link_central_user(&writer_pool, &waiting_proof).await });
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    table_lock.commit().await.unwrap();
    assert!(
        waiting.await.unwrap().is_err(),
        "expired JIT cannot succeed after its INSERT lock wait"
    );
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE central_sub=$1")
        .bind(waiting_subject.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        n, 0,
        "late JIT INSERT is rolled back, not just hidden by an error response"
    );
    git_scope::verify(&pool, profile.clone()).await;
    space_owner::verify(&pool, profile.clone()).await;
    group_drain::verify(&pool).await;
    fixture.close().await;
}
