//! Verify persisted execution plans before they reach a runner or publication.
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) fn matches_snapshot(
    plan: &Value,
    source: &str,
    commit: &str,
    raw_config: &str,
    plan_sha256: &str,
    config_sha256: &str,
) -> bool {
    plan["format"] == "v1-dag"
        && plan["version"] == 1
        && plan["config_source"] == source
        && plan["resolved_commit_sha"] == commit
        && serde_json::to_vec(plan)
            .is_ok_and(|bytes| format!("{:x}", Sha256::digest(bytes)) == plan_sha256)
        && format!("{:x}", Sha256::digest(raw_config.as_bytes())) == config_sha256
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_current_format_source_commit_and_both_hashes() {
        let raw = "version: 1";
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let plan = json!({
            "format": "v1-dag",
            "version": 1,
            "config_source": "repository",
            "resolved_commit_sha": commit,
            "jobs": [],
        });
        let hash_plan =
            |value: &Value| format!("{:x}", Sha256::digest(serde_json::to_vec(value).unwrap()));
        let config_hash = format!("{:x}", Sha256::digest(raw.as_bytes()));
        let plan_hash = hash_plan(&plan);
        let matches = |value, config| {
            matches_snapshot(
                value,
                "repository",
                commit,
                config,
                &plan_hash,
                &config_hash,
            )
        };
        assert!(matches(&plan, raw));
        assert!(!matches(&plan, "version: 2"));
        let mut changed = plan.clone();
        changed["jobs"] = json!([{"key":"changed"}]);
        assert!(!matches(&changed, raw));

        for (field, value) in [
            ("format", json!("legacy")),
            ("version", json!(2)),
            ("config_source", json!("development_workspace")),
            ("resolved_commit_sha", json!("different-commit")),
        ] {
            let mut changed = plan.clone();
            changed[field] = value;
            assert!(!matches_snapshot(
                &changed,
                "repository",
                commit,
                raw,
                &hash_plan(&changed),
                &config_hash,
            ));
        }
    }
}
