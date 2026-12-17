-- Explicit Human recovery of a completed coordinator's unapplied output.
-- No provider Start or turn refund is created. Preserve the exact old failure
-- and response before resuming the versioned request's effect application.
CREATE TABLE task_coordination_effect_retry (
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    failed_request_version INTEGER NOT NULL,
    restored_request_version INTEGER NOT NULL,
    task_version INTEGER NOT NULL,
    authorization_version INTEGER NOT NULL,
    limits_version INTEGER NOT NULL,
    execution_id TEXT NOT NULL REFERENCES execution(id) ON DELETE RESTRICT,
    output_json TEXT NOT NULL CHECK (json_valid(output_json)),
    output_digest TEXT NOT NULL CHECK (length(output_digest) = 64),
    failure_code TEXT NOT NULL,
    failure_message TEXT NOT NULL,
    failed_at TEXT NOT NULL,
    requested_by TEXT NOT NULL REFERENCES user(id) ON DELETE RESTRICT,
    reason TEXT NOT NULL CHECK (length(trim(reason)) BETWEEN 1 AND 4096),
    idempotency_key TEXT NOT NULL CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 256),
    request_digest TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (request_id, failed_request_version),
    UNIQUE (task_id, idempotency_key),
    CHECK (restored_request_version = failed_request_version + 1)
);

CREATE TRIGGER task_coordination_effect_retry_guard
BEFORE INSERT ON task_coordination_effect_retry
WHEN NOT EXISTS (
    SELECT 1 FROM task_coordination_request q
    JOIN task t ON t.id=q.task_id AND t.deleted_at IS NULL
    JOIN task_coordination c ON c.task_id=t.id
    JOIN task_autonomy_limits l ON l.task_id=t.id
    JOIN execution e ON e.id=q.execution_id AND e.task_id=t.id
    JOIN review_range_report report ON report.report_artifact_id=q.review_report_artifact_id
      AND report.task_id=q.task_id AND report.report_digest=q.review_report_digest
    JOIN project_member m ON m.project_id=t.project_id AND m.user_id=NEW.requested_by
    JOIN user u ON u.id=m.user_id
    JOIN task_review_coordination_source_current source
      ON source.task_id=q.task_id AND source.report_id=q.review_report_artifact_id
     AND source.report_digest=q.review_report_digest
     AND source.producer_execution_id=q.review_producer_execution_id
     AND source.authorization_version=q.authorization_version
    WHERE q.id=NEW.request_id AND q.task_id=NEW.task_id
      AND q.kind='review_findings' AND q.state='failed'
      AND q.version=NEW.failed_request_version AND t.version=NEW.task_version
      AND c.authorization_version=NEW.authorization_version
      AND q.authorization_version=c.authorization_version AND q.mode=c.mode
      AND c.revoked_at IS NULL AND c.team_stale=0 AND c.mode!='manual'
      AND l.version=NEW.limits_version
      AND COALESCE((SELECT consumed FROM task_rework_consumption WHERE task_id=t.id),0) < l.max_rework_rounds
      AND e.id=NEW.execution_id AND e.status='completed' AND e.summary=NEW.output_json
      AND json_extract(NEW.output_json,'$.schema_version')=3
      AND json_extract(NEW.output_json,'$.request_id')=q.id
      AND json_extract(NEW.output_json,'$.task_id')=q.task_id
      AND json_extract(NEW.output_json,'$.authorization_version')=q.authorization_version
      AND (json_type(NEW.output_json,'$.outputs') IS NULL OR
           (json_type(NEW.output_json,'$.outputs')='array' AND json_array_length(NEW.output_json,'$.outputs')=0))
      AND e.actor_kind=c.coordinator_actor_kind AND e.actor_id=c.coordinator_actor_id
      AND m.role IN ('owner','admin')
      AND q.failure_code=NEW.failure_code AND q.failure_message=NEW.failure_message
      AND q.updated_at=NEW.failed_at
      AND NOT EXISTS(SELECT 1 FROM project_plan_batch_coordination_request b WHERE b.request_id=q.id)
      AND (q.failure_code='coordination.rework_budget_exhausted'
        OR (q.failure_code='coordination.plan_invalid'
            AND q.failure_message='conflict: range correction and recheck round budget is exhausted')
        OR EXISTS(SELECT 1 FROM task_coordination_effect_retry old
                  WHERE old.request_id=q.id AND old.execution_id=e.id
                    AND old.output_json=NEW.output_json))
)
BEGIN
    SELECT RAISE(ABORT, 'FORGE_COORDINATION_EFFECT_RETRY_STALE');
END;

CREATE TRIGGER task_coordination_effect_retry_immutable_update
BEFORE UPDATE ON task_coordination_effect_retry
BEGIN SELECT RAISE(ABORT, 'Saved triage retry receipts are immutable'); END;

CREATE TRIGGER task_coordination_effect_retry_immutable_delete
BEFORE DELETE ON task_coordination_effect_retry
WHEN NOT EXISTS(SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id=t.project_id WHERE t.id=OLD.task_id)
BEGIN SELECT RAISE(ABORT, 'Saved triage retry history is preserved outside Project teardown'); END;
