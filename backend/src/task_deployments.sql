WITH task_observations AS (
    SELECT o.id, w.repository_id, g.slug || '/' || r.slug AS repository_name,
           r.storage_name, r.group_id, o.request->>'source_commit' AS source_commit,
           o.result, o.finished_at,
           o.result->'baseOperationObservation' AS base,
           o.result->'deploymentObservation' AS helm
    FROM development_workspace_sessions s
    JOIN development_workspaces w ON w.id = s.workspace_id
    JOIN development_workspace_operations o
      ON o.workspace_id = s.workspace_id AND o.actor_id = s.actor_id
     AND o.owner_subject = s.owner_subject AND o.created_at >= s.started_at
     AND (s.ended_at IS NULL OR o.finished_at <= s.ended_at)
    JOIN repository_catalog r ON r.id = w.repository_id
    JOIN forge_space_catalog c ON c.group_id = r.group_id
    JOIN git_groups g ON g.id = r.group_id
    WHERE s.task_id = $4 AND w.tracker_instance_id = $1
      AND c.registry_instance_id = $2 AND c.space_id = $3
      AND o.state = 'succeeded' AND o.result->>'state' = 'succeeded'
      AND o.request->>'action' = 'check' AND o.request->>'source_commit' IS NOT NULL
), targets AS (
    SELECT *,
           COALESCE(base#>>'{target,namespaceUid}', helm->>'namespaceUid') AS namespace_uid,
           CASE WHEN base IS NOT NULL
                THEN (base#>>'{target,deployment}') || '/' || (base#>>'{target,container}')
                ELSE helm#>>'{receipt,release}' END AS component
    FROM task_observations
    WHERE (base IS NULL AND helm->>'phase' = 'deployed')
       OR (helm IS NULL AND base#>>'{deliveryReceipt,receipt,phase}' = 'complete')
), last_task_check AS (
    SELECT DISTINCT ON (namespace_uid, repository_id, component) *
    FROM targets
    WHERE namespace_uid IS NOT NULL AND component IS NOT NULL
    ORDER BY namespace_uid, repository_id, component, finished_at DESC, id DESC
), page AS (
    SELECT * FROM last_task_check ORDER BY finished_at DESC, id DESC LIMIT $5 OFFSET $6
)
SELECT page.id, page.repository_id, page.repository_name, page.storage_name,
       page.source_commit, page.result, live.id AS current_id,
       live.repository_id AS current_repository_id,
       live.source_commit AS current_commit, live.result AS current_result,
       live.confirmed_at, live.stand_url
FROM page
LEFT JOIN LATERAL (
    (
        SELECT d.id, page.repository_id,
               CASE WHEN d.status = 'success' AND d.runtime_phase = 'finished'
                          AND environment.status = 'available'
                          AND d.runtime_receipt#>>'{receipt,release}' = page.component
                    THEN d.runtime_receipt->>'sourceCommit' END AS source_commit,
               jsonb_build_object('deploymentObservation', d.runtime_receipt) AS result,
               a.finished_at AS confirmed_at,
               CASE WHEN environment.purpose='stand' THEN environment.url END AS stand_url
        FROM deployments original
        JOIN deployments d ON d.environment_id = original.environment_id
        JOIN environments environment ON environment.id = d.environment_id
        LEFT JOIN execution_attempts a ON a.id = d.execution_attempt_id
        WHERE page.helm IS NOT NULL AND original.id = (page.helm->>'deploymentId')::uuid
          AND d.runtime_phase IS NOT NULL
        ORDER BY (d.runtime_input->>'pipelineOrder')::bigint DESC NULLS LAST, d.created_at DESC, d.id DESC
        LIMIT 1
    )
    UNION ALL
    (
        SELECT id, repository_id, source_commit, result, finished_at, NULL::text
        FROM (
            SELECT DISTINCT ON (o.result#>>'{baseOperationObservation,target,deploymentUid}')
                   o.id, w.repository_id, o.request->>'source_commit' AS source_commit,
                   o.result, o.finished_at
            FROM development_workspace_operations o
            JOIN development_workspaces w ON w.id = o.workspace_id
            JOIN repository_catalog r ON r.id = w.repository_id
            WHERE page.base IS NOT NULL AND r.group_id = page.group_id
              AND o.state = 'succeeded' AND o.result->>'state' = 'succeeded'
              AND o.request->>'action' = 'check' AND NOT (o.result ? 'deploymentObservation')
              AND o.result#>>'{baseOperationObservation,deliveryReceipt,receipt,phase}' = 'complete'
              AND o.result#>>'{baseOperationObservation,target,namespaceUid}' = page.namespace_uid
              AND o.result#>>'{baseOperationObservation,target,deployment}' = page.base#>>'{target,deployment}'
              AND o.result#>>'{baseOperationObservation,target,container}' = page.base#>>'{target,container}'
            ORDER BY o.result#>>'{baseOperationObservation,target,deploymentUid}',
                     (o.result#>>'{baseOperationObservation,deliveryReceipt,receipt,generation}')::bigint DESC NULLS LAST,
                     o.finished_at DESC, o.id DESC
        ) latest_generation
        ORDER BY finished_at DESC, id DESC
        LIMIT 1
    )
) live ON true
ORDER BY page.finished_at DESC, page.id DESC
