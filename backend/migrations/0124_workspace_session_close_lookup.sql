CREATE INDEX development_workspace_session_close_lookup
    ON development_workspace_operations
    (workspace_id, (request->>'session_id'), created_at DESC, id DESC)
    WHERE state='succeeded' AND request->>'action' IN ('end_session','recover_session');
