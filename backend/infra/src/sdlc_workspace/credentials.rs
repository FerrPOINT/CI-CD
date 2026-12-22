use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, sqlx::FromRow, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenewalReadback {
    pub pipeline_id: Uuid,
    pub renewal_key: String,
    pub request_hash: String,
    pub generation: i64,
    pub predecessor_fingerprint: String,
    pub fingerprint: String,
    pub context_hash: String,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
    /// A historical ACK is not permission to republish a superseded credential.
    pub current: bool,
}

/// Caller holds this lock through its transaction. Renewal locks the same row FOR UPDATE.
pub async fn latest_successor(
    conn: &mut PgConnection,
    pipeline: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query("SELECT pipeline_id FROM task_pipeline_intents WHERE pipeline_id=$1 FOR SHARE")
        .bind(pipeline)
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query_scalar(
        "SELECT credential FROM task_credential_successors WHERE pipeline_id=$1 ORDER BY generation DESC LIMIT 1",
    )
    .bind(pipeline)
    .fetch_optional(conn)
    .await
}

pub async fn find_renewal(
    conn: &mut PgConnection,
    pipeline: Uuid,
    key: &str,
) -> Result<Option<RenewalReadback>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.pipeline_id,s.renewal_key,s.generation,s.request_hash,s.predecessor_fingerprint,
            s.credential->>'fingerprint' AS fingerprint,s.credential->>'context_hash' AS context_hash,
            s.recorded_at, NOT EXISTS(
                SELECT 1 FROM task_credential_successors n
                WHERE n.pipeline_id=s.pipeline_id AND n.generation>s.generation
            ) AS current
         FROM task_credential_successors s WHERE s.pipeline_id=$1 AND s.renewal_key=$2",
    )
    .bind(pipeline)
    .bind(key)
    .fetch_optional(conn)
    .await
}

pub async fn successor_used(
    conn: &mut PgConnection,
    pipeline: Uuid,
    fingerprint: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM task_credential_successors WHERE pipeline_id=$1 AND credential->>'fingerprint'=$2)",
    )
    .bind(pipeline)
    .bind(fingerprint)
    .fetch_one(conn)
    .await
}

pub async fn insert_successor(
    conn: &mut PgConnection,
    pipeline: Uuid,
    key: &str,
    request_hash: &str,
    predecessor: &str,
    credential: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO task_credential_successors(pipeline_id,generation,renewal_key,request_hash,predecessor_fingerprint,credential)
         SELECT $1,coalesce(max(generation),0)+1,$2,$3,$4,$5 FROM task_credential_successors WHERE pipeline_id=$1",
    )
    .bind(pipeline)
    .bind(key)
    .bind(request_hash)
    .bind(predecessor)
    .bind(credential)
    .execute(conn)
    .await?;
    Ok(())
}
