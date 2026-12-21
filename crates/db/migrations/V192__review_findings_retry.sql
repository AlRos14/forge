-- One bounded, explicit successor for the known range ReviewFindings
-- schema-3 prompt mismatch. Historical failed requests remain immutable.
--
-- The failed request is the terminal evidence. The retry request is a new
-- review_findings row with the exact same report/digest/producer/authorization.
-- A separate immutable ledger proves the one-repair relationship and prevents
-- chains. The old exact-source unique index is replaced by active-state
-- uniqueness; any duplicate source must carry the exact ledger row.
PRAGMA foreign_keys = OFF;
PRAGMA legacy_alter_table = ON;
BEGIN IMMEDIATE;
CREATE TEMP TABLE _v192_check(ok INTEGER NOT NULL CHECK(ok = 1));

CREATE TABLE task_coordination_request_retry (
    failed_request_id              TEXT PRIMARY KEY
                                       REFERENCES task_coordination_request(id)
                                       ON DELETE RESTRICT,
    retry_request_id               TEXT NOT NULL UNIQUE
                                       REFERENCES task_coordination_request(id)
                                       ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED,
    task_id                        TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    authorization_version          INTEGER NOT NULL CHECK (authorization_version >= 1),
    review_report_artifact_id      TEXT NOT NULL
                                       REFERENCES artifact(id) ON DELETE RESTRICT,
    review_report_digest           TEXT NOT NULL CHECK (length(review_report_digest) = 64),
    review_producer_execution_id   TEXT NOT NULL
                                       REFERENCES execution(id) ON DELETE RESTRICT,
    failure_code                   TEXT NOT NULL CHECK (length(trim(failure_code)) > 0),
    failure_message                TEXT NOT NULL CHECK (length(trim(failure_message)) > 0),
    created_at                     TEXT NOT NULL,
    UNIQUE (task_id, authorization_version, review_report_artifact_id),
    CHECK (failed_request_id <> retry_request_id)
);
CREATE INDEX idx_task_coordination_request_retry_task
    ON task_coordination_request_retry(task_id, created_at DESC, failed_request_id);

CREATE TRIGGER task_coordination_request_retry_guard
BEFORE INSERT ON task_coordination_request_retry
WHEN NOT EXISTS (
        SELECT 1 FROM task_coordination_request failed
        WHERE failed.id = NEW.failed_request_id
          AND failed.task_id = NEW.task_id
          AND failed.kind = 'review_findings'
          AND failed.state = 'failed'
          AND failed.authorization_version = NEW.authorization_version
          AND failed.review_report_artifact_id = NEW.review_report_artifact_id
          AND failed.review_report_digest = NEW.review_report_digest
          AND failed.review_producer_execution_id = NEW.review_producer_execution_id
          AND failed.failure_code = 'coordination.plan_invalid'
          AND failed.failure_message IN (
              'coordination coordination.invalid_plan: range ReviewFindings requires its schema 3 typed JSON envelope',
              'coordination coordination.invalid_plan: range ReviewFindings requires schema 3 for its exact request and authorization'
          )
    )
  OR EXISTS (
        SELECT 1 FROM task_coordination_request_retry prior
        WHERE prior.retry_request_id = NEW.failed_request_id
    )
  OR EXISTS (
        SELECT 1 FROM project_plan_batch_coordination_request batch
        WHERE batch.request_id = NEW.failed_request_id
    )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_COORDINATION_REVIEW_RETRY_INVALID: constraint failed');
END;

CREATE TRIGGER task_coordination_request_retry_immutable_update
BEFORE UPDATE ON task_coordination_request_retry
BEGIN
    SELECT RAISE(ABORT, 'ReviewFindings retry ledger is immutable');
END;

CREATE TRIGGER task_coordination_request_retry_immutable_delete
BEFORE DELETE ON task_coordination_request_retry
WHEN NOT EXISTS (
    SELECT 1 FROM task t
    JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'ReviewFindings retry history is preserved outside Project teardown');
END;

-- A duplicate exact review source is allowed only when the new request already
-- has its immutable ledger row (inserted first in the same transaction).
CREATE TRIGGER task_coordination_request_retry_source_guard
BEFORE INSERT ON task_coordination_request
WHEN NEW.kind = 'review_findings'
 AND EXISTS (
        SELECT 1 FROM task_coordination_request existing
        WHERE existing.task_id = NEW.task_id
          AND existing.authorization_version = NEW.authorization_version
          AND existing.review_report_artifact_id = NEW.review_report_artifact_id
          AND existing.kind = 'review_findings'
          AND existing.id <> NEW.id
 )
 AND NOT EXISTS (
        SELECT 1
        FROM task_coordination_request_retry retry
        JOIN task_coordination_request failed
          ON failed.id = retry.failed_request_id
         AND failed.task_id = retry.task_id
        WHERE retry.retry_request_id = NEW.id
          AND retry.task_id = NEW.task_id
          AND retry.authorization_version = NEW.authorization_version
          AND retry.review_report_artifact_id = NEW.review_report_artifact_id
          AND retry.review_report_digest = NEW.review_report_digest
          AND retry.review_producer_execution_id = NEW.review_producer_execution_id
          AND failed.state = 'failed'
 )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_COORDINATION_REVIEW_RETRY_REQUIRED: constraint failed');
END;

DROP INDEX idx_task_coordination_exact_review_source;
CREATE UNIQUE INDEX idx_task_coordination_exact_review_source_active
    ON task_coordination_request(task_id, authorization_version, review_report_artifact_id)
    WHERE kind = 'review_findings' AND state NOT IN ('failed', 'cancelled');

INSERT INTO _v192_check SELECT NOT EXISTS(
    SELECT 1 FROM pragma_foreign_key_check
);
INSERT INTO _v192_check SELECT (
    SELECT integrity_check FROM pragma_integrity_check LIMIT 1
) = 'ok';
DROP TABLE _v192_check;
INSERT INTO _migration(version, name, applied_at)
VALUES (192, 'review_findings_retry', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
COMMIT;
PRAGMA legacy_alter_table = OFF;
PRAGMA foreign_keys = ON;
