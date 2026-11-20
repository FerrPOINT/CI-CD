use std::process::Command;

fn start_server(roles: Option<&str>) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cicd-server"));
    command.env_clear();
    if let Some(roles) = roles {
        command.env("CICD_ROLES", roles);
    }
    command.output().expect("start cicd-server")
}

#[test]
fn invalid_role_selection_stops_before_database_or_worker_startup() {
    for value in ["queen", "api,queen", ", ,", "api,runer"] {
        let output = start_server(Some(value));
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("CICD_ROLES"), "{value:?}: {error}");
        assert!(!error.contains("CICD_DATABASE_URL"), "{value:?}: {error}");
    }
}

#[test]
fn known_and_default_roles_continue_to_required_database_validation() {
    for roles in [
        None,
        Some(""),
        Some("  "),
        Some("api"),
        Some("worker"),
        Some("runner"),
        Some("api, worker,runner"),
        Some("worker, WORKER,runner"),
    ] {
        let output = start_server(roles);
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("CICD_DATABASE_URL"), "{roles:?}: {error}");
        assert!(!error.contains("CICD_ROLES"), "{roles:?}: {error}");
    }
}

#[cfg(unix)]
#[test]
fn non_unicode_role_selection_is_rejected_before_database_validation() {
    use std::os::unix::ffi::OsStrExt;

    let output = Command::new(env!("CARGO_BIN_EXE_cicd-server"))
        .env_clear()
        .env("CICD_ROLES", std::ffi::OsStr::from_bytes(b"api,\xff"))
        .output()
        .expect("start cicd-server");
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("CICD_ROLES"), "{error}");
    assert!(!error.contains("CICD_DATABASE_URL"), "{error}");
}
