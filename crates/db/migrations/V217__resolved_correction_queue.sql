-- Only automatic correction links carry finding-level review authority. The
-- dispatcher additionally proves Git ancestry and re-reads this projection
-- under the write lock. No migration changes a WorkUnit or consumes budget.
CREATE INDEX idx_work_unit_parent ON work_unit(task_id,parent_work_unit_id)
    WHERE parent_work_unit_id IS NOT NULL;

CREATE VIEW review_correction_retirement AS
SELECT u.task_id, u.id AS work_unit_id, u.version, scope.repo_id, coord.authorization_version,
       (SELECT i.target_after_sha FROM work_unit_repository_integration i
        WHERE i.task_id=u.task_id AND i.repo_id=scope.repo_id
          AND i.outcome IN ('success','unchanged') AND i.target_after_sha IS NOT NULL
        ORDER BY i.started_at DESC, i.id DESC LIMIT 1) AS head_sha
FROM work_unit u
JOIN work_unit_repository scope ON scope.task_id=u.task_id AND scope.work_unit_id=u.id
JOIN task_coordination coord ON coord.task_id=u.task_id
JOIN task_review_triage triage ON triage.task_id=u.task_id
 AND triage.review_report_artifact_id=u.provenance_id
 AND triage.authorization_version=coord.authorization_version
JOIN task_dispatch dispatch ON dispatch.task_id=u.task_id AND dispatch.state='running'
JOIN task_lifecycle life ON life.task_id=u.task_id AND life.state IN ('ready','active')
WHERE u.status='open' AND u.provenance_kind='artifact' AND u.requires_integration=1
  AND u.created_by_kind='agent' AND u.assigned_actor_kind='agent'
  AND coord.mode='prepare_and_execute' AND coord.team_stale=0 AND coord.revoked_at IS NULL
  AND EXISTS (SELECT 1 FROM task_review_policy_revision rp WHERE rp.task_id=u.task_id AND rp.state='current')
  AND EXISTS (SELECT 1 FROM task_repository_set_revision pin
              JOIN task_repository_set_revision_repo member ON member.task_id=pin.task_id
                AND member.revision=pin.revision AND member.role IN ('primary','affected')
              WHERE pin.task_id=u.task_id AND pin.state='current' AND member.repo_id=scope.repo_id)
  AND NOT EXISTS (SELECT 1 FROM review_correction_batch b, json_each(b.work_unit_ids_json) item
                  WHERE b.report_artifact_id=u.provenance_id AND b.task_id=u.task_id
                    AND b.source_kind='human_decision_correct' AND item.value=u.id)
  AND u.parent_work_unit_id IS NULL AND u.review_approval_gate_id IS NULL
  AND NOT EXISTS (SELECT 1 FROM work_unit_repository other WHERE other.work_unit_id=u.id
                  AND other.repo_id<>scope.repo_id)
  AND NOT EXISTS (SELECT 1 FROM execution e WHERE e.task_id=u.task_id AND e.work_unit_id=u.id)
  AND NOT EXISTS (SELECT 1 FROM workspace_lease lease WHERE lease.work_unit_id=u.id AND lease.status='active')
  AND NOT EXISTS (SELECT 1 FROM domain_event e WHERE e.entity_type='work_unit' AND e.entity_id=u.id
                  AND (e.event_type IN ('work_unit.updated','work_unit.allocation_changed') OR e.actor_type='human'))
  AND NOT EXISTS (SELECT 1 FROM work_unit_result_requirement p WHERE p.task_id=u.task_id AND p.source_work_unit_id=u.id)
  AND NOT EXISTS (SELECT 1 FROM work_unit_review_subject p WHERE p.task_id=u.task_id AND p.reviewed_work_unit_id=u.id)
  AND NOT EXISTS (SELECT 1 FROM work_unit child WHERE child.task_id=u.task_id AND child.parent_work_unit_id=u.id)
  AND EXISTS (SELECT 1 FROM review_correction_link l WHERE l.correction_work_unit_id=u.id)
  AND NOT EXISTS (
      SELECT 1 FROM review_correction_link l
      WHERE l.correction_work_unit_id=u.id AND
        (l.task_id<>u.task_id OR l.repo_id<>scope.repo_id OR l.report_artifact_id<>u.provenance_id
         OR NOT EXISTS (
            SELECT 1 FROM review_finding_resolution f
            JOIN review_range_report r ON r.report_artifact_id=f.report_artifact_id
              AND r.task_id=f.task_id AND r.repo_id=f.repo_id
            JOIN review_checkpoint c ON c.id=r.checkpoint_id AND c.state='reviewed'
              AND c.range_id=r.range_id AND c.head_commit=f.anchor_commit
            WHERE f.task_id=l.task_id AND f.repo_id=l.repo_id AND f.finding_id=l.finding_id
              AND f.outcome='fixed' AND r.verdict IN ('pass','request_changes')
              AND r.created_at>=l.created_at)))
  -- Retire in dependency order. A successor can lose a generated ordering
  -- edge only once all the skipped unit's prerequisites have actually landed.
  AND NOT EXISTS (
      SELECT 1 FROM work_unit_dependency d JOIN work_unit p ON p.id=d.depends_on_work_unit_id
      WHERE d.task_id=u.task_id AND d.work_unit_id=u.id AND
        (p.status<>'completed' OR (p.requires_integration=1 AND NOT EXISTS (
           SELECT 1 FROM work_unit_integration i
           WHERE i.task_id=p.task_id AND i.work_unit_id=p.id AND i.outcome='success'))))
  -- A pinned consumer or any edge outside the original generated serial
  -- batch retains the original dependency. Never count cancellation as success.
  AND NOT EXISTS (
      SELECT 1 FROM work_unit_dependency d JOIN work_unit n ON n.id=d.work_unit_id
      WHERE d.task_id=u.task_id AND d.depends_on_work_unit_id=u.id AND
        (d.created_by_kind<>'agent' OR d.created_by_id<>u.created_by_id
         OR d.created_at<>u.created_at OR n.created_at<>u.created_at
         OR n.status<>'open' OR n.assigned_actor_kind IS NOT 'agent' OR n.created_by_kind<>'agent' OR n.created_by_id<>u.created_by_id
         OR n.provenance_kind IS NOT 'artifact' OR n.provenance_id IS NOT u.provenance_id
         OR NOT EXISTS (SELECT 1 FROM review_correction_link l WHERE l.correction_work_unit_id=n.id
                        AND l.repo_id=scope.repo_id AND l.report_artifact_id=u.provenance_id)
         OR EXISTS (SELECT 1 FROM execution e WHERE e.task_id=n.task_id AND e.work_unit_id=n.id)
         OR EXISTS (SELECT 1 FROM workspace_scope s WHERE s.work_unit_id=n.id AND s.scope_kind='work_unit')
         OR EXISTS (SELECT 1 FROM domain_event e WHERE e.entity_type='work_unit' AND e.entity_id=n.id
                    AND (e.event_type IN ('work_unit.updated','work_unit.allocation_changed') OR e.actor_type='human'))));

-- Close the race where an exact-head report lands after dispatcher preflight
-- but before admission. Already admitted executions keep their authority.
CREATE TRIGGER review_correction_retirement_admission
BEFORE INSERT ON execution
WHEN NEW.work_unit_id IS NOT NULL AND NEW.status='running' AND EXISTS (
    SELECT 1 FROM review_correction_retirement q
    WHERE q.task_id=NEW.task_id AND q.work_unit_id=NEW.work_unit_id
      AND q.head_sha IS NOT NULL AND NOT EXISTS (
          SELECT 1 FROM review_correction_link l WHERE l.correction_work_unit_id=q.work_unit_id
          AND NOT EXISTS (
              SELECT 1 FROM review_finding_resolution f
              JOIN review_range_report r ON r.report_artifact_id=f.report_artifact_id
              JOIN review_checkpoint c ON c.id=r.checkpoint_id AND c.state='reviewed'
              WHERE f.finding_id=l.finding_id AND f.task_id=q.task_id AND f.repo_id=q.repo_id
                AND f.outcome='fixed' AND f.anchor_commit=q.head_sha AND r.created_at>=l.created_at)))
BEGIN
    SELECT RAISE(ABORT, 'FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING');
END;
