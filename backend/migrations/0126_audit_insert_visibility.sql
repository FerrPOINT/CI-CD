-- Constant defaults preserve the existing table heap during the upgrade.
ALTER TABLE audit_log
    ADD COLUMN inserted_xid xid8 NOT NULL DEFAULT '0'::xid8,
    ADD COLUMN inserted_epoch timestamptz NOT NULL DEFAULT '-infinity';

ALTER TABLE audit_log
    ALTER COLUMN inserted_xid SET DEFAULT pg_current_xact_id(),
    ALTER COLUMN inserted_epoch SET DEFAULT pg_postmaster_start_time();
