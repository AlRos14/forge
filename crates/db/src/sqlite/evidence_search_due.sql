-- A batch is an independent inspection of existing evidence. A new report,
-- policy, authorization or commit alone cannot repeat a search for the same ID.
WITH prior AS (
    SELECT r.report_artifact_id, c.reasons_json
    FROM review_range_report r
    JOIN review_checkpoint c ON c.id=r.checkpoint_id AND c.state='reviewed'
    WHERE r.task_id=?1 AND r.repo_id=?2 AND c.head_commit=?3 AND c.policy_revision=?4
    ORDER BY r.created_at DESC,r.report_artifact_id DESC LIMIT 1
)
SELECT EXISTS (
    SELECT 1 FROM prior
    JOIN review_finding_wait w ON w.task_id=?1 AND w.report_artifact_id=prior.report_artifact_id
    JOIN task_coordination t ON t.task_id=w.task_id AND t.authorization_version=w.authorization_version
    JOIN task_coordination_request q ON q.id=w.request_id AND q.state='triaged'
    JOIN task_review_policy_revision p ON p.task_id=t.task_id AND p.revision=?4 AND p.state='current'
    JOIN task_dispatch d ON d.task_id=t.task_id AND d.state='running'
    JOIN task_lifecycle l ON l.task_id=t.task_id AND l.state NOT IN ('done','cancelled','merging','ready_to_merge')
    WHERE w.disposition='wait_for_evidence' AND w.finding_id IN (SELECT value FROM json_each(?5))
      AND ?3=(SELECT target_after_sha FROM work_unit_repository_integration
              WHERE task_id=?1 AND repo_id=?2 AND outcome='success' AND target_after_sha IS NOT NULL
              ORDER BY started_at DESC,id DESC LIMIT 1)
      AND t.mode='prepare_and_execute' AND t.revoked_at IS NULL AND t.team_stale=0
      AND t.turn_count<t.max_turns AND t.coordinator_actor_kind='agent'
      AND json_extract(t.envelope_json,'$.orchestrator_reviews_findings')=1
      AND json_extract(p.policy_json,'$.trigger_mode')='auto'
      AND json_extract(p.policy_json,'$.require_human')=0
      AND json_extract(p.policy_json,'$.reviewer_role') IN
          (SELECT value FROM json_each(t.envelope_json,'$.allowed_review_roles'))
      AND NOT EXISTS (SELECT 1 FROM json_each(prior.reasons_json) WHERE value='evidence_search')
      AND NOT EXISTS (SELECT 1 FROM review_finding_hold_current h
                      WHERE h.task_id=?1 AND h.finding_id=w.finding_id)
      AND NOT EXISTS (SELECT 1 FROM review_finding_routes newer WHERE newer.finding_id=w.finding_id
                      AND (newer.created_at,newer.request_id)>(w.created_at,w.request_id))
      AND NOT EXISTS (
          SELECT 1 FROM review_checkpoint c
          JOIN work_unit_review_range subject ON subject.checkpoint_id=c.id
          WHERE c.task_id=?1 AND c.repo_id=?2 AND c.state<>'superseded'
            AND EXISTS (SELECT 1 FROM json_each(c.reasons_json) WHERE value='evidence_search')
            AND EXISTS (SELECT 1 FROM json_each(subject.input_findings_json) f
                        WHERE json_extract(f.value,'$.finding_id')=w.finding_id)
      )
)
