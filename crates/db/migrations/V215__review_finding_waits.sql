-- A missing prerequisite is neither a P0/P1 deferral nor permission to
-- create work. Keep it outside the action ledger read by correction replay.
CREATE TABLE review_finding_wait (
    finding_id TEXT NOT NULL REFERENCES review_finding(id) ON DELETE RESTRICT,
    request_id TEXT NOT NULL REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    report_artifact_id TEXT NOT NULL REFERENCES review_range_report(report_artifact_id) ON DELETE RESTRICT,
    execution_id TEXT NOT NULL REFERENCES execution(id) ON DELETE RESTRICT,
    authorization_version INTEGER NOT NULL CHECK (authorization_version >= 1),
    disposition TEXT NOT NULL CHECK (disposition IN ('wait_for_evidence','wait_for_design')),
    rationale TEXT NOT NULL CHECK (length(trim(rationale)) > 0 AND length(CAST(rationale AS BLOB)) <= 2048),
    instructions TEXT NOT NULL CHECK (length(trim(instructions)) > 0 AND length(CAST(instructions AS BLOB)) <= 1024),
    created_at TEXT NOT NULL,
    PRIMARY KEY (finding_id, request_id)
);
CREATE INDEX idx_review_wait_report ON review_finding_wait(task_id,report_artifact_id);
CREATE TRIGGER review_finding_wait_guard BEFORE INSERT ON review_finding_wait
WHEN NOT EXISTS (
    SELECT 1 FROM task_coordination_request q
    JOIN review_range_report r ON r.report_artifact_id=q.review_report_artifact_id AND r.task_id=q.task_id
    JOIN task_review_triage t ON t.review_report_artifact_id=r.report_artifact_id
      AND t.task_id=r.task_id AND t.report_digest=r.report_digest AND t.execution_id=q.execution_id
      AND t.authorization_version=q.authorization_version
    JOIN work_unit_review_range w ON w.review_work_unit_id=r.review_work_unit_id
    JOIN review_finding f ON f.id=NEW.finding_id AND f.task_id=r.task_id AND f.repo_id=r.repo_id
    WHERE q.id=NEW.request_id AND q.task_id=NEW.task_id AND q.kind='review_findings'
      AND q.state IN ('running','uncertain') AND q.execution_id=NEW.execution_id
      AND q.authorization_version=NEW.authorization_version AND r.report_artifact_id=NEW.report_artifact_id
      AND q.review_report_digest=r.report_digest AND q.review_producer_execution_id=r.execution_id
      AND (f.report_artifact_id=r.report_artifact_id OR EXISTS (
        SELECT 1 FROM json_each(w.input_findings_json) i
        WHERE json_extract(i.value,'$.finding_id')=f.id AND json_extract(i.value,'$.digest')=f.digest))
      AND NOT EXISTS (SELECT 1 FROM review_finding_resolution resolved
          WHERE resolved.finding_id=f.id AND resolved.report_artifact_id=r.report_artifact_id)
      AND NOT EXISTS (SELECT 1 FROM review_finding_triage a
          WHERE a.finding_id=f.id AND a.request_id=q.id)
)
BEGIN SELECT RAISE(ABORT, 'FORGE_COORDINATION_REVIEW_DECISION_STALE'); END;
CREATE TRIGGER review_finding_wait_excludes_action BEFORE INSERT ON review_finding_triage
WHEN EXISTS (SELECT 1 FROM review_finding_wait w
             WHERE w.finding_id=NEW.finding_id AND w.request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT, 'FORGE_COORDINATION_REVIEW_DECISION_STALE'); END;
CREATE TRIGGER review_finding_wait_immutable_update BEFORE UPDATE ON review_finding_wait
BEGIN SELECT RAISE(ABORT, 'review_finding_wait is immutable'); END;
CREATE TRIGGER review_finding_wait_immutable_delete BEFORE DELETE ON review_finding_wait
WHEN NOT EXISTS (SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id=t.project_id
                 WHERE t.id=OLD.task_id)
BEGIN SELECT RAISE(ABORT, 'review_finding_wait is preserved outside Project teardown'); END;

-- Read-only projection. Only the original table can authorize correction work.
CREATE VIEW review_finding_routes AS
SELECT finding_id,request_id,task_id,report_artifact_id,execution_id,
       authorization_version,disposition,rationale,instructions,created_at FROM review_finding_triage
UNION ALL
SELECT finding_id,request_id,task_id,report_artifact_id,execution_id,
       authorization_version,disposition,rationale,instructions,created_at FROM review_finding_wait;
