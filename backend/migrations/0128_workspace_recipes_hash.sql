-- Existing workspaces explicitly accept their recipes through profile adoption.
ALTER TABLE development_workspaces
ADD COLUMN recipes_hash text CHECK (recipes_hash ~ '^[a-f0-9]{64}$');
