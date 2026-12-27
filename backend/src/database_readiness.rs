//! Database readiness and comparison with the configured SQLx migration history.

use serde::Serialize;
use sqlx::PgPool;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

const READINESS_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct Readiness {
    pub(crate) status: String,
    pub(crate) service: String,
    pub(crate) database: String,
    pub(crate) migrations: MigrationReadiness,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct MigrationReadiness {
    pub(crate) status: String,
    pub(crate) latest_applied_version: Option<i64>,
    pub(crate) latest_required_version: i64,
    pub(crate) pending_versions: Vec<i64>,
    pub(crate) checksum_mismatches: Vec<i64>,
    pub(crate) unknown_applied_versions: Vec<i64>,
    pub(crate) error: Option<String>,
}

#[derive(Debug)]
struct ExpectedMigration {
    version: i64,
    checksum: Vec<u8>,
}

pub(crate) async fn check(db: Option<&PgPool>) -> Readiness {
    let expected = match expected_migrations().await {
        Ok(expected) => expected,
        Err(_) => {
            return report("unknown", migration_error(&[], "migration source failed"));
        }
    };
    let Some(db) = db else {
        return report(
            "unavailable",
            migration_error(&expected, "database pool is not configured"),
        );
    };
    let probe = tokio::time::timeout(
        READINESS_TIMEOUT,
        sqlx::query_scalar::<_, i64>("SELECT 1::BIGINT").fetch_one(db),
    )
    .await;
    let probe_error = match probe {
        Ok(Ok(_)) => None,
        Ok(Err(_)) => Some("database query failed"),
        Err(_) => Some("database query timed out"),
    };
    if let Some(error) = probe_error {
        return report("unavailable", migration_error(&expected, error));
    }

    let migrations =
        match tokio::time::timeout(READINESS_TIMEOUT, migration_readiness(db, &expected)).await {
            Ok(readiness) => readiness,
            Err(_) => migration_error(&expected, "migration check timed out"),
        };
    report("ok", migrations)
}

fn report(database: &str, migrations: MigrationReadiness) -> Readiness {
    let status = if database == "ok" && migrations.status == "ok" {
        "ready"
    } else {
        "not_ready"
    };
    Readiness {
        status: status.into(),
        service: "cicd".into(),
        database: database.into(),
        migrations,
    }
}

async fn expected_migrations() -> Result<Vec<ExpectedMigration>, sqlx::migrate::MigrateError> {
    Ok(crate::migrations()
        .await?
        .iter()
        .filter(|migration| migration.migration_type.is_up_migration())
        .map(|migration| ExpectedMigration {
            version: migration.version,
            checksum: migration.checksum.to_vec(),
        })
        .collect())
}

async fn migration_readiness(db: &PgPool, expected: &[ExpectedMigration]) -> MigrationReadiness {
    let applied: Vec<(i64, Vec<u8>)> = match sqlx::query_as(
        "SELECT version, checksum FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return migration_error(expected, "migration history query failed"),
    };

    compare_history(expected, applied)
}

fn compare_history(
    expected: &[ExpectedMigration],
    applied: Vec<(i64, Vec<u8>)>,
) -> MigrationReadiness {
    let latest_applied_version = applied.iter().map(|(version, _)| *version).max();
    let applied_by_version: HashMap<i64, Vec<u8>> = applied.into_iter().collect();
    let expected_versions: HashSet<i64> =
        expected.iter().map(|migration| migration.version).collect();
    let pending_versions = expected
        .iter()
        .filter(|migration| !applied_by_version.contains_key(&migration.version))
        .map(|migration| migration.version)
        .collect::<Vec<_>>();
    let checksum_mismatches = expected
        .iter()
        .filter_map(|migration| {
            applied_by_version
                .get(&migration.version)
                .filter(|checksum| checksum.as_slice() != migration.checksum.as_slice())
                .map(|_| migration.version)
        })
        .collect::<Vec<_>>();
    let mut unknown_applied_versions = applied_by_version
        .keys()
        .copied()
        .filter(|version| !expected_versions.contains(version))
        .collect::<Vec<_>>();
    unknown_applied_versions.sort_unstable();

    let status = if checksum_mismatches.is_empty()
        && pending_versions.is_empty()
        && unknown_applied_versions.is_empty()
    {
        "ok"
    } else if !checksum_mismatches.is_empty() || !unknown_applied_versions.is_empty() {
        "mismatch"
    } else {
        "pending"
    };

    MigrationReadiness {
        status: status.to_string(),
        latest_applied_version,
        latest_required_version: latest_required_version(expected),
        pending_versions,
        checksum_mismatches,
        unknown_applied_versions,
        error: None,
    }
}

fn migration_error(expected: &[ExpectedMigration], error: &str) -> MigrationReadiness {
    MigrationReadiness {
        status: "unknown".into(),
        latest_applied_version: None,
        latest_required_version: latest_required_version(expected),
        pending_versions: Vec::new(),
        checksum_mismatches: Vec::new(),
        unknown_applied_versions: Vec::new(),
        error: Some(error.to_string()),
    }
}

fn latest_required_version(expected: &[ExpectedMigration]) -> i64 {
    expected
        .iter()
        .map(|migration| migration.version)
        .max()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_distinguishes_up_to_date_pending_and_divergent_history() {
        let expected = [
            ExpectedMigration {
                version: 1,
                checksum: vec![1],
            },
            ExpectedMigration {
                version: 2,
                checksum: vec![2],
            },
        ];
        let healthy = report(
            "ok",
            compare_history(&expected, vec![(1, vec![1]), (2, vec![2])]),
        );
        assert_eq!(healthy.status, "ready");
        assert_eq!(healthy.migrations.latest_applied_version, Some(2));
        assert_eq!(healthy.migrations.latest_required_version, 2);

        let pending = report("ok", compare_history(&expected, vec![(1, vec![1])]));
        assert_eq!(pending.status, "not_ready");
        assert_eq!(pending.migrations.status, "pending");
        assert_eq!(pending.migrations.pending_versions, [2]);

        let different = report(
            "ok",
            compare_history(&expected, vec![(1, vec![3]), (4, vec![4])]),
        );
        assert_eq!(different.status, "not_ready");
        assert_eq!(different.migrations.status, "mismatch");
        assert_eq!(different.migrations.checksum_mismatches, [1]);
        assert_eq!(different.migrations.unknown_applied_versions, [4]);
        assert_eq!(different.migrations.pending_versions, [2]);
    }
}
