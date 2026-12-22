//! PostgreSQL execution history and its exact resource constraints.

use serde_json::Value;
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::project_access::{candidate_space_predicate, view_repository_predicate};

// Pipeline intent and PR source/merge SHA are recorded identities. A commit
// message is arbitrary text and cannot establish a Tracker association.
const PIPELINE_TASKS: &str = ",
    'tasks',COALESCE((
        SELECT jsonb_agg(jsonb_build_object(
            'task',jsonb_build_object('tracker_instance_id',tracker,'task_id',task_id),
            'task_key',task_key
        ) ORDER BY task_key NULLS LAST,tracker,task_id)
        FROM (
            SELECT tracker,task_id,max(task_key) AS task_key
            FROM (
                SELECT l.tracker_instance_id::text AS tracker,l.task_id::text AS task_id,
                       l.task_key_snapshot AS task_key
                FROM pull_task_links l JOIN pull_requests pr ON pr.id=l.pull_request_id
                WHERE l.repository_id=r.id AND pr.repository_id=r.id
                  AND l.registry_instance_id=c.registry_instance_id AND l.namespace_id=c.space_id
                  AND x.commit_sha IN (l.source_commit_sha,pr.merge_commit_sha)
                UNION ALL
                SELECT ti.intent#>>'{binding,trackerInstanceId}',ti.intent#>>'{binding,taskId}',NULL::text
                FROM task_pipeline_intents ti
                WHERE ti.pipeline_id=x.id AND ti.project_id=p.id
                  AND ti.intent->>'repositoryId'=r.id::text
            ) links
            GROUP BY tracker,task_id
        ) tasks
    ),'[]'::jsonb)";

pub struct ExecutionFilters<'a> {
    pub namespace_id: Option<Uuid>,
    pub repository_id: Option<Uuid>,
    pub configuration_id: Option<Uuid>,
    pub status: Option<&'a str>,
    pub git_ref: Option<&'a str>,
    pub since: Option<OffsetDateTime>,
    pub until: Option<OffsetDateTime>,
    pub environment_id: Option<Uuid>,
    pub approval_state: Option<&'a str>,
    pub registry: Uuid,
    pub search: &'a str,
    pub deployment: bool,
    pub latest: bool,
}

macro_rules! bind_filters {
    ($filters:expr, $sql:expr) => {
        $sql.bind($filters.namespace_id)
            .bind($filters.repository_id)
            .bind($filters.configuration_id)
            .bind($filters.status)
            .bind($filters.git_ref)
            .bind($filters.since)
            .bind($filters.until)
            .bind($filters.environment_id)
            .bind($filters.approval_state)
            .bind($filters.registry)
            .bind($filters.search)
    };
}

impl ExecutionFilters<'_> {
    fn projection(&self) -> (String, &'static str, String) {
        let (from, extra, deployment_filter) = if self.deployment {
            (
                format!(
                    "deployments x JOIN environments e ON e.id=x.environment_id JOIN projects p ON p.id=e.project_id JOIN LATERAL ({}) approval ON true",
                    crate::deployments::deployment_select("d.id=x.id", "")
                ),
                "'environment_id',e.id,'environment_name',e.name,'approval_state',approval.approval_state,'pipeline_id',x.pipeline_id",
                " AND ($8::uuid IS NULL OR e.id=$8) AND ($9::text IS NULL OR approval.approval_state=$9)",
            )
        } else {
            (
                if self.latest {
                    "projects p JOIN LATERAL (
                        SELECT l.* FROM pipelines l WHERE l.project_id=p.id
                        ORDER BY l.created_at DESC,l.id DESC LIMIT 1
                    ) x ON true".to_owned()
                } else {
                    "pipelines x JOIN projects p ON p.id=x.project_id".to_owned()
                },
                "'commit_sha',x.commit_sha,'pipeline_id',x.id,'started_at',x.started_at,'finished_at',x.finished_at,
                 'stages',ARRAY(SELECT s.name FROM stages s WHERE s.pipeline_id=x.id ORDER BY s.position LIMIT 5)",
                " AND $8::uuid IS NULL AND $9::text IS NULL",
            )
        };
        let filter = format!(
            " JOIN repository_catalog r ON r.id=p.repository_id
             JOIN git_groups g ON g.id=r.group_id JOIN forge_space_catalog c ON c.group_id=g.id
             WHERE c.registry_instance_id=$10 AND ($1::uuid IS NULL OR c.space_id=$1)
             AND ($2::uuid IS NULL OR r.id=$2) AND ($3::uuid IS NULL OR p.id=$3)
             AND ($4::text IS NULL OR x.status=$4) AND ($5::text IS NULL OR x.git_ref=$5)
             AND ($6::timestamptz IS NULL OR x.created_at >= $6) AND ($7::timestamptz IS NULL OR x.created_at <= $7)
             {deployment_filter} AND strpos(lower(g.slug||'/'||r.slug||' '||p.name||' '||x.git_ref),$11)>0",
        );
        (from, extra, filter)
    }

    pub async fn repository_candidates<'e>(
        &self,
        db: impl PgExecutor<'e>,
        (registries, spaces): (Option<&[Uuid]>, Option<&[Uuid]>),
        limit: i64,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let (from, _, filter) = self.projection();
        let space_filter = candidate_space_predicate("c", 12);
        let sql = format!("SELECT DISTINCT r.id FROM {from}{filter} AND {space_filter} LIMIT $14");
        bind_filters!(self, sqlx::query_scalar(&sql))
            .bind(registries)
            .bind(spaces)
            .bind(limit)
            .fetch_all(db)
            .await
    }

    pub async fn page(
        &self,
        snapshot: &mut PgConnection,
        groups: &[Uuid],
        (view_groups, view_repositories): (Option<&[Uuid]>, Option<&[Uuid]>),
        (limit, offset): (i64, i64),
    ) -> Result<(i64, Value), sqlx::Error> {
        let (from, extra, filter) = self.projection();
        let tasks = if !self.deployment && self.namespace_id.is_some() {
            PIPELINE_TASKS
        } else {
            ""
        };
        let filter = format!(
            "{filter} AND r.group_id=ANY($12::uuid[]) AND {}",
            view_repository_predicate(13, 14),
        );
        let sql = format!(
            "SELECT (SELECT count(*) FROM {from}{filter}),
             COALESCE((SELECT jsonb_agg(entry ORDER BY created_at DESC,id DESC) FROM (
                SELECT x.created_at,x.id,jsonb_build_object(
                    'namespace',jsonb_build_object('registry_instance_id',c.registry_instance_id,'namespace_id',c.space_id),
                    'id',x.id,'repository_id',r.id,'repository_name',g.slug||'/'||r.slug,
                    'configuration_id',p.id,'configuration_name',p.name,'status',x.status,
                    'git_ref',x.git_ref,'created_at',x.created_at,{extra}{tasks}) AS entry
                FROM {from}{filter} ORDER BY x.created_at DESC,x.id DESC LIMIT $15 OFFSET $16
             ) page),'[]'::jsonb)",
        );
        bind_filters!(self, sqlx::query_as(&sql))
            .bind(groups)
            .bind(view_groups)
            .bind(view_repositories)
            .bind(limit)
            .bind(offset)
            .fetch_one(snapshot)
            .await
    }

    pub async fn target_spaces<'e>(
        &self,
        db: impl PgExecutor<'e>,
    ) -> Result<Option<Vec<(Uuid, Uuid)>>, sqlx::Error> {
        if self.repository_id.is_none()
            && self.configuration_id.is_none()
            && self.environment_id.is_none()
        {
            return Ok(None);
        }
        sqlx::query_as(
                "SELECT c.registry_instance_id,c.space_id
                 FROM forge_space_catalog c JOIN (
                    SELECT group_id FROM repository_catalog WHERE id=$2
                    UNION
                    SELECT r.group_id FROM projects p JOIN repository_catalog r ON r.id=p.repository_id
                    WHERE p.id=$3
                    UNION
                    SELECT r.group_id FROM environments e JOIN projects p ON p.id=e.project_id
                    JOIN repository_catalog r ON r.id=p.repository_id WHERE e.id=$4
                 ) targets ON targets.group_id=c.group_id
                 WHERE c.registry_instance_id=$1",
            )
        .bind(self.registry)
        .bind(self.repository_id)
        .bind(self.configuration_id)
        .bind(self.environment_id)
        .fetch_all(db)
        .await
        .map(Some)
    }

    pub async fn target_mismatch(
        &self,
        snapshot: &mut PgConnection,
        group: Option<Uuid>,
        allowed_groups: &[Uuid],
    ) -> Result<Option<TargetMismatch>, sqlx::Error> {
        if let Some(id) = self.repository_id {
            let matches: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM repository_catalog WHERE id=$1 AND ($2::uuid IS NULL OR group_id=$2) AND group_id=ANY($3::uuid[]))",
            )
            .bind(id)
            .bind(group)
            .bind(allowed_groups)
            .fetch_one(&mut *snapshot)
            .await?;
            if !matches {
                return Ok(Some(TargetMismatch::Repository));
            }
        }
        if let Some(id) = self.configuration_id {
            let matches: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM projects p JOIN repository_catalog r ON r.id=p.repository_id WHERE p.id=$1 AND ($2::uuid IS NULL OR r.group_id=$2) AND ($3::uuid IS NULL OR r.id=$3) AND r.group_id=ANY($4::uuid[]))",
            )
            .bind(id)
            .bind(group)
            .bind(self.repository_id)
            .bind(allowed_groups)
            .fetch_one(&mut *snapshot)
            .await?;
            if !matches {
                return Ok(Some(TargetMismatch::Configuration));
            }
        }
        if let Some(id) = self.environment_id {
            let matches: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM environments e JOIN projects p ON p.id=e.project_id JOIN repository_catalog r ON r.id=p.repository_id WHERE e.id=$1 AND ($2::uuid IS NULL OR r.group_id=$2) AND ($3::uuid IS NULL OR r.id=$3) AND ($4::uuid IS NULL OR p.id=$4) AND r.group_id=ANY($5::uuid[]))",
            )
            .bind(id)
            .bind(group)
            .bind(self.repository_id)
            .bind(self.configuration_id)
            .bind(allowed_groups)
            .fetch_one(&mut *snapshot)
            .await?;
            if !matches {
                return Ok(Some(TargetMismatch::Environment));
            }
        }
        Ok(None)
    }
}

pub enum TargetMismatch {
    Repository,
    Configuration,
    Environment,
}
