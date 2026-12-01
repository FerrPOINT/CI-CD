//! PostgreSQL reads and writes for the Forge audit log.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize, FromRow, utoipa::ToSchema)]
pub struct AuditEvent {
    pub id: i64,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<Uuid>,
    pub actor: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct AuditLogPage {
    pub items: Vec<AuditEvent>,
    pub total: i64,
    #[schema(minimum = 1, maximum = 200)]
    pub limit: u32,
    #[schema(minimum = 0, maximum = 2147483647)]
    pub offset: i64,
    pub actions: Vec<String>,
}

pub async fn recent(pool: &PgPool) -> Result<Vec<AuditEvent>, sqlx::Error> {
    sqlx::query_as("SELECT id, action, resource_type, resource_id, actor, created_at FROM audit_log ORDER BY created_at DESC LIMIT 200")
        .fetch_all(pool)
        .await
}

pub async fn page(
    pool: &PgPool,
    limit: u32,
    offset: u32,
    action: Option<&str>,
    query: Option<&str>,
) -> Result<AuditLogPage, sqlx::Error> {
    let pattern = query.map(crate::literal_search_pattern);
    let (items, total, actions) =
        sqlx::query_as::<_, (sqlx::types::Json<Vec<AuditEvent>>, i64, Vec<String>)>(
            r#"WITH matching AS NOT MATERIALIZED (
                   SELECT id, action, resource_type, resource_id, actor, created_at
                   FROM audit_log
                   WHERE ($1::text IS NULL OR action = $1)
                     AND ($2::text IS NULL
                       OR action ILIKE $2 ESCAPE '\'
                       OR resource_type ILIKE $2 ESCAPE '\'
                       OR COALESCE(actor, '') ILIKE $2 ESCAPE '\'
                       OR COALESCE(resource_id::text, '') ILIKE $2 ESCAPE '\')
               ), page AS (
                   SELECT * FROM matching ORDER BY created_at DESC, id DESC LIMIT $3 OFFSET $4
               )
               SELECT COALESCE(
                          (SELECT jsonb_agg(page ORDER BY created_at DESC, id DESC) FROM page),
                          '[]'::jsonb
                      ),
                      (SELECT count(*) FROM matching),
                      ARRAY(SELECT DISTINCT action FROM audit_log ORDER BY action)"#,
        )
        .bind(action)
        .bind(pattern.as_deref())
        .bind(i64::from(limit))
        .bind(i64::from(offset))
        .fetch_one(pool)
        .await?;
    Ok(AuditLogPage {
        items: items.0,
        total,
        limit,
        offset: i64::from(offset),
        actions,
    })
}

pub async fn append<'e, E>(
    db: E,
    action: &str,
    resource_type: &str,
    resource_id: Uuid,
    actor: Option<&str>,
    refs: Option<serde_json::Value>,
) -> Result<(), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query(
        "INSERT INTO audit_log (action, resource_type, resource_id, actor,identity_refs) VALUES ($1, $2, $3, $4,$5)",
    )
    .bind(action)
    .bind(resource_type)
    .bind(resource_id)
    .bind(actor)
    .bind(refs)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn record_group_attachment(
    db: &mut sqlx::PgConnection,
    group: Uuid,
    actor: &str,
    evidence: serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_log(action,resource_type,resource_id,actor,evidence)
                 VALUES('space.group_attached','git_group',$1,$2,$3)",
    )
    .bind(group)
    .bind(actor)
    .bind(evidence)
    .execute(db)
    .await?;
    Ok(())
}
