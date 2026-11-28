use sqlx::PgPool;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub async fn run_git(args: &[&str], path_arg: Option<&Path>) {
    let mut command = tokio::process::Command::new("git");
    command.args(args);
    if let Some(path) = path_arg {
        command.arg(path);
    }
    let output = command.output().await.expect("run git command");
    assert!(
        output.status.success(),
        "git {:?} failed: {}{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub async fn commit_pipeline_recipe(worktree: &Path, recipe: &str) {
    tokio::fs::write(worktree.join(".forge-ci.yml"), recipe)
        .await
        .expect("write pipeline fixture recipe");
    let worktree = worktree.to_str().unwrap();
    run_git(&["-C", worktree, "add", ".forge-ci.yml"], None).await;
    run_git(
        &[
            "-C",
            worktree,
            "-c",
            "user.name=Forge CI",
            "-c",
            "user.email=ci@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "fixture recipe",
        ],
        None,
    )
    .await;
}

pub async fn project(pool: &PgPool, root: &Path, recipe: &str) -> (Uuid, PathBuf, PathBuf) {
    let repository_id = Uuid::new_v4();
    let name = format!("it_recipe_{}", repository_id.simple());
    let worktree = root.join(format!("{name}-worktree"));
    let bare_repo = root.join(format!("{name}.git"));
    run_git(
        &["init", "--quiet", "--initial-branch=main"],
        Some(&worktree),
    )
    .await;
    commit_pipeline_recipe(&worktree, recipe).await;
    run_git(
        &["clone", "--bare", "--quiet", worktree.to_str().unwrap()],
        Some(&bare_repo),
    )
    .await;
    sqlx::query("INSERT INTO repositories (id, name) VALUES ($1, $2)")
        .bind(repository_id)
        .bind(&name)
        .execute(pool)
        .await
        .expect("register bare fixture repository");
    let project_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, name, repository_url, repository_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(project_id)
    .bind(format!("it-recipe-{project_id}"))
    .bind(format!("http://127.0.0.1/git/{name}.git"))
    .bind(repository_id)
    .execute(pool)
    .await
    .expect("insert project");
    (project_id, worktree, bare_repo)
}
