use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const PLAN_SOURCE: &str = "architecture_scan";
pub const REPORT_NAME: &str = "architecture-snapshot.json";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, utoipa::ToSchema)]
pub struct ScanInput {
    pub repository_id: Uuid,
    pub commit: String,
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum ReportError {
    #[error("select at least one repository")]
    EmptySelection,
    #[error("a repository occurs more than once in the selection")]
    DuplicateRepository,
    #[error("the selected revision is not a full Git commit ID")]
    InvalidCommit,
    #[error("the scanner report does not match the current format")]
    InvalidReport,
    #[error("the scanner reports do not match the selected repositories and commits")]
    InputMismatch,
}

pub fn normalize_inputs(mut inputs: Vec<ScanInput>) -> Result<Vec<ScanInput>, ReportError> {
    if inputs.is_empty() {
        return Err(ReportError::EmptySelection);
    }
    if inputs.iter().any(|entry| {
        !matches!(entry.commit.len(), 40 | 64)
            || !entry
                .commit
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        return Err(ReportError::InvalidCommit);
    }
    inputs.sort_unstable_by_key(|entry| entry.repository_id);
    if inputs
        .windows(2)
        .any(|pair| pair[0].repository_id == pair[1].repository_id)
    {
        return Err(ReportError::DuplicateRepository);
    }
    Ok(inputs)
}

#[derive(Deserialize)]
struct Header {
    schema_version: u32,
    scanner_version: String,
    input: ScanInput,
}

#[derive(Debug)]
pub struct SnapshotContents {
    sha256: String,
    reports: Vec<Value>,
}

impl SnapshotContents {
    pub fn from_artifacts(
        inputs: &[ScanInput],
        artifacts: &[Vec<u8>],
    ) -> Result<Self, ReportError> {
        let expected = inputs
            .iter()
            .map(|input| (input.repository_id, input.commit.as_str()))
            .collect::<BTreeMap<_, _>>();
        if expected.is_empty() || expected.len() != inputs.len() || inputs.len() != artifacts.len()
        {
            return Err(ReportError::InputMismatch);
        }
        let mut reports = BTreeMap::new();
        for bytes in artifacts {
            let report: Value =
                serde_json::from_slice(bytes).map_err(|_| ReportError::InvalidReport)?;
            let header = Header::deserialize(&report).map_err(|_| ReportError::InvalidReport)?;
            if header.schema_version != 1
                || header.scanner_version.is_empty()
                || !report.get("files").is_some_and(Value::is_array)
                || !report.get("rust_edges").is_some_and(Value::is_array)
                || !["rust", "typescript", "rust_rules", "react_rules"]
                    .iter()
                    .all(|key| report.get(*key).is_some_and(Value::is_object))
            {
                return Err(ReportError::InvalidReport);
            }
            if expected.get(&header.input.repository_id).copied()
                != Some(header.input.commit.as_str())
                || reports
                    .insert(header.input.repository_id, (Sha256::digest(bytes), report))
                    .is_some()
            {
                return Err(ReportError::InputMismatch);
            }
        }
        let mut digest = Sha256::new();
        digest.update(b"forge-architecture-snapshot-v1\0");
        let reports = reports
            .into_iter()
            .map(|(repository, (hash, report))| {
                digest.update(repository.as_bytes());
                digest.update(hash);
                report
            })
            .collect();
        Ok(Self {
            sha256: format!("{:x}", digest.finalize()),
            reports,
        })
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn reports(&self) -> &[Value] {
        &self.reports
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(id: u128, hex: &str) -> ScanInput {
        ScanInput {
            repository_id: Uuid::from_u128(id),
            commit: hex.repeat(40),
        }
    }

    fn report(input: &ScanInput) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema_version": 1, "scanner_version": "0.1.0", "input": input,
            "files": [], "rust_edges": [], "rust": {}, "typescript": {},
            "rust_rules": {}, "react_rules": {}
        }))
        .unwrap()
    }

    #[test]
    fn binds_reports_to_every_input_and_keeps_the_same_digest_in_any_order() {
        let first = input(1, "a");
        let second = input(2, "b");
        let inputs = normalize_inputs(vec![second.clone(), first.clone()]).unwrap();
        let a =
            SnapshotContents::from_artifacts(&inputs, &[report(&second), report(&first)]).unwrap();
        let b =
            SnapshotContents::from_artifacts(&inputs, &[report(&first), report(&second)]).unwrap();
        assert_eq!(a.sha256(), b.sha256());
        assert_eq!(a.reports(), b.reports());
        assert_eq!(
            SnapshotContents::from_artifacts(&inputs, &[report(&first), report(&input(2, "c"))])
                .unwrap_err(),
            ReportError::InputMismatch
        );
        assert_eq!(
            SnapshotContents::from_artifacts(&inputs, &[report(&first), report(&first)])
                .unwrap_err(),
            ReportError::InputMismatch
        );
        assert_eq!(
            SnapshotContents::from_artifacts(&inputs, &[report(&first)]).unwrap_err(),
            ReportError::InputMismatch
        );
    }

    #[test]
    fn rejects_abbreviated_revisions_and_an_unsupported_artifact() {
        let mut entry = input(1, "a");
        entry.commit.truncate(8);
        assert_eq!(
            normalize_inputs(vec![entry]),
            Err(ReportError::InvalidCommit)
        );
        assert_eq!(
            SnapshotContents::from_artifacts(&[input(1, "a")], &[b"{}".to_vec()]).unwrap_err(),
            ReportError::InvalidReport
        );
    }
}
