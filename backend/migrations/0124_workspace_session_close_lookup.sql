CREATE INDEX development_workspace_session_close_lookup
    ON development_workspace_operations
    (workspace_id, (request->>'session_id'), created_at DESC, id DESC)
    WHERE request->>'action' IN ('end_session','recover_session');

CREATE INDEX development_workspace_previous_session
    ON development_workspace_sessions (workspace_id, started_at DESC, id DESC)
    WHERE ended_at IS NOT NULL;
