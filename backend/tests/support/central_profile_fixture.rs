use axum::{Json, Router, routing::get};
use sqlx::PgPool;
use std::sync::{Arc, RwLock};
use tokio::task::JoinHandle;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Profile {
    pub(super) subject: Uuid,
    pub(super) role: String,
    pub(super) expires_in: i64,
    pub(super) scopes: Vec<&'static str>,
}

pub(super) struct CentralProfileFixture {
    pub(super) pool: PgPool,
    pub(super) profile: Arc<RwLock<Profile>>,
    root: PgPool,
    schema: String,
    server: JoinHandle<()>,
}

impl CentralProfileFixture {
    pub(super) async fn start() -> Self {
        let url =
            std::env::var("FORGE_SHARED_SPACE_TEST_DATABASE_URL").expect("owned test database");
        let root = PgPool::connect(&url).await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&root)
            .await
            .unwrap();
        assert_eq!(database, "forge_space_test");
        let schema = format!("forge_role_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&root)
            .await
            .unwrap();
        let own = schema.clone();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .after_connect(move |connection, _| {
                let schema = own.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {schema}"))
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(&url)
            .await
            .unwrap();
        cicd::migrations().await.unwrap().run(&pool).await.unwrap();
        let profile = Arc::new(RwLock::new(Profile {
            subject: Uuid::new_v4(),
            role: "member".into(),
            expires_in: 300,
            scopes: vec!["ci-cd:read", "ci-cd:write", "git:read", "git:write"],
        }));
        let expected = profile.clone();
        let router = Router::new()
            .route(
                "/oidc/jwks",
                get(|| async { Json(serde_json::json!({"keys": []})) }),
            )
            .route(
                "/auth/tokens/introspect",
                get(move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
                    let profile = expected.read().unwrap().clone();
                    async move {
                        assert!(
                            matches!(uri.query(), None | Some("include_lifetime=true")),
                            "known legacy/v2 introspection contracts only"
                        );
                        assert_eq!(
                            headers.get("authorization").unwrap(),
                            "Bearer sdlc_pat_fixture_product_roles"
                        );
                        Json(serde_json::json!({
                            "sub": profile.subject,
                            "email": "fixture@example.test",
                            "subject_role": profile.role,
                            "scopes": profile.scopes,
                            "observed_at": chrono::Utc::now(),
                            "expires_at": chrono::Utc::now() + chrono::Duration::seconds(profile.expires_in),
                        }))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        unsafe {
            std::env::set_var("CICD_AUTH__CENTRAL_JWKS_URI", format!("{origin}/oidc/jwks"));
            std::env::set_var("CICD_AUTH__CENTRAL_ISSUER", &origin);
        }
        Self {
            pool,
            profile,
            root,
            schema,
            server,
        }
    }

    pub(super) async fn close(self) {
        self.server.abort();
        self.pool.close().await;
        sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .execute(&self.root)
            .await
            .unwrap();
        self.root.close().await;
    }
}
