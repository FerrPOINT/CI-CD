-- Forge's catalog is now the Admin-confirmed space projection. The former
-- Tracker materialization contains presentation metadata, with no Forge rows
-- referencing it after 0119. Require confirmed local custody for each old entry.
LOCK TABLE forge_workspace_catalog_sync, forge_workspace_projects IN ACCESS EXCLUSIVE MODE;

DO $$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM forge_workspace_projects old
        LEFT JOIN forge_namespace_bindings binding
          ON (binding.registry_instance_id, binding.namespace_id) = (old.registry_instance_id, old.namespace_id)
        LEFT JOIN forge_space_catalog confirmed
          ON (confirmed.registry_instance_id, confirmed.space_id) = (old.registry_instance_id, old.namespace_id)
        WHERE confirmed.space_id IS NULL OR confirmed.group_id IS DISTINCT FROM binding.resource_id
    ) THEN
        RAISE EXCEPTION 'workspace_space_owner_projection_unconfirmed';
    END IF;
END $$;

DROP TABLE forge_workspace_catalog_sync, forge_workspace_projects;
