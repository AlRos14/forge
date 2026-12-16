-- A decision may separately authorize one development evidence collection.
-- A correction, a note, a wait or a coordinator instruction never grants it.
CREATE VIEW review_capture_candidate AS
SELECT d.id AS decision_id,d.task_id,t.project_id,d.authorization_version,
       f.id AS finding_id,f.title,a.instructions,r.report_artifact_id,r.repo_id,c.head_commit
FROM human_decision_request d
JOIN task t ON t.id=d.task_id AND t.deleted_at IS NULL
JOIN task_coordination_request q ON q.id=d.source_id AND q.task_id=d.task_id
  AND q.state='triaged' AND q.execution_id=d.raised_by_execution_id
JOIN review_range_correction_request_current s ON s.request_id=q.id AND s.task_id=d.task_id
  AND s.authorization_version=d.authorization_version
JOIN review_range_report_current_head r ON r.report_artifact_id=s.report_artifact_id
  AND r.task_id=d.task_id AND r.report_digest=s.report_digest AND r.repo_id=s.repo_id
JOIN review_checkpoint c ON c.id=r.checkpoint_id
JOIN review_finding_triage a ON a.request_id=q.id AND a.task_id=d.task_id
  AND a.execution_id=q.execution_id AND a.authorization_version=d.authorization_version
  AND a.report_artifact_id=r.report_artifact_id AND a.disposition='human'
JOIN review_finding f ON f.id=a.finding_id AND f.task_id=d.task_id AND f.repo_id=r.repo_id
WHERE d.source_kind='coordination_request' AND d.state IN ('open','answered')
 AND json_extract(d.resume_binding_json,'$.source_subject.kind')='commit_range'
 AND json_extract(d.resume_binding_json,'$.source_subject.review_report_artifact_id')=r.report_artifact_id
 AND json_extract(d.resume_binding_json,'$.source_subject.report_digest')=r.report_digest
 AND json_extract(d.resume_binding_json,'$.source_subject.human_finding_ids')=json_array(f.id)
 AND json_extract(d.resume_binding_json,'$.source_subject.correct_finding_ids')='[]'
 AND EXISTS (SELECT 1 FROM json_each(d.resume_binding_json,'$.source_subject.human_finding_digests')
             WHERE key=f.id AND value=f.digest)
 AND EXISTS (SELECT 1 FROM json_each(c.reasons_json) WHERE value='evidence_search')
 AND EXISTS (SELECT 1 FROM review_finding_wait w WHERE w.finding_id=f.id
             AND w.task_id=d.task_id AND w.authorization_version=d.authorization_version
             AND w.disposition='wait_for_evidence' AND w.created_at<a.created_at)
 AND NOT EXISTS (SELECT 1 FROM review_finding_resolution x WHERE x.finding_id=f.id)
 AND (d.state='answered' OR NOT EXISTS (
     SELECT 1 FROM review_correction_ownership o WHERE o.task_id=f.task_id
     AND o.finding_id=f.id AND o.pending_owner=1))
 AND EXISTS (SELECT 1 FROM task_dispatch x WHERE x.task_id=d.task_id AND x.state='running');

CREATE TABLE review_development_capture (
    decision_id TEXT PRIMARY KEY NOT NULL REFERENCES human_decision_request(id),
    task_id TEXT NOT NULL REFERENCES task(id),
    finding_id TEXT NOT NULL REFERENCES review_finding(id),
    scope TEXT NOT NULL CHECK(length(trim(scope))>0 AND length(CAST(scope AS BLOB))<=2048),
    execution_id TEXT UNIQUE REFERENCES execution(id),
    issued_at TEXT,
    CHECK ((execution_id IS NULL)=(issued_at IS NULL))
);
CREATE INDEX review_capture_task ON review_development_capture(task_id,execution_id);

-- Called under the same BEGIN IMMEDIATE as the exact Human answer.
CREATE TRIGGER review_capture_insert BEFORE INSERT ON review_development_capture
WHEN NEW.execution_id IS NOT NULL OR NOT EXISTS (
    SELECT 1 FROM review_capture_candidate c
    JOIN human_decision_request d ON d.id=c.decision_id
    JOIN project_member m ON m.project_id=c.project_id AND m.user_id=d.answered_by_user_id
      AND m.role IN ('owner','admin')
    WHERE c.decision_id=NEW.decision_id AND c.task_id=NEW.task_id AND c.finding_id=NEW.finding_id
      AND d.state='answered' AND d.answered_option_id='correct'
      AND NOT EXISTS (SELECT 1 FROM review_correction_ownership o
                      WHERE o.task_id=c.task_id AND o.finding_id=c.finding_id AND o.pending_owner=1)
      AND NOT EXISTS (SELECT 1 FROM review_correction_link l
                      WHERE l.finding_id=c.finding_id AND l.report_artifact_id=c.report_artifact_id)
)
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;

-- Both the original correction round and a subsequent exact Human batch are
-- supported. The first provider attempt consumes the grant even on rejection.
CREATE VIEW review_capture_start AS
SELECT g.decision_id,e.id AS execution_id,e.task_id
FROM review_development_capture g
JOIN human_decision_request d ON d.id=g.decision_id AND d.task_id=g.task_id
 AND d.state='answered' AND d.answered_option_id='correct'
-- Keep the expensive current-source proof outside the provider join plan.
-- LIMIT -1 prevents SQLite from flattening the two large view trees.
JOIN (SELECT * FROM review_capture_candidate WHERE decision_id IN (
         SELECT decision_id FROM review_development_capture WHERE execution_id IS NULL
      ) LIMIT -1) c ON c.decision_id=d.id AND c.finding_id=g.finding_id
JOIN project_member m ON m.project_id=c.project_id AND m.user_id=d.answered_by_user_id
 AND m.role IN ('owner','admin')
JOIN review_correction_link l ON l.task_id=c.task_id AND l.finding_id=c.finding_id
 AND l.report_artifact_id=c.report_artifact_id AND l.repo_id=c.repo_id AND l.base_commit=c.head_commit
JOIN work_unit u ON u.id=l.correction_work_unit_id AND u.task_id=c.task_id
 AND u.created_by_kind='human' AND u.created_by_id=d.answered_by_user_id
 AND u.provenance_kind='artifact' AND u.provenance_id=c.report_artifact_id
JOIN execution e ON e.work_unit_id=u.id AND e.task_id=u.task_id AND e.work_unit_version=u.version
 AND e.actor_kind='agent' AND e.actor_id=u.assigned_actor_id AND e.status='running'
JOIN workspace_lease lease ON lease.execution_id=e.id AND lease.task_id=e.task_id
 AND lease.work_unit_id=u.id AND lease.role='worker' AND lease.status='active'
JOIN workspace ws ON ws.id=lease.workspace_id AND ws.task_id=c.task_id
 AND ws.repo_id=c.repo_id AND ws.before_sha=c.head_commit
WHERE g.execution_id IS NULL AND e.parent_execution_id IS NULL
 AND json_extract(e.executor_config_snapshot_json,'$.executor_type')<>'shell'
 AND NOT EXISTS (SELECT 1 FROM execution other WHERE other.work_unit_id=u.id AND other.id<>e.id)
 AND NOT EXISTS (SELECT 1 FROM review_correction_link other
                 WHERE other.correction_work_unit_id=u.id AND other.finding_id<>g.finding_id)
 AND (EXISTS (SELECT 1 FROM review_rework_round rr
              WHERE rr.report_artifact_id=c.report_artifact_id AND rr.task_id=c.task_id
              AND rr.idempotency_key='human-decision:'||d.id AND rr.created_at=l.created_at
              AND rr.created_by_kind='human' AND rr.created_by_id=d.answered_by_user_id)
      OR EXISTS (SELECT 1 FROM review_correction_batch b WHERE b.task_id=c.task_id
              AND b.report_artifact_id=c.report_artifact_id AND b.request_id=d.source_id
              AND b.source_kind='human_decision_correct' AND b.source_id=d.id
              AND b.finding_ids_json=json_array(g.finding_id) AND b.work_unit_ids_json=json_array(u.id)));

CREATE TRIGGER review_capture_issue BEFORE UPDATE ON review_development_capture
WHEN OLD.execution_id IS NOT NULL OR NEW.execution_id IS NULL OR NEW.decision_id<>OLD.decision_id
 OR NEW.scope<>OLD.scope OR NEW.task_id<>OLD.task_id OR NEW.finding_id<>OLD.finding_id
 OR NOT EXISTS (SELECT 1 FROM review_capture_start s
                WHERE s.decision_id=OLD.decision_id AND s.execution_id=NEW.execution_id)
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;
CREATE TRIGGER review_capture_preserve BEFORE DELETE ON review_development_capture
WHEN NOT EXISTS (SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id=t.project_id
                 WHERE t.id=OLD.task_id)
BEGIN SELECT RAISE(ABORT,'review_development_capture is preserved outside Project teardown'); END;
