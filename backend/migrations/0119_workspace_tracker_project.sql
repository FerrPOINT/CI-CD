-- The persisted pair is already the selected Tracker project. Its owner is
-- Tracker, independently of Forge's presentation catalog and refresh cycle.
ALTER TABLE development_workspaces
    DROP CONSTRAINT development_workspaces_tracker_instance_id_tracker_project_fkey,
    ADD CONSTRAINT development_workspace_tracker_project_non_nil
    CHECK (tracker_instance_id <> '00000000-0000-0000-0000-000000000000'
       AND tracker_project_id <> '00000000-0000-0000-0000-000000000000');
