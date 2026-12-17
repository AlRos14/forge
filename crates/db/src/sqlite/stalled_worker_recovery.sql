-- The overview and the admission transaction use the same source. Only an
-- explicit operator action can replace a lost session. A coordinator reaction
-- may have the worker as its cause but is not a continuation of its WorkUnit.
SELECT e.work_unit_id, e.agent_id, a.selected_profile_id
FROM execution e
JOIN task t ON t.id = e.task_id AND t.deleted_at IS NULL AND t.failed_json IS NULL
JOIN task_lifecycle l ON l.task_id = t.id AND l.state = 'blocked'
    AND l.reason_ref = e.id
JOIN task_dispatch d ON d.task_id = t.id AND d.state = 'running'
JOIN work_unit w ON w.id = e.work_unit_id AND w.task_id = t.id
    AND w.status = 'open' AND w.version = e.work_unit_version AND w.role = e.role
    AND w.requires_integration = 1 AND w.assigned_actor_kind = 'agent'
    AND w.assigned_actor_id = e.agent_id
JOIN agent_identity a ON a.id = e.agent_id AND a.owner_id = ?3
    AND a.paused = 0 AND a.archived_at IS NULL
JOIN agent_profile p ON p.id = a.selected_profile_id AND p.identity_id = a.id
    AND p.executor_type = json_extract(e.executor_config_snapshot_json, '$.executor_type')
    AND p.id = json_extract(e.executor_config_snapshot_json, '$.profile_id')
    AND p.model IS json_extract(e.executor_config_snapshot_json, '$.model')
    AND p.permission_policy IS json_extract(e.executor_config_snapshot_json, '$.permission_policy')
JOIN harness_session s ON s.id = e.harness_session_id AND s.agent_id = a.id
    AND s.harness_kind = p.executor_type AND s.profile_id = p.id
    AND s.workspace_id IS e.workspace_id
WHERE e.task_id = ?1 AND e.id = ?2 AND e.actor_kind = 'agent' AND e.actor_id = a.id
  AND e.resume_policy = 'manual'
  AND (
      (l.reason_kind = 'executor_failed' AND e.status = 'failed'
       AND e.stop_reason = 'execution_stalled' AND e.stopped_by = 'system:heartbeat_monitor'
       AND json_extract(t.blocked_json, '$.execution_id') = e.id)
      OR
      (l.reason_kind = 'crash_recovery' AND e.status = 'cancelled'
       AND e.stop_reason = 'crash_recovery' AND e.stopped_by = 'system:crash_recovery'
       AND t.blocked_json IS NULL
       AND json_extract(t.error_annotation, '$.type') = 'recovery_required'
       AND json_extract(t.error_annotation, '$.blocking_reason') = l.reason_kind
       AND json_extract(t.error_annotation, '$.blocked_by') = e.stopped_by
       AND json_extract(t.error_annotation, '$.artifact.kind') = 'execution'
       AND json_extract(t.error_annotation, '$.artifact.id') = e.id)
  )
  AND e.after_sha IS NULL AND length(trim(e.prompt)) > 0
  AND ((s.status = 'pending' AND s.external_session_id IS NULL) OR s.status IN ('ended', 'failed'))
  AND json_extract(t.error_annotation, '$.blocked_execution_id') = e.id
  AND EXISTS (SELECT 1 FROM json_each(t.error_annotation, '$.recovery_actions') WHERE value = 'reexecute')
  AND NOT EXISTS (SELECT 1 FROM execution_session_migration_issue WHERE execution_id = e.id)
  AND NOT EXISTS (SELECT 1 FROM execution_repository_result WHERE execution_id = e.id)
  AND NOT EXISTS (SELECT 1 FROM review_development_capture WHERE execution_id = e.id)
  AND NOT EXISTS (SELECT 1 FROM work_unit_review_range WHERE review_work_unit_id = w.id)
  AND NOT EXISTS (SELECT 1 FROM task_coordination WHERE task_id = t.id
                  AND (revoked_at IS NOT NULL OR team_stale = 1))
  AND EXISTS (SELECT 1 FROM domain_event WHERE entity_type = 'execution' AND entity_id = e.id
              AND scope_type = 'task' AND scope_id = t.id AND event_type = 'execution.provider_start_accepted')
  AND NOT EXISTS (SELECT 1 FROM domain_event WHERE entity_type = 'execution' AND entity_id = e.id
                  AND event_type IN ('execution.provider_start_uncertain', 'execution.provider_start_rejected'))
  AND e.id = (SELECT id FROM execution WHERE work_unit_id = w.id ORDER BY created_at DESC, rowid DESC LIMIT 1)
  AND NOT EXISTS (SELECT 1 FROM execution child WHERE child.parent_execution_id = e.id
                  AND child.work_unit_id IS NOT NULL)
  AND EXISTS (SELECT 1 FROM workspace_lease WHERE execution_id = e.id)
  AND NOT EXISTS (
      SELECT 1 FROM workspace_lease old
      LEFT JOIN workspace ws ON ws.id = old.workspace_id AND ws.task_id = t.id AND ws.status = 'ready'
      LEFT JOIN workspace_scope scope ON scope.workspace_id = ws.id AND scope.work_unit_id = w.id
      WHERE old.execution_id = e.id AND (old.status NOT IN ('expired', 'revoked')
          OR old.work_unit_id IS NOT w.id OR old.assigned_principal_id IS NOT a.id
          OR scope.workspace_id IS NULL)
  )
  AND NOT EXISTS (SELECT 1 FROM workspace_lease WHERE work_unit_id = w.id AND status = 'active')
