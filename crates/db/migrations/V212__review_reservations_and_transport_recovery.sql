-- A superseded automatic reservation with a cancelled reviewer and no attempt
-- never consumed review capacity. Keep its immutable record and attempt number.
CREATE VIEW chargeable_review_checkpoint AS
SELECT c.* FROM review_checkpoint c
WHERE NOT (
    c.state = 'superseded'
    AND c.reasons_json = '["after_work_unit"]'
    AND NOT EXISTS (SELECT 1 FROM review_checkpoint_request q WHERE q.checkpoint_id = c.id)
    AND EXISTS (
        SELECT 1 FROM work_unit_review_range r JOIN work_unit w ON w.id = r.review_work_unit_id
        WHERE r.checkpoint_id = c.id AND r.task_id = c.task_id AND w.task_id = c.task_id
          AND w.status = 'cancelled'
    )
    AND NOT EXISTS (
        SELECT 1 FROM work_unit_review_range r JOIN execution e ON e.work_unit_id = r.review_work_unit_id
        WHERE r.checkpoint_id = c.id
    )
    AND NOT EXISTS (SELECT 1 FROM review_range_report report WHERE report.checkpoint_id = c.id)
);

-- A transport interruption after a confirmed provider Start is distinct from
-- quota, rejection, uncertain Start and a failed review. Only resume the exact
-- native session of an authorized, isolated repository worker. No fresh Start
-- or cross-profile fallback is inferred from diagnostic text.
CREATE INDEX idx_transport_blocked_task ON task_lifecycle(reason_ref, task_id)
    WHERE state = 'blocked' AND reason_kind = 'executor_failed';
CREATE INDEX idx_execution_parent_recovery ON execution(parent_execution_id)
    WHERE parent_execution_id IS NOT NULL;
CREATE VIEW worker_transport_recovery AS
SELECT e.id AS execution_id, e.task_id, e.agent_id, e.work_unit_id, e.harness_session_id,
       a.selected_profile_id AS profile_id, c.authorization_version,
       retry.attempt_number, retry.retry_budget,
       datetime(retry.created_at, '+' || min(300, 30 * retry.attempt_number) || ' seconds') AS retry_at
FROM task_lifecycle l
CROSS JOIN execution e ON e.id = l.reason_ref AND e.task_id = l.task_id
JOIN task_dispatch d ON d.task_id = e.task_id AND d.state = 'running'
JOIN task_coordination c ON c.task_id = e.task_id AND c.mode = 'prepare_and_execute'
    AND c.revoked_at IS NULL AND c.team_stale = 0
JOIN task_failure_retry_receipt retry ON retry.task_id = e.task_id AND retry.failure_ref = e.id
    AND retry.failure_kind = 'execution_failed' AND retry.disposition = 'rework'
    AND retry.attempt_number BETWEEN 1 AND retry.retry_budget
JOIN work_unit w ON w.id = e.work_unit_id AND w.task_id = e.task_id AND w.status = 'open'
    AND w.version = e.work_unit_version AND w.role = e.role AND w.requires_integration = 1
    AND w.assigned_actor_kind = 'agent' AND w.assigned_actor_id = e.agent_id
JOIN agent_identity a ON a.id = e.agent_id AND a.paused = 0 AND a.archived_at IS NULL
JOIN harness_session s ON s.id = e.harness_session_id AND s.agent_id = e.agent_id
    AND s.status = 'active' AND length(trim(s.external_session_id)) > 0
    AND s.profile_id = a.selected_profile_id AND s.harness_kind = 'opencode'
    AND s.workspace_id = e.workspace_id
WHERE l.state = 'blocked' AND l.reason_kind = 'executor_failed'
  AND e.actor_kind = 'agent' AND e.actor_id = e.agent_id AND e.status = 'failed'
  AND e.stop_reason = 'executor_failed' AND e.stopped_by = 'system:executor' AND e.after_sha IS NULL
  AND e.error IN ('Transport: ECONNRESET: The socket connection was closed unexpectedly.',
                  'Transport: ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()')
  AND json_extract(e.executor_config_snapshot_json, '$.executor_type') = 'opencode'
  AND json_extract(e.executor_config_snapshot_json, '$.profile_id') = a.selected_profile_id
  AND json_extract(e.executor_config_snapshot_json, '$.routing.disposition') IS NULL
  AND json_extract(e.executor_config_snapshot_json, '$.routing.attempts[#-1].outcome') = 'failed'
  AND NOT EXISTS (SELECT 1 FROM work_unit_review_range r WHERE r.review_work_unit_id = w.id)
  AND e.id = (SELECT newest.id FROM execution newest WHERE newest.work_unit_id = w.id
              ORDER BY newest.created_at DESC, newest.rowid DESC LIMIT 1)
  AND NOT EXISTS (SELECT 1 FROM execution child WHERE child.parent_execution_id = e.id)
  AND EXISTS (SELECT 1 FROM domain_event event WHERE event.entity_type = 'execution'
              AND event.entity_id = e.id AND event.event_type = 'execution.provider_start_accepted')
  AND NOT EXISTS (SELECT 1 FROM domain_event event WHERE event.entity_type = 'execution'
                  AND event.entity_id = e.id AND event.event_type = 'execution.provider_start_uncertain')
  AND NOT EXISTS (SELECT 1 FROM task_failure_retry_receipt exhausted WHERE exhausted.task_id = e.task_id
                  AND exhausted.disposition = 'exhausted' AND NOT EXISTS (
                    SELECT 1 FROM task_retry_override granted WHERE granted.exhaustion_receipt_id = exhausted.id
                      AND granted.task_id = e.task_id AND granted.failure_kind = exhausted.failure_kind));
