-- The Admin-confirmed space catalog owns live group identity and lifecycle.
LOCK TABLE git_groups, forge_space_catalog, forge_space_owner_operations, forge_namespace_bindings
    IN ACCESS EXCLUSIVE MODE;

DO $$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM forge_namespace_bindings old
        LEFT JOIN forge_space_catalog current
          ON current.registry_instance_id = old.registry_instance_id
         AND current.space_id = old.namespace_id
        LEFT JOIN forge_space_owner_operations op ON op.operation_id = current.operation_id
        WHERE current.group_id IS DISTINCT FROM old.resource_id
           OR op.operation_id IS NULL
           OR op.registry_instance_id IS DISTINCT FROM current.registry_instance_id
           OR op.space_id IS DISTINCT FROM current.space_id
           OR op.revision IS DISTINCT FROM current.revision
           OR op.command IS DISTINCT FROM current.command
           OR op.readback->>'schema_version' IS DISTINCT FROM '2'
           OR op.readback->>'operation_id' IS DISTINCT FROM current.operation_id::text
           OR op.readback->'space' IS DISTINCT FROM current.command->'space'
           OR op.readback->>'revision' IS DISTINCT FROM current.revision::text
           OR op.readback->'local_resource' IS DISTINCT FROM old.command->'resource'
           OR op.readback->>'participant_instance_id' IS DISTINCT FROM old.command->'resource'->>'instance_id'
           OR current.command->>'participant_instance_id' IS DISTINCT FROM op.readback->>'participant_instance_id'
           OR current.command->>'desired_state' IS DISTINCT FROM op.readback->>'state'
           OR op.readback->>'state' IS DISTINCT FROM
                CASE WHEN current.state = 'archiving' THEN 'archived' ELSE current.state END
           OR op.readback->'drained' IS DISTINCT FROM to_jsonb(current.state <> 'archiving')
    ) THEN
        RAISE EXCEPTION 'forge_group_cutover_requires_confirmed_space';
    END IF;

    IF EXISTS (
        SELECT 1
        FROM git_groups g
        WHERE g.namespace_managed IS DISTINCT FROM EXISTS (
            SELECT 1 FROM forge_space_catalog current WHERE current.group_id = g.id
        )
    ) THEN
        RAISE EXCEPTION 'forge_group_cutover_managed_marker_mismatch';
    END IF;
END $$;

INSERT INTO audit_log (action, resource_type, resource_id, evidence)
SELECT 'space.group_binding_retired', 'git_group', old.resource_id, to_jsonb(old)
FROM forge_namespace_bindings old;

CREATE OR REPLACE FUNCTION forge_effective_group_state(gid uuid) RETURNS text LANGUAGE plpgsql AS $$
DECLARE lifecycle text;
BEGIN
    SELECT state INTO lifecycle FROM forge_space_catalog WHERE group_id = gid FOR SHARE;
    RETURN lifecycle;
END $$;

CREATE OR REPLACE FUNCTION forge_task_link_scope() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pull_requests p
        JOIN repository_catalog r ON r.id = p.repository_id
        JOIN forge_space_catalog s ON s.group_id = r.group_id
        WHERE p.id = NEW.pull_request_id AND p.repository_id = NEW.repository_id
          AND s.registry_instance_id = NEW.registry_instance_id AND s.space_id = NEW.namespace_id
    ) THEN
        RAISE EXCEPTION 'foreign_task_link_projection' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END $$;

CREATE OR REPLACE FUNCTION forge_namespace_mutation_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE data jsonb; gids uuid[] := '{}'; gid uuid; lifecycle text;
BEGIN
    IF TG_TABLE_NAME = 'git_groups' AND TG_OP = 'UPDATE' THEN
        IF current_setting('pdlc.forge.space_owner', true) = 'admin_v2'
           AND to_jsonb(NEW) - 'name' = to_jsonb(OLD) - 'name' THEN
            RETURN NEW;
        END IF;
        IF OLD.namespace_managed AND NOT NEW.namespace_managed THEN
            RAISE EXCEPTION 'namespace_marker_immutable' USING ERRCODE = '42501';
        END IF;
        IF NOT OLD.namespace_managed AND NEW.namespace_managed
           AND to_jsonb(NEW) - 'namespace_managed' = to_jsonb(OLD) - 'namespace_managed'
           AND EXISTS (SELECT 1 FROM forge_space_catalog WHERE group_id = NEW.id) THEN
            RETURN NEW;
        END IF;
    END IF;

    FOR data IN SELECT value FROM jsonb_array_elements(
        CASE TG_OP
            WHEN 'INSERT' THEN jsonb_build_array(to_jsonb(NEW))
            WHEN 'DELETE' THEN jsonb_build_array(to_jsonb(OLD))
            ELSE jsonb_build_array(to_jsonb(OLD), to_jsonb(NEW))
        END
    ) LOOP
        IF TG_TABLE_NAME = 'git_groups' THEN gid := (data->>'id')::uuid;
        ELSIF TG_TABLE_NAME = 'repository_catalog' THEN gid := (data->>'group_id')::uuid;
        ELSIF TG_TABLE_NAME = 'repositories' THEN
            SELECT group_id INTO gid FROM repository_catalog WHERE id = (data->>'id')::uuid;
        ELSIF data ? 'repository_id' THEN
            SELECT group_id INTO gid FROM repository_catalog WHERE id = (data->>'repository_id')::uuid;
        ELSIF data ? 'project_id' THEN
            SELECT r.group_id INTO gid FROM projects p
            JOIN repository_catalog r ON r.id = p.repository_id WHERE p.id = (data->>'project_id')::uuid;
        END IF;
        gids := array_append(gids, gid);
    END LOOP;

    FOR gid IN SELECT DISTINCT id FROM unnest(gids) AS group_ids(id) WHERE id IS NOT NULL ORDER BY id LOOP
        lifecycle := forge_effective_group_state(gid);
        IF lifecycle IS NULL AND EXISTS (SELECT 1 FROM git_groups WHERE id = gid AND namespace_managed) THEN
            RAISE EXCEPTION 'namespace_projection_missing' USING ERRCODE = '42501';
        END IF;
        IF lifecycle <> 'active'
           OR (lifecycle IS NOT NULL AND TG_OP = 'DELETE'
               AND TG_TABLE_NAME IN ('git_groups','repository_catalog','repository_aliases','repositories')) THEN
            RAISE EXCEPTION 'namespace_resource_read_only' USING ERRCODE = '42501';
        END IF;
    END LOOP;

    IF TG_OP = 'UPDATE' AND TG_TABLE_NAME = 'repository_catalog' THEN
        IF OLD.group_id IS NOT NULL
           AND (NEW.group_id IS DISTINCT FROM OLD.group_id OR NEW.slug <> OLD.slug
                OR NEW.storage_name IS DISTINCT FROM OLD.storage_name OR NEW.kind <> OLD.kind) THEN
            RAISE EXCEPTION 'repository_identity_immutable' USING ERRCODE = '42501';
        END IF;
    END IF;
    IF TG_OP = 'UPDATE' AND TG_TABLE_NAME = 'projects' THEN
        IF OLD.repository_id IS NOT NULL AND NEW.repository_id IS DISTINCT FROM OLD.repository_id THEN
            RAISE EXCEPTION 'delivery_repository_immutable' USING ERRCODE = '42501';
        END IF;
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END $$;

CREATE OR REPLACE FUNCTION forge_space_catalog_identity() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' OR (NEW.registry_instance_id, NEW.space_id)
                       IS DISTINCT FROM (OLD.registry_instance_id, OLD.space_id) THEN
        RAISE EXCEPTION 'shared_space_identity_must_be_preserved' USING ERRCODE = '42501';
    END IF;
    IF NEW.group_id IS DISTINCT FROM OLD.group_id
       AND (OLD.group_id IS NOT NULL OR NEW.group_id IS NULL OR OLD.state <> 'active'
            OR to_jsonb(NEW) - 'group_id' IS DISTINCT FROM to_jsonb(OLD) - 'group_id'
            OR current_setting('pdlc.forge.space_owner', true) IS DISTINCT FROM 'git_group_attach') THEN
        RAISE EXCEPTION 'shared_space_group_attachment_conflict' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END $$;

DROP TABLE forge_namespace_bindings;
DROP FUNCTION forge_legacy_space_owner_fence();

CREATE OR REPLACE FUNCTION forge_mark_namespace_resource() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE git_groups SET namespace_managed = true WHERE id = NEW.group_id AND NOT namespace_managed;
    RETURN NEW;
END $$;
CREATE TRIGGER forge_space_group_marker AFTER INSERT OR UPDATE OF group_id ON forge_space_catalog
    FOR EACH ROW WHEN (NEW.group_id IS NOT NULL) EXECUTE FUNCTION forge_mark_namespace_resource();
