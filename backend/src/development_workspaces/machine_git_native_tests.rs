use super::*;
use axum::{Router, extract::State, http::StatusCode, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicUsize, Ordering},
};
use tokio::process::Command;

async fn git(root: &Path, arguments: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(root)
        .args(arguments)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .unwrap()
}
async fn checked_git(root: &Path, arguments: &[&str]) -> String {
    let output = git(root, arguments).await;
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
struct Callback {
    mode: AtomicU8,
    calls: AtomicUsize,
}
async fn callback(
    State(state): State<Arc<Callback>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> StatusCode {
    assert_eq!(headers["x-internal-token"], "fixture-internal");
    assert_eq!(
        body,
        serde_json::json!({"developer_workspace":"synthetic-server-ciphertext"})
    );
    let call = state.calls.fetch_add(1, Ordering::SeqCst);
    let allowed = match state.mode.load(Ordering::SeqCst) {
        0 => false,
        1 => call == 0,
        _ => true,
    };
    if allowed {
        StatusCode::OK
    } else {
        StatusCode::FORBIDDEN
    }
}

#[tokio::test]
async fn native_workspace_hooks_recheck_assignment_and_preserve_candidate_cas() {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("remote.git");
    let checkout = root.path().join("checkout");
    checked_git(
        root.path(),
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap(),
        ],
    )
    .await;
    checked_git(
        root.path(),
        &["init", "--initial-branch=main", checkout.to_str().unwrap()],
    )
    .await;
    checked_git(&checkout, &["config", "user.name", "Fixture"]).await;
    checked_git(&checkout, &["config", "user.email", "fixture@example.test"]).await;
    fs::write(checkout.join("file"), "initial").unwrap();
    checked_git(&checkout, &["add", "file"]).await;
    checked_git(&checkout, &["commit", "-m", "initial"]).await;
    let base = checked_git(&checkout, &["rev-parse", "HEAD"]).await;
    checked_git(
        &checkout,
        &["push", remote.to_str().unwrap(), "HEAD:refs/heads/main"],
    )
    .await;
    fs::write(checkout.join("file"), "candidate").unwrap();
    checked_git(&checkout, &["commit", "-am", "candidate"]).await;
    let candidate = checked_git(&checkout, &["rev-parse", "HEAD"]).await;

    let state = Arc::new(Callback {
        mode: AtomicU8::new(0),
        calls: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route(
            "/api/v1/internal/development-workspace-git-check",
            post(callback),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let reference = format!("refs/heads/sdlc/{}", Uuid::new_v4());
    let mut authorization = tests::authorization(
        serde_json::json!({"candidate_ref":reference}),
        GitDeadline::native(std::time::Instant::now() + std::time::Duration::from_secs(60))
            .unwrap(),
    );
    authorization.prepared_commit = Some(base.clone());

    for mode in [0, 1, 2] {
        let directory = root.path().join(format!("private hooks '{mode}"));
        fs::create_dir(&directory).unwrap();
        write(
            &directory.join("pre-receive"),
            b"#!/bin/sh\ncat >/dev/null\nexit 0\n",
            true,
        )
        .unwrap();
        install(&directory, &authorization, "fixture-internal", port).unwrap();
        checked_git(
            root.path(),
            &[
                "--git-dir",
                remote.to_str().unwrap(),
                "config",
                "core.hooksPath",
                directory.to_str().unwrap(),
            ],
        )
        .await;
        state.mode.store(mode, Ordering::SeqCst);
        state.calls.store(0, Ordering::SeqCst);
        let update = format!("HEAD:{reference}");
        let output = git(&checkout, &["push", remote.to_str().unwrap(), &update]).await;
        if mode == 2 {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(state.calls.load(Ordering::SeqCst), 2);
            assert_eq!(
                checked_git(
                    root.path(),
                    &[
                        "--git-dir",
                        remote.to_str().unwrap(),
                        "rev-parse",
                        &reference
                    ]
                )
                .await,
                candidate
            );
        } else {
            assert!(
                !output.status.success(),
                "mode={mode}, calls={}, stderr={}",
                state.calls.load(Ordering::SeqCst),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !git(
                    root.path(),
                    &[
                        "--git-dir",
                        remote.to_str().unwrap(),
                        "show-ref",
                        "--verify",
                        &reference
                    ]
                )
                .await
                .status
                .success()
            );
        }
    }
    assert!(
        !git(
            &checkout,
            &["push", remote.to_str().unwrap(), "HEAD:refs/heads/main"]
        )
        .await
        .status
        .success()
    );
    let backwards = format!("{base}:{reference}");
    assert!(
        !git(
            &checkout,
            &["push", "--force", remote.to_str().unwrap(), &backwards]
        )
        .await
        .status
        .success()
    );
    assert_eq!(
        checked_git(
            root.path(),
            &[
                "--git-dir",
                remote.to_str().unwrap(),
                "rev-parse",
                &reference
            ]
        )
        .await,
        candidate
    );
    assert_eq!(
        checked_git(
            root.path(),
            &[
                "--git-dir",
                remote.to_str().unwrap(),
                "rev-parse",
                "refs/heads/main"
            ]
        )
        .await,
        base
    );
    server.abort();
    let _ = server.await;
}
