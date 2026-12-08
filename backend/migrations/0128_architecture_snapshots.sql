CREATE TABLE architecture_scans (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    requester_id uuid NOT NULL,
    request_key uuid NOT NULL,
    request_order bigint GENERATED ALWAYS AS IDENTITY,
    requested_at timestamptz NOT NULL DEFAULT now(),
    publication_error text,
    UNIQUE (project_id, requester_id, request_key)
);

CREATE INDEX architecture_scans_by_project
    ON architecture_scans (project_id, request_order DESC);

CREATE TABLE architecture_scan_inputs (
    scan_id uuid NOT NULL REFERENCES architecture_scans(id) ON DELETE CASCADE,
    repository_id uuid NOT NULL,
    commit_sha text NOT NULL CHECK (commit_sha ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
    pipeline_id uuid UNIQUE REFERENCES pipelines(id) ON DELETE SET NULL,
    PRIMARY KEY (scan_id, repository_id)
);

ALTER TABLE pipeline_plans DROP CONSTRAINT pipeline_plans_config_source_check;
ALTER TABLE pipeline_plans ADD CONSTRAINT pipeline_plans_config_source_check
    CHECK (config_source IN ('repository','deployment','development_workspace','architecture_scan'));

CREATE TABLE architecture_snapshots (
    scan_id uuid PRIMARY KEY REFERENCES architecture_scans(id) ON DELETE CASCADE,
    content_sha256 text NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
    reports jsonb NOT NULL CHECK (jsonb_typeof(reports) = 'array' AND reports <> '[]'::jsonb),
    published_at timestamptz NOT NULL DEFAULT now()
);
