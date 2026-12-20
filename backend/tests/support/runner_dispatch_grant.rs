use sqlx::PgPool;
use uuid::Uuid;

pub(crate) async fn grant(
    pool: &PgPool,
    runner: Uuid,
    project: Uuid,
    commands: bool,
    repositories: &[&str],
    environments: &[Uuid],
) {
    sqlx::query(
        "INSERT INTO external_runner_dispatch_grants
           (runner_id, project_id, allow_commands, publish_repositories, helm_environments)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(runner)
    .bind(project)
    .bind(commands)
    .bind(repositories)
    .bind(environments)
    .execute(pool)
    .await
    .expect("insert dispatch grant");
}
