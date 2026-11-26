//! PostgreSQL operations for default project agent enrollment.

use sqlx::PgConnection;
use uuid::Uuid;

pub async fn read_actor(
    connection: &mut PgConnection,
    actor: Uuid,
    project: Uuid,
) -> Result<Option<(bool, String, String)>, sqlx::Error> {
    sqlx::query_as("SELECT u.enabled,u.role,coalesce((SELECT m.role FROM project_memberships m WHERE m.project_id=$2 AND m.user_id=u.id FOR SHARE),'') FROM users u WHERE u.id=$1 FOR SHARE OF u").bind(actor).bind(project).fetch_optional(connection).await
}

pub async fn lock_binding(
    connection: &mut PgConnection,
    project: Uuid,
    repository: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT p.id FROM projects p JOIN repository_catalog r ON r.id=p.repository_id JOIN forge_space_catalog c ON c.group_id=r.group_id WHERE p.id=$1 AND r.id=$2 AND r.ready AND c.state='active' FOR UPDATE OF p FOR SHARE OF r,c").bind(project).bind(repository).fetch_optional(connection).await
}

pub async fn lock_agent(
    connection: &mut PgConnection,
    subject: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM users WHERE central_sub=$1 AND role='service_account' AND enabled FOR SHARE").bind(subject.to_string()).fetch_optional(connection).await
}

pub async fn upsert_default_agent(
    connection: &mut PgConnection,
    project: Uuid,
    user: Uuid,
    role: &str,
) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query("INSERT INTO project_memberships(project_id,user_id,role) VALUES($1,$2,$3) ON CONFLICT(project_id,user_id) DO UPDATE SET role=EXCLUDED.role,updated_at=now() WHERE project_memberships.role='viewer' AND EXCLUDED.role='developer'").bind(project).bind(user).bind(role).execute(connection).await?;
    Ok(changed.rows_affected() != 0)
}
