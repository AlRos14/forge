-- An invalid range report is repaired under the Project batch that owns the
-- failed reviewer attempt. The repair row already pins the reviewer WorkUnit,
-- frozen range and coordination grant; the source Execution link pins the
-- batch. Nothing here is inferred from a Task or from the latest batch.
SELECT source.batch_id, source.task_id, source.authorization_version,
       b.state AS batch_state,
       c.coordinator_task_role_id, c.coordinator_actor_id,
       (b.state = 'running' AND b.preparation_complete = 1
        AND p.version = b.graph_version AND bt.state = 'started'
        AND EXISTS (
          SELECT 1 FROM project_member author
          WHERE author.project_id = b.project_id AND author.user_id = b.authorized_by
            AND author.role IN ('owner', 'admin')
        )
        AND EXISTS (
          SELECT 1 FROM project_plan_batch_coordination_authorization a
          JOIN task t ON t.id = a.task_id AND t.project_id = a.project_id
           AND t.deleted_at IS NULL AND t.title = a.task_title
           AND t.description IS a.task_description
           AND t.repo_id IS a.task_repo_id AND t.parent_task_id IS a.task_parent_task_id
          WHERE a.batch_id = source.batch_id AND a.task_id = source.task_id
            AND a.authorization_version = source.authorization_version
            AND a.project_id = b.project_id AND a.expected_graph_version = b.graph_version
            AND a.authorized_by = b.authorized_by AND a.authorized_by = c.requested_by
            AND a.mode = c.mode AND a.team_generation = c.team_generation
            AND a.team_digest = c.team_digest AND a.envelope_digest = c.envelope_digest
            AND a.role_id = c.coordinator_task_role_id
            AND a.actor_kind = c.coordinator_actor_kind
            AND a.actor_id = c.coordinator_actor_id
        )) AS is_current
FROM review_report_repair_source_current repair
JOIN domain_event event
  ON event.id = repair.requested_event_id AND event.event_type = 'task.rework_requested'
 AND event.scope_type = 'task' AND event.scope_id = repair.task_id
JOIN project_plan_batch_execution source
  ON source.execution_id = repair.source_execution_id AND source.task_id = repair.task_id
 AND source.authorization_version = repair.authorization_version
JOIN project_plan_batch b ON b.id = source.batch_id
JOIN project_plan p ON p.project_id = b.project_id
JOIN project_plan_batch_task bt
  ON bt.batch_id = source.batch_id AND bt.task_id = source.task_id
JOIN task_coordination c
  ON c.task_id = source.task_id AND c.authorization_version = source.authorization_version
 AND c.coordinator_actor_kind = 'agent'
WHERE repair.state = 'queued' AND repair.requested_event_id = ?1
