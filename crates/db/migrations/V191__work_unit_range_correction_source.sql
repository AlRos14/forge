-- Exact durable provenance for range-review corrections, plus admission of the
-- correction result through the existing automatic local-integration path.
--
-- A range correction is created from a persisted commit-range ReviewReport and
-- its immutable finding links. The correction WorkUnit is not a plan member and
-- is not reopened. This migration adds:
--   * one immutable source row per correction WorkUnit, binding the exact
--     report, triage, rework round, finding links, attributed author and
--     repository/base;
--   * the `range_correction` receipt kind, preserving every V189 receipt row;
--   * a checkpoint-barrier exemption for the correction that repairs a failed
--     boundary, so the correction itself can run while consumers wait; and
--   * the same exact barrier contract for all other WorkUnits.
--
-- It does not change any existing receipt, review row, WorkUnit or lifecycle
-- state. Historical range corrections remain readable; the source row is
-- created lazily by their first exact automatic-integration admission.

PRAGMA foreign_keys = OFF;
PRAGMA legacy_alter_table = ON;
BEGIN IMMEDIATE;
CREATE TEMP TABLE _v191_check(ok INTEGER NOT NULL CHECK(ok = 1));

CREATE TABLE work_unit_range_correction_source (
    id                              TEXT PRIMARY KEY,
    task_id                         TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    work_unit_id                    TEXT NOT NULL,
    work_unit_version               INTEGER NOT NULL CHECK (work_unit_version >= 1),
    report_artifact_id              TEXT NOT NULL
                                        REFERENCES review_range_report(report_artifact_id)
                                        ON DELETE RESTRICT,
    report_digest                   TEXT NOT NULL CHECK (length(trim(report_digest)) > 0),
    checkpoint_id                   TEXT NOT NULL
                                        REFERENCES review_checkpoint(id) ON DELETE RESTRICT,
    range_id                        TEXT NOT NULL
                                        REFERENCES review_range(id) ON DELETE RESTRICT,
    triage_decision_digest          TEXT
                                        CHECK (triage_decision_digest IS NULL
                                               OR length(triage_decision_digest) = 64),
    triage_execution_id             TEXT REFERENCES execution(id) ON DELETE RESTRICT,
    triage_authorization_version    INTEGER
                                        CHECK (triage_authorization_version IS NULL
                                               OR triage_authorization_version >= 1),
    rework_round                    INTEGER NOT NULL CHECK (rework_round >= 1),
    rework_idempotency_key          TEXT NOT NULL
                                        CHECK (length(trim(rework_idempotency_key))
                                               BETWEEN 1 AND 256),
    author_work_unit_id             TEXT,
    author_execution_id             TEXT REFERENCES execution(id) ON DELETE RESTRICT,
    author_actor_kind               TEXT
                                        CHECK (author_actor_kind IS NULL
                                               OR author_actor_kind IN ('human', 'agent')),
    author_actor_id                 TEXT,
    repo_id                         TEXT NOT NULL REFERENCES repo(id) ON DELETE RESTRICT,
    base_commit                     TEXT NOT NULL CHECK (length(trim(base_commit)) > 0),
    finding_ids_json                TEXT NOT NULL
                                        CHECK (json_valid(finding_ids_json)
                                               AND json_type(finding_ids_json) = 'array'
                                               AND json_array_length(finding_ids_json) >= 1),
    source_digest                   TEXT NOT NULL CHECK (length(source_digest) = 64),
    created_at                      TEXT NOT NULL,
    UNIQUE (task_id, work_unit_id),
    FOREIGN KEY (work_unit_id, task_id)
        REFERENCES work_unit(id, task_id) ON DELETE RESTRICT,
    CHECK ((triage_decision_digest IS NULL) = (triage_execution_id IS NULL)),
    CHECK ((triage_decision_digest IS NULL) = (triage_authorization_version IS NULL)),
    CHECK ((author_actor_kind IS NULL) = (author_actor_id IS NULL))
);

CREATE INDEX idx_work_unit_range_correction_source_report
    ON work_unit_range_correction_source(report_artifact_id, work_unit_id);

CREATE TRIGGER work_unit_range_correction_source_insert_guard
BEFORE INSERT ON work_unit_range_correction_source
WHEN NOT EXISTS (
        SELECT 1
        FROM work_unit unit
        JOIN task task ON task.id = unit.task_id AND task.deleted_at IS NULL
        JOIN review_range_report report
          ON report.report_artifact_id = NEW.report_artifact_id
         AND report.task_id = unit.task_id
         AND report.repo_id = NEW.repo_id
         AND report.report_digest = NEW.report_digest
         AND report.checkpoint_id = NEW.checkpoint_id
         AND report.range_id = NEW.range_id
        JOIN review_rework_round round
          ON round.report_artifact_id = report.report_artifact_id
         AND round.task_id = unit.task_id
         AND round.round = NEW.rework_round
         AND round.idempotency_key = NEW.rework_idempotency_key
        WHERE unit.id = NEW.work_unit_id
          AND unit.task_id = NEW.task_id
          AND unit.version = NEW.work_unit_version
          AND unit.status = 'completed'
          AND unit.requires_integration = 1
    )
  OR (
        NEW.triage_decision_digest IS NOT NULL
        AND NOT EXISTS (
            SELECT 1 FROM task_review_triage triage
            WHERE triage.review_report_artifact_id = NEW.report_artifact_id
              AND triage.task_id = NEW.task_id
              AND triage.decision_digest = NEW.triage_decision_digest
              AND triage.execution_id = NEW.triage_execution_id
              AND triage.authorization_version = NEW.triage_authorization_version
        )
    )
  OR EXISTS (
        SELECT 1 FROM review_correction_link link
        WHERE link.correction_work_unit_id = NEW.work_unit_id
          AND link.task_id = NEW.task_id
          AND (link.report_artifact_id != NEW.report_artifact_id
               OR link.repo_id != NEW.repo_id
               OR link.base_commit != NEW.base_commit)
    )
  OR NOT EXISTS (
        SELECT 1 FROM review_correction_link link
        WHERE link.correction_work_unit_id = NEW.work_unit_id
          AND link.task_id = NEW.task_id
          AND link.report_artifact_id = NEW.report_artifact_id
          AND link.repo_id = NEW.repo_id
          AND link.base_commit = NEW.base_commit
          AND link.finding_id IN (SELECT value FROM json_each(NEW.finding_ids_json))
    )
  OR (
        SELECT COUNT(*) FROM json_each(NEW.finding_ids_json)
    ) != (
        SELECT COUNT(*) FROM review_correction_link link
        WHERE link.correction_work_unit_id = NEW.work_unit_id
          AND link.task_id = NEW.task_id
          AND link.report_artifact_id = NEW.report_artifact_id
          AND link.repo_id = NEW.repo_id
          AND link.base_commit = NEW.base_commit
    )
  OR (
        NEW.author_work_unit_id IS NOT NULL
        AND NOT EXISTS (
            SELECT 1 FROM work_unit author
            WHERE author.id = NEW.author_work_unit_id AND author.task_id = NEW.task_id
        )
    )
BEGIN
    SELECT RAISE(ABORT, 'Range correction source must bind its exact report, triage, round, links, author and repository');
END;

CREATE TRIGGER work_unit_range_correction_source_immutable_update
BEFORE UPDATE ON work_unit_range_correction_source
BEGIN
    SELECT RAISE(ABORT, 'Range correction source is immutable');
END;

CREATE TRIGGER work_unit_range_correction_source_immutable_delete
BEFORE DELETE ON work_unit_range_correction_source
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'Range correction source is preserved outside Project teardown');
END;

-- Rebuild the receipt table only to admit the new source kind. Every V189 row
-- and every existing constraint/trigger is preserved.
ALTER TABLE work_unit_auto_integration_receipt
    RENAME TO work_unit_auto_integration_receipt_v189;

CREATE TABLE work_unit_auto_integration_receipt (
    id                          TEXT PRIMARY KEY,
    task_id                     TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    work_unit_id                TEXT NOT NULL,
    work_unit_version           INTEGER NOT NULL CHECK (work_unit_version >= 1),
    execution_id                TEXT NOT NULL,
    work_unit_integration_id    TEXT REFERENCES work_unit_integration(id) ON DELETE RESTRICT,
    idempotency_key             TEXT NOT NULL
                                    CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 256),
    source_kind                 TEXT NOT NULL
                                    CHECK (source_kind IN ('plan_materialization',
                                                           'quality_request',
                                                           'rework_intent',
                                                           'range_correction')),
    source_id                   TEXT NOT NULL CHECK (length(trim(source_id)) > 0),
    source_version              INTEGER CHECK (source_version IS NULL OR source_version >= 0),
    source_digest               TEXT NOT NULL CHECK (length(source_digest) = 64),
    plan_artifact_id            TEXT REFERENCES artifact(id) ON DELETE RESTRICT,
    plan_digest                 TEXT CHECK (plan_digest IS NULL OR length(plan_digest) = 64),
    authorization_binding_id    TEXT
                                    REFERENCES task_coordination_plan_authorization_binding(id)
                                    ON DELETE RESTRICT,
    authorization_version       INTEGER NOT NULL CHECK (authorization_version >= 1),
    team_digest                 TEXT NOT NULL CHECK (length(team_digest) = 64),
    envelope_digest             TEXT NOT NULL CHECK (length(envelope_digest) = 64),
    caller_user_id              TEXT NOT NULL REFERENCES user(id) ON DELETE RESTRICT,
    dispatch_version            INTEGER NOT NULL CHECK (dispatch_version >= 1),
    lifecycle_version           INTEGER NOT NULL CHECK (lifecycle_version >= 1),
    lifecycle_state             TEXT NOT NULL
                                    CHECK (lifecycle_state IN ('backlog', 'ready', 'active')),
    state                       TEXT NOT NULL
                                    CHECK (state IN ('running', 'succeeded', 'conflict', 'failed')),
    failure_code                TEXT,
    failure_message             TEXT,
    created_at                  TEXT NOT NULL,
    updated_at                  TEXT NOT NULL,
    finished_at                 TEXT,
    UNIQUE(task_id, idempotency_key),
    UNIQUE(task_id, work_unit_id, execution_id),
    UNIQUE(work_unit_integration_id),
    CHECK (
        (state = 'running' AND finished_at IS NULL
         AND work_unit_integration_id IS NOT NULL
         AND failure_code IS NULL AND failure_message IS NULL)
        OR (state = 'succeeded' AND finished_at IS NOT NULL
            AND work_unit_integration_id IS NOT NULL
            AND failure_code IS NULL AND failure_message IS NULL)
        OR (state IN ('conflict', 'failed') AND finished_at IS NOT NULL
            AND failure_code IS NOT NULL)
    ),
    CHECK (source_kind != 'plan_materialization'
           OR (plan_artifact_id IS NOT NULL AND plan_digest IS NOT NULL)),
    CHECK (source_kind != 'range_correction'
           OR (plan_artifact_id IS NULL AND plan_digest IS NULL
               AND authorization_binding_id IS NULL)),
    FOREIGN KEY (work_unit_id, task_id)
        REFERENCES work_unit(id, task_id) ON DELETE RESTRICT,
    FOREIGN KEY (execution_id, task_id)
        REFERENCES execution(id, task_id) ON DELETE RESTRICT
);

INSERT INTO work_unit_auto_integration_receipt (
    id, task_id, work_unit_id, work_unit_version, execution_id,
    work_unit_integration_id, idempotency_key, source_kind, source_id,
    source_version, source_digest, plan_artifact_id, plan_digest,
    authorization_binding_id, authorization_version, team_digest,
    envelope_digest, caller_user_id, dispatch_version, lifecycle_version,
    lifecycle_state, state, failure_code, failure_message, created_at,
    updated_at, finished_at
)
SELECT
    id, task_id, work_unit_id, work_unit_version, execution_id,
    work_unit_integration_id, idempotency_key, source_kind, source_id,
    source_version, source_digest, plan_artifact_id, plan_digest,
    authorization_binding_id, authorization_version, team_digest,
    envelope_digest, caller_user_id, dispatch_version, lifecycle_version,
    lifecycle_state, state, failure_code, failure_message, created_at,
    updated_at, finished_at
FROM work_unit_auto_integration_receipt_v189;

INSERT INTO _v191_check SELECT NOT EXISTS(
    SELECT * FROM work_unit_auto_integration_receipt_v189
    EXCEPT
    SELECT * FROM work_unit_auto_integration_receipt
);
DROP TABLE work_unit_auto_integration_receipt_v189;

CREATE INDEX idx_work_unit_auto_integration_task
    ON work_unit_auto_integration_receipt(task_id, created_at DESC, id DESC);
CREATE INDEX idx_work_unit_auto_integration_work_unit
    ON work_unit_auto_integration_receipt(work_unit_id, created_at DESC, id DESC);

CREATE TRIGGER work_unit_auto_integration_receipt_identity_immutable
BEFORE UPDATE ON work_unit_auto_integration_receipt
WHEN NEW.task_id IS NOT OLD.task_id
  OR NEW.work_unit_id IS NOT OLD.work_unit_id
  OR NEW.work_unit_version IS NOT OLD.work_unit_version
  OR NEW.execution_id IS NOT OLD.execution_id
  OR NEW.idempotency_key IS NOT OLD.idempotency_key
  OR NEW.source_kind IS NOT OLD.source_kind
  OR NEW.source_id IS NOT OLD.source_id
  OR NEW.source_version IS NOT OLD.source_version
  OR NEW.source_digest IS NOT OLD.source_digest
  OR NEW.plan_artifact_id IS NOT OLD.plan_artifact_id
  OR NEW.plan_digest IS NOT OLD.plan_digest
  OR NEW.authorization_binding_id IS NOT OLD.authorization_binding_id
  OR NEW.authorization_version IS NOT OLD.authorization_version
  OR NEW.team_digest IS NOT OLD.team_digest
  OR NEW.envelope_digest IS NOT OLD.envelope_digest
  OR NEW.caller_user_id IS NOT OLD.caller_user_id
  OR NEW.dispatch_version IS NOT OLD.dispatch_version
  OR NEW.lifecycle_version IS NOT OLD.lifecycle_version
  OR NEW.lifecycle_state IS NOT OLD.lifecycle_state
  OR NEW.created_at IS NOT OLD.created_at
BEGIN
    SELECT RAISE(ABORT, 'WorkUnit auto-integration receipt identity is immutable');
END;

CREATE TRIGGER work_unit_auto_integration_receipt_terminal_immutable
BEFORE UPDATE ON work_unit_auto_integration_receipt
WHEN OLD.state != 'running'
BEGIN
    SELECT RAISE(ABORT, 'terminal WorkUnit auto-integration receipt is immutable');
END;

CREATE TRIGGER work_unit_auto_integration_receipt_delete_guard
BEFORE DELETE ON work_unit_auto_integration_receipt
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'WorkUnit auto-integration receipts are immutable outside Project teardown');
END;

CREATE TRIGGER work_unit_auto_integration_success_insert_guard
BEFORE INSERT ON work_unit_auto_integration_receipt
WHEN NEW.state = 'succeeded' AND NOT EXISTS (
    SELECT 1 FROM work_unit_integration parent
    WHERE parent.id = NEW.work_unit_integration_id AND parent.task_id = NEW.task_id
      AND parent.work_unit_id = NEW.work_unit_id AND parent.execution_id = NEW.execution_id
      AND parent.outcome = 'success'
)
BEGIN
    SELECT RAISE(ABORT, 'Automatic integration success requires its exact successful parent');
END;

CREATE TRIGGER work_unit_auto_integration_success_update_guard
BEFORE UPDATE ON work_unit_auto_integration_receipt
WHEN NEW.state = 'succeeded' AND NOT EXISTS (
    SELECT 1 FROM work_unit_integration parent
    WHERE parent.id = NEW.work_unit_integration_id AND parent.task_id = NEW.task_id
      AND parent.work_unit_id = NEW.work_unit_id AND parent.execution_id = NEW.execution_id
      AND parent.outcome = 'success'
)
BEGIN
    SELECT RAISE(ABORT, 'Automatic integration success requires its exact successful parent');
END;

-- A range-correction receipt must point at the exact immutable source row.
CREATE TRIGGER work_unit_auto_integration_range_source_guard
BEFORE INSERT ON work_unit_auto_integration_receipt
WHEN NEW.source_kind = 'range_correction' AND NOT EXISTS (
    SELECT 1 FROM work_unit_range_correction_source source
    WHERE source.id = NEW.source_id
      AND source.task_id = NEW.task_id
      AND source.work_unit_id = NEW.work_unit_id
      AND source.work_unit_version = NEW.work_unit_version
      AND source.rework_round = NEW.source_version
      AND source.source_digest = NEW.source_digest
)
BEGIN
    SELECT RAISE(ABORT, 'Range-correction receipt requires its exact immutable source');
END;

-- The correction that repairs a failed boundary is not a consumer of that
-- boundary. It must run before the corrected range can pass. All other
-- candidates retain the V190 contract.
DROP VIEW review_plan_checkpoint_candidate_barrier;
CREATE VIEW review_plan_checkpoint_candidate_barrier AS
SELECT DISTINCT
    boundary.task_id,
    boundary.plan_artifact_id,
    boundary.plan_key,
    boundary.repo_id,
    boundary.head_commit,
    boundary.reviewed_pass,
    candidate.id AS work_unit_id
FROM review_plan_checkpoint_repo_coverage AS boundary
JOIN work_unit AS candidate
  ON candidate.task_id = boundary.task_id
 AND candidate.status = 'open'
JOIN work_unit_transitive_prerequisite AS dependency
  ON dependency.task_id = candidate.task_id
 AND dependency.work_unit_id = candidate.id
JOIN review_plan_checkpoint_boundary_integration AS prerequisite
  ON prerequisite.task_id = boundary.task_id
 AND prerequisite.plan_artifact_id = boundary.plan_artifact_id
 AND prerequisite.plan_key = boundary.plan_key
 AND prerequisite.repo_id = boundary.repo_id
 AND prerequisite.work_unit_id = dependency.prerequisite_work_unit_id
WHERE boundary.head_commit IS NOT NULL
  AND boundary.integrated_work_unit_count = boundary.work_unit_count
  AND NOT EXISTS (
      SELECT 1
      FROM review_plan_checkpoint AS plan
      JOIN json_each(plan.work_unit_ids_json) AS member
      WHERE plan.task_id = boundary.task_id
        AND plan.plan_artifact_id = boundary.plan_artifact_id
        AND plan.plan_key = boundary.plan_key
        AND CAST(member.value AS TEXT) = candidate.id
  )
  AND NOT EXISTS (
      SELECT 1
      FROM work_unit_review_range AS range_reviewer
      WHERE range_reviewer.review_work_unit_id = candidate.id
  )
  AND NOT EXISTS (
      SELECT 1
      FROM work_unit_review_subject AS result_reviewer
      WHERE result_reviewer.review_work_unit_id = candidate.id
  )
  AND NOT EXISTS (
      SELECT 1
      FROM review_correction_link AS correction
      JOIN review_range_report AS report
        ON report.report_artifact_id = correction.report_artifact_id
       AND report.task_id = correction.task_id
      JOIN review_range AS reviewed_range
        ON reviewed_range.id = report.range_id
       AND reviewed_range.task_id = report.task_id
      WHERE correction.task_id = boundary.task_id
        AND correction.correction_work_unit_id = candidate.id
        AND correction.repo_id = boundary.repo_id
        AND reviewed_range.head_commit = boundary.head_commit
  );

INSERT INTO _v191_check SELECT NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check);
INSERT INTO _v191_check SELECT (SELECT integrity_check FROM pragma_integrity_check LIMIT 1) = 'ok';
DROP TABLE _v191_check;
INSERT INTO _migration(version, name, applied_at)
VALUES (191, 'work_unit_range_correction_source', strftime('%Y-%m-%dT%H:%M:%fZ','now'));
COMMIT;
PRAGMA legacy_alter_table = OFF;
PRAGMA foreign_keys = ON;
