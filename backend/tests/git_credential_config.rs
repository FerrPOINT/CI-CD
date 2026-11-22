use cicd::config::RuntimeConfig;

#[test]
fn removed_shared_git_secret_is_rejected_without_exposing_its_value() {
    for value in ["", "fixture-obsolete-shared-secret"] {
        for auth in [None, Some("fixture-local-auth-secret")] {
            let error = RuntimeConfig::from_env_source(
                |name| match name {
                    "CICD_GIT_TOKEN" => Some(value.into()),
                    "CICD_AUTH_SECRET" => auth.map(str::to_owned),
                    _ => None,
                },
                false,
            )
            .unwrap_err();
            assert_eq!(error.variable, "CICD_GIT_TOKEN");
            assert!(error.to_string().contains("JWT/PAT"));
            assert!(!error.to_string().contains("fixture-"));
        }
    }
}

#[test]
fn current_git_configuration_keeps_internal_callback_secret_separate() {
    let config = RuntimeConfig::from_env_source(
        |name| match name {
            "CICD_AUTH_SECRET" => Some("fixture-local-auth-secret".into()),
            "CICD_GIT_INTERNAL_TOKEN" => Some("fixture-internal-callback-secret".into()),
            _ => None,
        },
        false,
    )
    .unwrap();
    assert_eq!(
        config.auth.secret.as_deref(),
        Some("fixture-local-auth-secret")
    );
    assert_eq!(
        config.git.internal_token.as_deref(),
        Some("fixture-internal-callback-secret")
    );
    assert!(!format!("{config:?}").contains("fixture-"));
    assert!(RuntimeConfig::from_env_source(|_| None, false).is_ok());
}
