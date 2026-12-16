CREATE INDEX development_workspace_sessions_by_task
    ON development_workspace_sessions(task_id, workspace_id);
