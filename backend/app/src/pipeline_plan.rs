//! Pipeline layout and plan passed from recipe planning to persistence.

#[derive(Debug)]
pub struct PipelinePlanSnapshot {
    pub config_source: &'static str,
    pub parser_version: &'static str,
    pub git_ref: String,
    pub resolved_commit_sha: Option<String>,
    pub config_sha256: String,
    pub plan_sha256: String,
    pub raw_config: String,
    pub plan: serde_json::Value,
}

#[derive(Clone, Debug, Default)]
pub struct CiStage {
    pub name: String,
    pub jobs: Vec<CiJob>,
}
#[derive(Clone, Debug)]
pub struct CiJob {
    pub name: String,
    pub image: String,
    pub command: String,
    pub required_tags: Vec<String>,
    pub required_secrets: Vec<String>,
    pub artifact_paths: Vec<String>,
    pub timeout_seconds: Option<i32>,
    pub allow_failure: bool,
    pub manual: bool,
}
