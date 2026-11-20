-- Keep the original planning facts as audit evidence. Queue admission uses
-- only a current execution plan. Do this cutover with Forge writers stopped.
LOCK TABLE pipelines, stages, jobs, execution_attempts, job_queue, job_leases,
    deployments, pipeline_plans IN SHARE ROW EXCLUSIVE MODE;

CREATE TEMP TABLE retired_pipeline_ids ON COMMIT DROP AS
SELECT p.id
FROM pipelines p
LEFT JOIN pipeline_plans plan ON plan.pipeline_id = p.id
    AND plan.config_source IN ('repository','deployment','development_workspace')
    AND plan.parser_version = 'forge-dsl/1.0.0'
    AND plan.plan->>'format' = 'v1-dag'
    AND plan.plan->'version' = '1'::jsonb
WHERE plan.pipeline_id IS NULL;

ALTER TABLE retired_pipeline_ids ADD PRIMARY KEY (id);

DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM retired_pipeline_ids old JOIN pipelines p ON p.id=old.id
        WHERE p.status='running' OR (p.status='queued' AND p.started_at IS NOT NULL)
        UNION ALL
        SELECT 1 FROM retired_pipeline_ids old
        JOIN pipelines p ON p.id=old.id JOIN job_queue q ON q.pipeline_id=old.id
        WHERE q.state='leased' OR (p.status='queued' AND q.leased_at IS NOT NULL)
        UNION ALL
        SELECT 1 FROM retired_pipeline_ids old JOIN deployments d ON d.pipeline_id=old.id
        WHERE d.runtime_phase IN ('prepared','running','held')
        UNION ALL
        SELECT 1
        FROM retired_pipeline_ids old
        JOIN pipelines p ON p.id=old.id
        JOIN stages s ON s.pipeline_id=old.id
        JOIN jobs j ON j.stage_id=s.id
        WHERE s.status='running' OR j.status='running'
            OR (p.status='queued' AND (j.started_at IS NOT NULL OR j.status NOT IN ('queued','canceled')))
            OR EXISTS (
                SELECT 1 FROM execution_attempts a WHERE a.job_id=j.id
                AND (a.status='running' OR (a.status='queued' AND a.started_at IS NOT NULL)
                    OR (p.status='queued' AND (a.started_at IS NOT NULL OR a.exit_code IS NOT NULL
                        OR a.status NOT IN ('queued','canceled'))))
            )
            OR EXISTS (
                SELECT 1 FROM job_leases l WHERE l.job_id=j.id
                AND (l.lease_status='active' OR p.status='queued')
            )
    ) THEN
        RAISE EXCEPTION 'pipeline_plan_cutover_requires_execution_reconciliation';
    END IF;
END $$;

ALTER TABLE audit_log ADD COLUMN evidence jsonb
    CHECK (evidence IS NULL OR jsonb_typeof(evidence)='object');

INSERT INTO audit_log (action, resource_type, resource_id, evidence)
SELECT 'pipeline.plan_retired', 'pipeline', p.id,
    jsonb_build_object('original_status', p.status, 'planning_snapshot', to_jsonb(plan.*))
FROM retired_pipeline_ids old
JOIN pipelines p ON p.id=old.id
LEFT JOIN pipeline_plans plan ON plan.pipeline_id=old.id
WHERE plan.pipeline_id IS NOT NULL OR p.status='queued';

UPDATE job_queue q
SET state='canceled', completed_at=now(), updated_at=now()
FROM retired_pipeline_ids old
WHERE q.pipeline_id=old.id AND q.state='queued';

UPDATE execution_attempts a
SET status='canceled', finished_at=now()
FROM jobs j JOIN stages s ON s.id=j.stage_id
JOIN retired_pipeline_ids old ON old.id=s.pipeline_id
WHERE a.job_id=j.id AND a.status='queued';

UPDATE jobs j
SET status='canceled', finished_at=now()
FROM stages s JOIN retired_pipeline_ids old ON old.id=s.pipeline_id
WHERE j.stage_id=s.id AND j.status='queued';

UPDATE stages s SET status='canceled'
FROM retired_pipeline_ids old WHERE s.pipeline_id=old.id AND s.status='queued';

UPDATE pipelines p
SET status='canceled', finished_at=now()
FROM retired_pipeline_ids old WHERE p.id=old.id AND p.status='queued';

DELETE FROM pipeline_plans plan USING retired_pipeline_ids old WHERE plan.pipeline_id=old.id;

ALTER TABLE pipeline_plans DROP CONSTRAINT pipeline_plans_config_source_check;
ALTER TABLE pipeline_plans
    ADD CONSTRAINT pipeline_plans_config_source_check
        CHECK (config_source IN ('repository','deployment','development_workspace')),
    ADD CONSTRAINT pipeline_plans_current_format_check
        CHECK (parser_version='forge-dsl/1.0.0'
            AND plan->>'format' IS NOT DISTINCT FROM 'v1-dag'
            AND plan->'version' IS NOT DISTINCT FROM '1'::jsonb);
