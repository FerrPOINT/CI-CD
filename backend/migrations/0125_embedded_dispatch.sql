ALTER TABLE job_leases ADD COLUMN embedded_dispatch TEXT;

ALTER TABLE job_leases ADD CONSTRAINT job_leases_embedded_dispatch_check CHECK (
    embedded_dispatch IS NULL OR (
        runner_id IS NULL AND runner_name = 'embedded' AND lease_token_hash IS NULL
        AND embedded_dispatch IN ('pending', 'docker', 'kubernetes', 'host')
    )
);
