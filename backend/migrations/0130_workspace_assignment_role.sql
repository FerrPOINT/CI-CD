-- The verified Tracker role determines workspace permissions. Stage IDs belong
-- to the published board scheme and can differ across boards.
LOCK TABLE development_workspace_operations, development_workspace_sessions
    IN SHARE ROW EXCLUSIVE MODE;

DO $migration$
BEGIN
    IF EXISTS (
        SELECT FROM development_workspace_operations
        WHERE state IN ('queued', 'running', 'unknown')
          AND execution_plan ? 'developerAuthority'
    ) THEN
        RAISE EXCEPTION 'Settle active configured workspace operations before migrating their assignment format';
    END IF;
    IF EXISTS (
        SELECT FROM development_workspace_sessions
        WHERE machine_assignment IS NOT NULL
          AND (machine_assignment->>'stage' IN ('Development', 'Rework', 'Deployment')) IS NOT TRUE
    ) THEN
        RAISE EXCEPTION 'Cannot infer the role of an existing configured workspace assignment';
    END IF;
END
$migration$;

ALTER TABLE development_workspace_sessions DISABLE TRIGGER development_workspace_assignment_immutable;
UPDATE development_workspace_sessions
SET machine_assignment = machine_assignment || jsonb_build_object(
    'role', CASE machine_assignment->>'stage' WHEN 'Deployment' THEN 'devops' ELSE 'developer' END
)
WHERE machine_assignment IS NOT NULL;
ALTER TABLE development_workspace_sessions ENABLE TRIGGER development_workspace_assignment_immutable;

ALTER TABLE development_workspace_sessions ADD CONSTRAINT development_workspace_assignment_role
    CHECK (machine_assignment IS NULL OR (machine_assignment->>'role' IN ('developer', 'devops')) IS TRUE);
