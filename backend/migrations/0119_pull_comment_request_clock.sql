-- Released0117 added a writable product table after the0104 clock inventory.
-- Reuse its idempotent installer; retain every published migration and row.
SELECT forge_install_human_request_clocks();
