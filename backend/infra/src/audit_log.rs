//! PostgreSQL reads and writes for the Forge audit log.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo};
use sqlx::{Encode, FromRow, PgPool, Postgres, Type};
use std::str::FromStr;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize, FromRow, utoipa::ToSchema)]
pub struct AuditEvent {
    pub id: i64,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<Uuid>,
    pub actor: Option<String>,
    pub actor_avatar_subject: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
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

const MAX_AUDIT_CURSOR_LENGTH: usize = 6_000;

#[derive(Debug)]
pub struct AuditCursor {
    snapshot: AuditSnapshot,
    epoch: OffsetDateTime,
    before_time: OffsetDateTime,
    before_id: i64,
}

impl FromStr for AuditCursor {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > MAX_AUDIT_CURSOR_LENGTH {
            return Err(());
        }
        let (epoch, boundary) = value.split_once(':').ok_or(())?;
        let (micros, boundary) = boundary.split_once(':').ok_or(())?;
        let (before_id, snapshot) = boundary.split_once(':').ok_or(())?;
        let before_id = before_id.parse().map_err(|_| ())?;
        let before_time = parse_cursor_timestamp(micros)?;
        if before_id <= 0 {
            return Err(());
        }
        Ok(Self {
            snapshot: AuditSnapshot::decode(snapshot)?,
            epoch: parse_cursor_timestamp(epoch)?,
            before_time,
            before_id,
        })
    }
}

fn parse_cursor_timestamp(value: &str) -> Result<OffsetDateTime, ()> {
    let micros = value.parse::<i64>().map_err(|_| ())?;
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(micros) * 1_000).map_err(|_| ())
}

#[derive(Debug)]
struct AuditSnapshot(Vec<u8>);

impl AuditSnapshot {
    fn decode(value: &str) -> Result<Self, ()> {
        let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| ())?;
        // pg_snapshot_send uses network-order count, xmin, xmax and active top-level XIDs.
        let (count, bounds) = bytes.split_first_chunk::<4>().ok_or(())?;
        let (xmin, bounds) = bounds.split_first_chunk::<8>().ok_or(())?;
        let (xmax, active) = bounds.split_first_chunk::<8>().ok_or(())?;
        let (active, trailing) = active.as_chunks::<8>();
        let xmin = u64::from_be_bytes(*xmin);
        let xmax = u64::from_be_bytes(*xmax);
        if !trailing.is_empty()
            || active.len() != u32::from_be_bytes(*count) as usize
            || xmin == 0
            || xmin > xmax
        {
            return Err(());
        }
        let mut previous = 0;
        for xid in active.iter().copied().map(u64::from_be_bytes) {
            if xid < xmin || xid >= xmax || xid <= previous {
                return Err(());
            }
            previous = xid;
        }
        Ok(Self(bytes))
    }
}

impl Type<Postgres> for AuditSnapshot {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("pg_snapshot")
    }
}

impl Encode<'_, Postgres> for AuditSnapshot {
    fn encode_by_ref(&self, buffer: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buffer.extend_from_slice(&self.0);
        Ok(IsNull::No)
    }
}

// Typed references can also include the affected user. Match the exact actor value.
const ACTOR_AVATAR_SUBJECT: &str = "(
    SELECT CASE WHEN count(DISTINCT avatar.subject) = 1 THEN min(avatar.subject) END
    FROM identity_legacy_aliases avatar
    JOIN identity_legacy_issuer issuer ON issuer.issuer = avatar.issuer
    WHERE avatar.alias = actor AND avatar.disposition = 'identity'
      AND ((identity_refs IS NULL AND avatar.kind = 'legacy_actor')
        OR (avatar.kind IN ('local_user_id', 'local_principal_id')
          AND identity_refs @> jsonb_build_array(jsonb_build_object('kind', avatar.kind, 'alias', actor))))
) AS actor_avatar_subject";

pub async fn recent(pool: &PgPool) -> Result<Vec<AuditEvent>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT id, action, resource_type, resource_id, actor, created_at, {ACTOR_AVATAR_SUBJECT}
         FROM audit_log ORDER BY created_at DESC LIMIT 200"
    ))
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
) -> Result<Option<AuditLogPage>, sqlx::Error> {
    let pattern = query.map(crate::literal_search_pattern);
    let (mut items, total, actions, snapshot, epoch) =
        sqlx::query_as::<_, (
            sqlx::types::Json<Vec<AuditEvent>>,
            Option<i64>,
            Option<Vec<String>>,
            Option<Vec<u8>>,
            OffsetDateTime,
        )>(
            &format!(
                r#"WITH matching AS NOT MATERIALIZED (
                   SELECT id, action, resource_type, resource_id, actor, created_at, identity_refs
                   FROM audit_log
                   WHERE ($5::pg_snapshot IS NULL OR (
                       $8::timestamptz = pg_postmaster_start_time()
                       AND (inserted_epoch <> $8 OR pg_visible_in_snapshot(inserted_xid, $5))
                   ))
                     AND ($1::text IS NULL OR action = $1)
                     AND ($2::text IS NULL
                       OR action ILIKE $2 ESCAPE '\'
                       OR resource_type ILIKE $2 ESCAPE '\'
                       OR COALESCE(actor, '') ILIKE $2 ESCAPE '\'
                       OR COALESCE(resource_id::text, '') ILIKE $2 ESCAPE '\')
               ), page AS (
                   SELECT id, action, resource_type, resource_id, actor, created_at, {ACTOR_AVATAR_SUBJECT}
                   FROM matching
                   WHERE ($6::timestamptz IS NULL OR (created_at, id) < ($6, $7::bigint))
                   ORDER BY created_at DESC, id DESC LIMIT $3 OFFSET $4
               )
               SELECT COALESCE(
                          (SELECT jsonb_agg(page ORDER BY created_at DESC, id DESC) FROM page),
                          '[]'::jsonb
                      ),
                      CASE WHEN $5::pg_snapshot IS NULL THEN (SELECT count(*) FROM matching) END,
                      CASE WHEN $5::pg_snapshot IS NULL THEN ARRAY(
                          SELECT DISTINCT action FROM audit_log ORDER BY action
                      ) END,
                      CASE WHEN $5::pg_snapshot IS NULL THEN pg_snapshot_send(pg_current_snapshot()) END,
                      pg_postmaster_start_time()"#
            ),
        )
        .bind(action)
        .bind(pattern.as_deref())
        .bind(i64::from(limit) + 1)
        .bind(i64::from(offset))
        .bind(cursor.as_ref().map(|value| &value.snapshot))
        .bind(cursor.as_ref().map(|value| value.before_time))
        .bind(cursor.as_ref().map(|value| value.before_id))
        .bind(cursor.as_ref().map(|value| value.epoch))
        .fetch_one(pool)
        .await?;
    if cursor.as_ref().is_some_and(|value| value.epoch != epoch) {
        return Ok(None);
    }
    let next_cursor = if items.0.len() > limit as usize {
        items.0.pop();
        let snapshot = cursor.map(|value| value.snapshot.0).or(snapshot);
        snapshot.zip(items.0.last()).map(|(snapshot, last)| {
            format!(
                "{}:{}:{}:{}",
                epoch.unix_timestamp_nanos().div_euclid(1_000),
                last.created_at.unix_timestamp_nanos().div_euclid(1_000),
                last.id,
                URL_SAFE_NO_PAD.encode(snapshot)
            )
        })
    } else {
        None
    };
    Ok(Some(AuditLogPage {
        items: items.0,
        total,
        limit,
        offset: i64::from(offset),
        actions,
        next_cursor,
    }))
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
    use super::*;

    #[test]
    fn audit_cursor_preserves_signed_microseconds() {
        let mut snapshot = 0u32.to_be_bytes().to_vec();
        snapshot.extend_from_slice(&1u64.to_be_bytes());
        snapshot.extend_from_slice(&1u64.to_be_bytes());
        let cursor = format!("123456:-1:42:{}", URL_SAFE_NO_PAD.encode(snapshot));
        let parsed: AuditCursor = cursor.parse().unwrap();
        assert_eq!(parsed.epoch.unix_timestamp_nanos(), 123_456_000);
        assert_eq!(parsed.before_time.unix_timestamp_nanos(), -1_000);
        assert_eq!(parsed.before_id, 42);
        assert!(parse_cursor_timestamp("9223372036854775807").is_err());
    }
}
