ALTER TABLE environments ADD COLUMN stand_environment_id uuid REFERENCES environments(id) ON DELETE RESTRICT;
ALTER TABLE environments DROP CONSTRAINT environments_purpose_check;
ALTER TABLE environments ADD CONSTRAINT environments_purpose_check
    CHECK (purpose IN ('stand', 'workspace_target', 'stand_component'));
ALTER TABLE environments ADD CONSTRAINT environments_stand_component_binding
    CHECK ((purpose='stand_component')=(stand_environment_id IS NOT NULL)
        AND stand_environment_id IS DISTINCT FROM id);
CREATE UNIQUE INDEX environments_one_component_per_stand
    ON environments(project_id,stand_environment_id) WHERE stand_environment_id IS NOT NULL;
