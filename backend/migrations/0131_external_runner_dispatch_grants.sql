CREATE TABLE external_runner_dispatch_grants (
    runner_id UUID PRIMARY KEY REFERENCES runners(id) ON DELETE CASCADE,
    project_id UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    allow_commands BOOLEAN NOT NULL DEFAULT FALSE,
    publish_repositories TEXT[] NOT NULL DEFAULT '{}',
    helm_environments UUID[] NOT NULL DEFAULT '{}',
    CHECK (allow_commands OR cardinality(publish_repositories) > 0 OR cardinality(helm_environments) > 0)
);

CREATE INDEX external_runner_dispatch_grants_project_idx
    ON external_runner_dispatch_grants (project_id);

CREATE FUNCTION forge_external_runner_allows_job(
    admission external_runner_dispatch_grants,
    job_command TEXT,
    job_key TEXT,
    planned_jobs JSONB
) RETURNS BOOLEAN LANGUAGE SQL IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE job_command
        WHEN 'forge:image-build' THEN FALSE
        WHEN 'forge:image-publish' THEN EXISTS (
            SELECT 1 FROM jsonb_array_elements(planned_jobs) AS job
            WHERE job->>'key' = job_key
              AND job->'image_publish'->>'repository' = ANY(admission.publish_repositories)
        )
        WHEN 'forge:helm-deploy' THEN EXISTS (
            SELECT 1 FROM jsonb_array_elements(planned_jobs) AS job
            WHERE job->>'key' = job_key
              AND job->'helm_deploy'->>'environment_id' = ANY(admission.helm_environments::text[])
        )
        ELSE admission.allow_commands
    END;
$$;
