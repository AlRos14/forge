-- V167 binds work derived from plans and Artifacts. Range reviews have
-- neither as their WorkUnit origin. Follow the frozen integration instead.
-- The V167 execution admission guard has already validated the live batch,
-- project members and coordination snapshot in this same writer transaction.
INSERT INTO project_plan_batch_execution(execution_id, batch_id, task_id, authorization_version)
SELECT review.id, origin.batch_id, review.task_id, origin.authorization_version
FROM execution review
JOIN work_unit_review_range subject
  ON subject.review_work_unit_id = review.work_unit_id AND subject.task_id = review.task_id
JOIN review_checkpoint checkpoint
  ON checkpoint.id = subject.checkpoint_id AND checkpoint.range_id = subject.range_id
 AND checkpoint.task_id = subject.task_id AND checkpoint.repo_id = subject.repo_id
 AND checkpoint.state IN ('pending', 'in_review')
JOIN review_range frozen
  ON frozen.id = subject.range_id AND frozen.task_id = subject.task_id
 AND frozen.repo_id = subject.repo_id AND frozen.head_commit = checkpoint.head_commit
 AND frozen.base_commit = checkpoint.base_commit
JOIN work_unit_repository_integration head
  ON head.id = frozen.head_integration_id AND head.task_id = frozen.task_id
 AND head.repo_id = frozen.repo_id AND head.outcome = 'success'
 AND head.target_after_sha = frozen.head_commit
 AND head.target_workspace_id = frozen.integration_workspace_id
JOIN project_plan_batch_execution origin
  ON origin.execution_id = head.execution_id AND origin.task_id = head.task_id
JOIN task_coordination c
  ON c.task_id = origin.task_id AND c.authorization_version = origin.authorization_version
 AND c.mode = 'prepare_and_execute' AND c.team_stale = 0 AND c.revoked_at IS NULL
JOIN project_plan_batch_task bt
  ON bt.batch_id = origin.batch_id AND bt.task_id = origin.task_id AND bt.state = 'started'
JOIN project_plan_batch b
  ON b.id = bt.batch_id AND b.state = 'running' AND b.preparation_complete = 1
JOIN project_plan p ON p.project_id = b.project_id AND p.version = b.graph_version
JOIN project_plan_batch_coordination_authorization a
  ON a.batch_id = origin.batch_id AND a.task_id = origin.task_id
 AND a.authorization_version = origin.authorization_version
 AND a.project_id = b.project_id AND a.expected_graph_version = b.graph_version
 AND a.authorized_by = b.authorized_by AND a.authorized_by = c.requested_by
 AND a.team_generation = c.team_generation AND a.team_digest = c.team_digest
 AND a.envelope_digest = c.envelope_digest AND a.role_id = c.coordinator_task_role_id
 AND a.actor_kind = c.coordinator_actor_kind AND a.actor_id = c.coordinator_actor_id
JOIN task t ON t.id = c.task_id AND t.project_id = a.project_id AND t.deleted_at IS NULL
 AND t.title = a.task_title AND t.description IS a.task_description
 AND t.repo_id IS a.task_repo_id AND t.parent_task_id IS a.task_parent_task_id
WHERE review.id = ?1 AND review.status = 'running' AND review.actor_kind = 'agent'
  AND EXISTS (
    SELECT 1 FROM review_range_contributor contributor
    WHERE contributor.range_id = frozen.id AND contributor.task_id = frozen.task_id
      AND contributor.execution_id = head.execution_id AND contributor.work_unit_id = head.work_unit_id
  )
  AND NOT EXISTS (
    SELECT 1 FROM review_range_contributor contributor
    WHERE contributor.range_id = frozen.id AND contributor.task_id = frozen.task_id
      AND contributor.execution_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM project_plan_batch_execution other
        WHERE other.execution_id = contributor.execution_id AND other.task_id = origin.task_id
          AND other.batch_id = origin.batch_id AND other.authorization_version = origin.authorization_version
      )
  )
