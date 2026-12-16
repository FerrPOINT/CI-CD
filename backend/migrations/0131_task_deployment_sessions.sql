CREATE INDEX development_workspace_sessions_by_task
    ON development_workspace_sessions(task_id, workspace_id);

CREATE INDEX development_workspace_confirmed_base_rollout
    ON development_workspace_operations (
        (result#>>'{baseOperationObservation,target,namespaceUid}'),
        (result#>>'{baseOperationObservation,target,deployment}'),
        (result#>>'{baseOperationObservation,target,container}'),
        finished_at DESC,
        id DESC
    )
    WHERE state = 'succeeded' AND result->>'state' = 'succeeded'
      AND request->>'action' = 'check' AND NOT (result ? 'deploymentObservation')
      AND result#>>'{baseOperationObservation,deliveryReceipt,receipt,phase}' = 'complete';
