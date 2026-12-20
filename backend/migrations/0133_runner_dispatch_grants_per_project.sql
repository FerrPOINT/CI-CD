ALTER TABLE external_runner_dispatch_grants
    DROP CONSTRAINT external_runner_dispatch_grants_pkey,
    ADD PRIMARY KEY (runner_id, project_id);
