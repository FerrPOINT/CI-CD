//! Git object reads honor the selected ref, including the repository's actual HEAD.
use super::*;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn git(bare: &Path, args: &[&str], input: Option<&str>) -> String {
    let mut child = Command::new("git")
        .arg("--git-dir")
        .arg(bare)
        .args([
            "-c",
            "user.name=Browse fixture",
            "-c",
            "user.email=browse@example.invalid",
        ])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

async fn read(
    app: &axum::Router,
    prefix: &str,
    operation: &str,
    selected: Option<&str>,
    status: StatusCode,
) -> serde_json::Value {
    let mut params = Vec::new();
    if operation == "blob" {
        params.push("path=data.txt".to_owned());
    }
    if let Some(selected) = selected {
        let key = if operation == "commits" {
            "branch"
        } else {
            "ref"
        };
        params.push(format!("{key}={selected}"));
    }
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("{prefix}/{operation}?{}", params.join("&")))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let actual = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{operation} ref={selected:?}: {}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap()
}

async fn representation(
    app: &axum::Router,
    prefix: &str,
    selected: Option<&str>,
    commit: &str,
    blob: &str,
    content: &str,
) {
    let commits = read(app, prefix, "commits", selected, StatusCode::OK).await;
    assert_eq!(commits["total"], 1);
    assert_eq!(commits["items"][0]["sha"], commit);
    let tree = read(app, prefix, "tree", selected, StatusCode::OK).await;
    assert_eq!(tree["total"], 1);
    assert_eq!(tree["items"][0]["path"], "data.txt");
    assert_eq!(tree["items"][0]["sha"], blob);
    let file = read(app, prefix, "blob", selected, StatusCode::OK).await;
    assert_eq!(file["content"], content);
}

#[tokio::test]
async fn selected_ref_and_actual_head_are_never_replaced_by_other_branches() {
    let pool = test_pool().await;
    let files = tempfile::tempdir().unwrap();
    let config = cicd::git_host::GitConfig {
        root: files.path().into(),
        internal_token: None,
    };
    let name = format!("browse-{}", Uuid::new_v4().simple());
    cicd::git_host::create_repository_core(&pool, &config, &name, None)
        .await
        .unwrap();
    let bare = files.path().join(format!("{name}.git"));
    assert_eq!(
        git(&bare, &["symbolic-ref", "HEAD"], None),
        "refs/heads/main"
    );
    let app = authenticated_app_with_git(pool.clone(), config).await;
    let prefix = format!("/api/v1/repos/{name}");
    let mut objects = Vec::new();
    for branch in ["main", "master", "detached"] {
        let content = format!("{branch} contents\n");
        let blob = git(&bare, &["hash-object", "-w", "--stdin"], Some(&content));
        let tree = git(
            &bare,
            &["mktree"],
            Some(&format!("100644 blob {blob}\tdata.txt\n")),
        );
        let commit = git(&bare, &["commit-tree", &tree, "-m", branch], None);
        if branch != "detached" {
            git(
                &bare,
                &["update-ref", &format!("refs/heads/{branch}"), &commit],
                None,
            );
        }
        objects.push((branch, commit, blob, content));
    }
    for (branch, commit, blob, content) in &objects {
        if *branch == "detached" {
            git(&bare, &["update-ref", "--no-deref", "HEAD", commit], None);
        } else {
            git(
                &bare,
                &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
                None,
            );
        }
        representation(&app, &prefix, None, commit, blob, content).await;
        representation(&app, &prefix, Some("HEAD"), commit, blob, content).await;
    }
    // Both named branches remain populated while HEAD points at a nonexistent branch.
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/unborn"], None);
    for selected in [None, Some("HEAD")] {
        read(&app, &prefix, "commits", selected, StatusCode::BAD_REQUEST).await;
        read(&app, &prefix, "tree", selected, StatusCode::NOT_FOUND).await;
        read(&app, &prefix, "blob", selected, StatusCode::NOT_FOUND).await;
    }
    for (branch, commit, blob, content) in &objects[..2] {
        representation(&app, &prefix, Some(branch), commit, blob, content).await;
    }
    assert_eq!(
        git(&bare, &["symbolic-ref", "HEAD"], None),
        "refs/heads/unborn"
    );
    pool.close().await;
}
