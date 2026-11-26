//! PostgreSQL reads and writes for the Forge audit log.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Debug, Serialize, FromRow, utoipa::ToSchema)]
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
    let pattern = query.map(literal_search_pattern);
    let search_pattern = pattern.as_deref();
    let (items, total, actions) = tokio::try_join!(
        audit_log_items(pool, limit, offset, action, search_pattern),
        audit_log_count(pool, action, search_pattern),
        audit_log_actions(pool),
    )?;
    Ok(AuditLogPage {
        items,
        total,
        limit,
        offset: i64::from(offset),
        actions,
    })
}

fn literal_search_pattern(value: &str) -> String {
    let mut pattern = String::with_capacity(value.len() + 2);
    pattern.push('%');
    for ch in value.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

const FILTER: &str = "WHERE ($1::text IS NULL OR action = $1) \
           AND ($2::text IS NULL \
             OR action ILIKE $2 ESCAPE '\\' \
             OR resource_type ILIKE $2 ESCAPE '\\' \
             OR COALESCE(actor, '') ILIKE $2 ESCAPE '\\' \
             OR COALESCE(resource_id::text, '') ILIKE $2 ESCAPE '\\')";

async fn audit_log_items(
    db: &PgPool,
    limit: u32,
    offset: u32,
    action: Option<&str>,
    search_pattern: Option<&str>,
) -> Result<Vec<AuditEvent>, sqlx::Error> {
    sqlx::query_as::<_, AuditEvent>(&format!(
        "SELECT id, action, resource_type, resource_id, actor, created_at \
         FROM audit_log \
         {FILTER} \
         ORDER BY created_at DESC, id DESC \
         LIMIT $3 OFFSET $4"
    ))
    .bind(action)
    .bind(search_pattern)
    .bind(i64::from(limit))
    .bind(i64::from(offset))
    .fetch_all(db)
    .await
}

async fn audit_log_count(
    db: &PgPool,
    action: Option<&str>,
    search_pattern: Option<&str>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT count(*)::bigint FROM audit_log \
         {FILTER}"
    ))
    .bind(action)
    .bind(search_pattern)
    .fetch_one(db)
    .await
}

async fn audit_log_actions(db: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT action FROM audit_log ORDER BY action")
        .fetch_all(db)
        .await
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

#[cfg(test)]
mod tests {
    use super::literal_search_pattern;

    #[test]
    fn literal_search_escapes_wildcards_and_backslash() {
        assert_eq!(
            literal_search_pattern(r"actor_%\name"),
            r"%actor\_\%\\name%"
        );
    }
}
