//! Shared deployment and approval-state projection.

pub fn deployment_select(where_clause: &str, tail_clause: &str) -> String {
    format!(
        "SELECT d.id, d.environment_id, d.pipeline_id, d.source_pipeline_id, d.rollback_of_id, d.git_ref, d.status, \
                d.runtime_phase, d.runtime_receipt, d.created_at, \
                (e.protected AND e.required_approvals > 0) AS approval_required, \
                e.required_approvals, \
                COALESCE(COUNT(a.id) FILTER (WHERE a.decision = 'approved'), 0)::bigint AS approval_count, \
                CASE \
                    WHEN NOT (e.protected AND e.required_approvals > 0) THEN 'not_required' \
                    WHEN COALESCE(COUNT(a.id) FILTER (WHERE a.decision = 'rejected'), 0) > 0 THEN 'rejected' \
                    WHEN COALESCE(COUNT(a.id) FILTER (WHERE a.decision = 'approved'), 0) >= e.required_approvals THEN 'approved' \
                    ELSE 'pending' \
                END AS approval_state \
         FROM deployments d \
         JOIN environments e ON e.id = d.environment_id \
         LEFT JOIN deployment_approvals a ON a.deployment_id = d.id \
         WHERE {where_clause} \
         GROUP BY d.id, e.protected, e.required_approvals \
         {tail_clause}"
    )
}
