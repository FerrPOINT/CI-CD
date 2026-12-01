//! PostgreSQL reads and writes for the Forge audit log.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use std::str::FromStr;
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
    /// Exact match count, returned when no continuation cursor was supplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64)]
    pub total: Option<i64>,
    #[schema(minimum = 1, maximum = 200)]
    pub limit: u32,
    #[schema(minimum = 0, maximum = 2147483647)]
    pub offset: i64,
    /// Available action filters, returned when no continuation cursor was supplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Vec<String>)]
    pub actions: Option<Vec<String>>,
    /// Opaque continuation for reading older events in this view.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct AuditCursor {
    through_id: i64,
    before_time: DateTime<Utc>,
    before_id: i64,
}

impl FromStr for AuditCursor {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (through_id, boundary) = value.split_once(':').ok_or(())?;
        let (micros, before_id) = boundary.split_once(':').ok_or(())?;
        let through_id = through_id.parse().map_err(|_| ())?;
        let before_id = before_id.parse().map_err(|_| ())?;
        let before_time =
            DateTime::from_timestamp_micros(micros.parse().map_err(|_| ())?).ok_or(())?;
        if before_id <= 0 || before_id > through_id {
            return Err(());
        }
        Ok(Self {
            through_id,
            before_time,
            before_id,
        })
    }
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
    cursor: Option<AuditCursor>,
) -> Result<AuditLogPage, sqlx::Error> {
    let pattern = query.map(crate::literal_search_pattern);
    let (mut items, total, actions, through_id) =
        sqlx::query_as::<_, (
            sqlx::types::Json<Vec<AuditEvent>>,
            Option<i64>,
            Option<Vec<String>>,
            Option<i64>,
        )>(
            r#"WITH boundary AS (
                   SELECT COALESCE($5::bigint, (SELECT max(id) FROM audit_log)) AS through_id
               ), matching AS NOT MATERIALIZED (
                   SELECT id, action, resource_type, resource_id, actor, created_at
                   FROM audit_log
                   WHERE id <= (SELECT through_id FROM boundary)
                     AND ($1::text IS NULL OR action = $1)
                     AND ($2::text IS NULL
                       OR action ILIKE $2 ESCAPE '\'
                       OR resource_type ILIKE $2 ESCAPE '\'
                       OR COALESCE(actor, '') ILIKE $2 ESCAPE '\'
                       OR COALESCE(resource_id::text, '') ILIKE $2 ESCAPE '\')
               ), page AS (
                   SELECT * FROM matching
                   WHERE ($6::timestamptz IS NULL OR (created_at, id) < ($6, $7::bigint))
                   ORDER BY created_at DESC, id DESC LIMIT $3 OFFSET $4
               )
               SELECT COALESCE(
                          (SELECT jsonb_agg(page ORDER BY created_at DESC, id DESC) FROM page),
                          '[]'::jsonb
                      ),
                      CASE WHEN $5::bigint IS NULL THEN (SELECT count(*) FROM matching) END,
                      CASE WHEN $5::bigint IS NULL THEN ARRAY(
                          SELECT DISTINCT action FROM audit_log
                          WHERE id <= (SELECT through_id FROM boundary) ORDER BY action
                      ) END,
                      (SELECT through_id FROM boundary)"#,
        )
        .bind(action)
        .bind(pattern.as_deref())
        .bind(i64::from(limit) + 1)
        .bind(i64::from(offset))
        .bind(cursor.map(|value| value.through_id))
        .bind(cursor.map(|value| value.before_time))
        .bind(cursor.map(|value| value.before_id))
        .fetch_one(pool)
        .await?;
    let next_cursor = if items.0.len() > limit as usize {
        items.0.pop();
        through_id.zip(items.0.last()).map(|(through_id, last)| {
            format!(
                "{}:{}:{}",
                through_id,
                last.created_at.timestamp_micros(),
                last.id
            )
        })
    } else {
        None
    };
    Ok(AuditLogPage {
        items: items.0,
        total,
        limit,
        offset: i64::from(offset),
        actions,
        next_cursor,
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
