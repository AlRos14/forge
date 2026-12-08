-- Widen the persisted review-range rework and correction-batch round storage to
-- the same 1..1000 bound already used by task_autonomy_limits. V184 and V194
-- still rejected authorized later rounds even when the current per-Task budget
-- allowed them.
--
-- Only these two current tables are rebuilt. Every row, dependent foreign key,
-- latest trigger/view/index definition, immutability and teardown guard is
-- preserved. No budget is changed or reset; writers and the current per-Task
-- maximum still authorize each exact round.
PRAGMA foreign_keys = OFF;
PRAGMA legacy_alter_table = ON;
BEGIN IMMEDIATE;
CREATE TEMP TABLE _v197_check(ok INTEGER NOT NULL CHECK(ok = 1));

CREATE TABLE review_rework_round_v197 (
    report_artifact_id  TEXT PRIMARY KEY
                            REFERENCES review_range_report(report_artifact_id) ON DELETE RESTRICT,
    task_id             TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    round               INTEGER NOT NULL CHECK (round BETWEEN 1 AND 1000),
    request_id          TEXT REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    created_by_kind     TEXT NOT NULL CHECK (created_by_kind IN ('human', 'agent')),
    created_by_id       TEXT NOT NULL,
    idempotency_key     TEXT NOT NULL CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 256),
    created_at          TEXT NOT NULL,
    UNIQUE (task_id, idempotency_key)
);
INSERT INTO review_rework_round_v197 (
    report_artifact_id, task_id, round, request_id, created_by_kind,
    created_by_id, idempotency_key, created_at
)
SELECT report_artifact_id, task_id, round, request_id, created_by_kind,
       created_by_id, idempotency_key, created_at
FROM review_rework_round;
INSERT INTO _v197_check SELECT NOT EXISTS(
    SELECT report_artifact_id, task_id, round, request_id, created_by_kind,
           created_by_id, idempotency_key, created_at
    FROM review_rework_round
    EXCEPT
    SELECT report_artifact_id, task_id, round, request_id, created_by_kind,
           created_by_id, idempotency_key, created_at
    FROM review_rework_round_v197
);
DROP TRIGGER review_coordinated_rework_round_current_guard;
DROP TRIGGER review_rework_round_immutable_update;
DROP TRIGGER review_rework_round_immutable_delete;
ALTER TABLE review_rework_round RENAME TO review_rework_round_v196;
ALTER TABLE review_rework_round_v197 RENAME TO review_rework_round;
DROP TABLE review_rework_round_v196;

CREATE TRIGGER review_coordinated_rework_round_current_guard
BEFORE INSERT ON review_rework_round
WHEN NEW.request_id IS NOT NULL AND (
    NOT EXISTS (
        SELECT 1 FROM review_range_correction_request_current source
        WHERE source.request_id = NEW.request_id AND source.task_id = NEW.task_id
          AND source.report_artifact_id = NEW.report_artifact_id
          AND source.coordinator_actor_kind = NEW.created_by_kind
          AND source.coordinator_actor_id = NEW.created_by_id
    )
    OR NEW.round > COALESCE((SELECT max_rework_rounds FROM task_autonomy_limits
                             WHERE task_id = NEW.task_id), 0)
)
BEGIN
    SELECT RAISE(ABORT, 'Coordinated range recovery requires the exact current authorized source and budget');
END;

CREATE TRIGGER review_rework_round_immutable_update BEFORE UPDATE ON review_rework_round
BEGIN SELECT RAISE(ABORT, 'review_rework_round is immutable'); END;
CREATE TRIGGER review_rework_round_immutable_delete BEFORE DELETE ON review_rework_round
WHEN NOT EXISTS (SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
                 WHERE t.id = OLD.task_id)
BEGIN SELECT RAISE(ABORT, 'review_rework_round is preserved outside Project teardown'); END;

CREATE TABLE review_correction_batch_v197 (
    id                              TEXT PRIMARY KEY,
    task_id                         TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    report_artifact_id              TEXT NOT NULL
                                        REFERENCES review_range_report(report_artifact_id)
                                        ON DELETE RESTRICT,
    request_id                      TEXT NOT NULL
                                        REFERENCES task_coordination_request(id)
                                        ON DELETE RESTRICT,
    round                           INTEGER NOT NULL CHECK (round BETWEEN 1 AND 1000),
    triage_execution_id             TEXT NOT NULL REFERENCES execution(id) ON DELETE RESTRICT,
    triage_authorization_version    INTEGER NOT NULL CHECK (triage_authorization_version >= 1),
    triage_decision_digest          TEXT NOT NULL CHECK (length(triage_decision_digest) = 64),
    source_kind                     TEXT NOT NULL
                                        CHECK (source_kind IN ('human_decision_correct',
                                                               'recovery_triage')),
    source_id                       TEXT NOT NULL CHECK (length(trim(source_id)) > 0),
    finding_ids_json                TEXT NOT NULL
                                        CHECK (json_valid(finding_ids_json)
                                               AND json_type(finding_ids_json) = 'array'
                                               AND json_array_length(finding_ids_json) BETWEEN 1 AND 256),
    work_unit_ids_json              TEXT NOT NULL
                                        CHECK (json_valid(work_unit_ids_json)
                                               AND json_type(work_unit_ids_json) = 'array'
                                               AND json_array_length(work_unit_ids_json) BETWEEN 1 AND 256),
    idempotency_key                 TEXT NOT NULL
                                        CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 256),
    created_by_kind                 TEXT NOT NULL CHECK (created_by_kind IN ('human', 'agent')),
    created_by_id                   TEXT NOT NULL,
    created_at                      TEXT NOT NULL,
    UNIQUE (task_id, idempotency_key),
    UNIQUE (report_artifact_id, source_kind, source_id)
);
INSERT INTO review_correction_batch_v197 (
    id, task_id, report_artifact_id, request_id, round, triage_execution_id,
    triage_authorization_version, triage_decision_digest, source_kind, source_id,
    finding_ids_json, work_unit_ids_json, idempotency_key, created_by_kind,
    created_by_id, created_at
)
SELECT id, task_id, report_artifact_id, request_id, round, triage_execution_id,
       triage_authorization_version, triage_decision_digest, source_kind, source_id,
       finding_ids_json, work_unit_ids_json, idempotency_key, created_by_kind,
       created_by_id, created_at
FROM review_correction_batch;
INSERT INTO _v197_check SELECT NOT EXISTS(
    SELECT id, task_id, report_artifact_id, request_id, round, triage_execution_id,
           triage_authorization_version, triage_decision_digest, source_kind, source_id,
           finding_ids_json, work_unit_ids_json, idempotency_key, created_by_kind,
           created_by_id, created_at
    FROM review_correction_batch
    EXCEPT
    SELECT id, task_id, report_artifact_id, request_id, round, triage_execution_id,
           triage_authorization_version, triage_decision_digest, source_kind, source_id,
           finding_ids_json, work_unit_ids_json, idempotency_key, created_by_kind,
           created_by_id, created_at
    FROM review_correction_batch_v197
);
DROP TRIGGER review_correction_batch_insert_guard;
DROP TRIGGER review_correction_batch_immutable_update;
DROP TRIGGER review_correction_batch_immutable_delete;
DROP INDEX idx_review_correction_batch_report;
ALTER TABLE review_correction_batch RENAME TO review_correction_batch_v196;
ALTER TABLE review_correction_batch_v197 RENAME TO review_correction_batch;
DROP TABLE review_correction_batch_v196;
CREATE INDEX idx_review_correction_batch_report
    ON review_correction_batch(report_artifact_id, round);

CREATE TRIGGER review_correction_batch_insert_guard
BEFORE INSERT ON review_correction_batch
WHEN NOT EXISTS (
    SELECT 1
    FROM review_rework_round existing_round
    JOIN review_range_report report
      ON report.report_artifact_id = existing_round.report_artifact_id
     AND report.task_id = existing_round.task_id
     AND report.report_artifact_id = NEW.report_artifact_id
     AND report.task_id = NEW.task_id
    JOIN task task ON task.id = NEW.task_id AND task.deleted_at IS NULL
    JOIN task_coordination_request request
      ON request.id = NEW.request_id AND request.task_id = NEW.task_id
     AND request.kind = 'review_findings'
     AND request.review_report_artifact_id = NEW.report_artifact_id
     AND request.execution_id = NEW.triage_execution_id
     AND request.authorization_version = NEW.triage_authorization_version
     AND request.state = 'triaged'
    JOIN task_review_triage triage
      ON triage.review_report_artifact_id = NEW.report_artifact_id
     AND triage.task_id = NEW.task_id
     AND triage.execution_id = NEW.triage_execution_id
     AND triage.authorization_version = NEW.triage_authorization_version
     AND triage.decision_digest = NEW.triage_decision_digest
    JOIN review_finding_hold_current_scope scope
      ON scope.task_id = NEW.task_id
    JOIN review_brief_historical_scope source_scope
      ON source_scope.request_id = NEW.request_id
     AND source_scope.task_id = NEW.task_id
    JOIN review_checkpoint source_checkpoint
      ON source_checkpoint.id = report.checkpoint_id
     AND source_checkpoint.task_id = NEW.task_id
     AND source_checkpoint.repo_id = report.repo_id
    LEFT JOIN task_review_policy_revision source_policy
      ON source_policy.task_id = NEW.task_id
     AND source_policy.revision = source_checkpoint.policy_revision
    WHERE existing_round.report_artifact_id = NEW.report_artifact_id
      AND existing_round.task_id = NEW.task_id
      AND report.report_digest = triage.report_digest
      AND scope.authorization_version = NEW.triage_authorization_version
      -- The correction batch is written under the exact current authority, and
      -- that authority must equal the frozen triage-request fingerprint.
      AND scope.team_digest = source_scope.team_digest
      AND scope.envelope_digest = source_scope.envelope_digest
      AND source_scope.context_authorization_version = NEW.triage_authorization_version
      AND (source_scope.context_task_version IS NULL
           OR source_scope.context_task_version = task.version)
      AND (
          (scope.review_policy_revision IS NULL AND scope.review_policy_digest IS NULL)
          OR (source_policy.revision = scope.review_policy_revision
              AND source_policy.digest = scope.review_policy_digest)
      )
      AND EXISTS (
          SELECT 1 FROM task_repository_set_revision revision
          JOIN task_repository_set_revision_repo repo
            ON repo.task_id = revision.task_id AND repo.revision = revision.revision
          WHERE revision.task_id = NEW.task_id AND revision.state = 'current'
            AND repo.repo_id = report.repo_id
            AND repo.role IN ('primary', 'affected')
      )
)
  OR (
      (NEW.source_kind = 'human_decision_correct'
       AND NOT EXISTS (
           SELECT 1 FROM review_range_correction_human_source_current current_source
           WHERE current_source.request_id = NEW.request_id
             AND current_source.task_id = NEW.task_id
             AND current_source.report_artifact_id = NEW.report_artifact_id
             AND current_source.execution_id = NEW.triage_execution_id
             AND current_source.authorization_version = NEW.triage_authorization_version
       ))
      OR
      (NEW.source_kind = 'recovery_triage'
       AND NOT EXISTS (
           SELECT 1 FROM review_range_correction_request_current current_source
           WHERE current_source.request_id = NEW.request_id
             AND current_source.task_id = NEW.task_id
             AND current_source.report_artifact_id = NEW.report_artifact_id
             AND current_source.execution_id = NEW.triage_execution_id
             AND current_source.authorization_version = NEW.triage_authorization_version
       ))
  )
  OR NEW.round != COALESCE((SELECT consumed FROM task_rework_consumption
                            WHERE task_id = NEW.task_id), 0) + 1
  OR NEW.round > COALESCE((SELECT max_rework_rounds FROM task_autonomy_limits
                           WHERE task_id = NEW.task_id), 0)
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.finding_ids_json)
      WHERE type != 'text' OR length(trim(value)) = 0
  )
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.work_unit_ids_json)
      WHERE type != 'text' OR length(trim(value)) = 0
  )
  OR (SELECT COUNT(*) FROM json_each(NEW.finding_ids_json)) != (
      SELECT COUNT(DISTINCT value) FROM json_each(NEW.finding_ids_json)
  )
  OR (SELECT COUNT(*) FROM json_each(NEW.work_unit_ids_json)) != (
      SELECT COUNT(DISTINCT value) FROM json_each(NEW.work_unit_ids_json)
  )
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.work_unit_ids_json) requested
      WHERE NOT EXISTS (
          SELECT 1 FROM work_unit unit
          WHERE unit.id = requested.value AND unit.task_id = NEW.task_id
      )
  )
  -- Requested findings are exactly the current report's findings or immutable
  -- carried-forward input findings frozen on that report's review subject.
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.finding_ids_json) requested
      WHERE NOT EXISTS (
          SELECT 1 FROM review_finding finding
          JOIN review_range_report report
            ON report.report_artifact_id = NEW.report_artifact_id
           AND report.task_id = NEW.task_id
          WHERE finding.id = requested.value
            AND finding.task_id = NEW.task_id
            AND finding.repo_id = report.repo_id
            AND (
                (finding.report_artifact_id = NEW.report_artifact_id
                 AND finding.range_id = report.range_id)
                OR EXISTS (
                    SELECT 1 FROM work_unit_review_range frozen
                    JOIN json_each(frozen.input_findings_json) input
                      ON json_extract(input.value, '$.finding_id') = finding.id
                     AND json_extract(input.value, '$.digest') = finding.digest
                    WHERE frozen.review_work_unit_id = report.review_work_unit_id
                      AND frozen.task_id = NEW.task_id
                      AND frozen.checkpoint_id = report.checkpoint_id
                      AND frozen.range_id = report.range_id
                      AND frozen.repo_id = report.repo_id
                )
            )
      )
  )
  -- A resolved finding is never corrected again.
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.finding_ids_json) requested
      JOIN review_finding_resolution resolution
        ON resolution.finding_id = requested.value
       AND resolution.task_id = NEW.task_id
  )
  OR (SELECT COUNT(*) FROM json_each(NEW.work_unit_ids_json)) != (
      SELECT COUNT(DISTINCT link.correction_work_unit_id)
      FROM review_correction_link link
      WHERE link.task_id = NEW.task_id
        AND link.report_artifact_id = NEW.report_artifact_id
        AND link.correction_work_unit_id IN
            (SELECT value FROM json_each(NEW.work_unit_ids_json))
  )
  OR (SELECT COUNT(*) FROM json_each(NEW.finding_ids_json)) != (
      SELECT COUNT(DISTINCT link.finding_id)
      FROM review_correction_link link
      WHERE link.task_id = NEW.task_id
        AND link.report_artifact_id = NEW.report_artifact_id
        AND link.finding_id IN (SELECT value FROM json_each(NEW.finding_ids_json))
        AND link.correction_work_unit_id IN
            (SELECT value FROM json_each(NEW.work_unit_ids_json))
  )
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.work_unit_ids_json) requested
      JOIN review_correction_link link
        ON link.correction_work_unit_id = requested.value
       AND link.task_id = NEW.task_id
       AND link.report_artifact_id = NEW.report_artifact_id
      WHERE link.finding_id NOT IN
            (SELECT value FROM json_each(NEW.finding_ids_json))
  )
  -- Each report finding has exactly one correction WorkUnit in this batch and
  -- is not already linked to a different WorkUnit of the same report.
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.finding_ids_json) requested
      WHERE (SELECT COUNT(DISTINCT link.correction_work_unit_id)
             FROM review_correction_link link
             WHERE link.task_id = NEW.task_id
               AND link.report_artifact_id = NEW.report_artifact_id
               AND link.finding_id = requested.value) != 1
         OR NOT EXISTS (
             SELECT 1 FROM json_each(NEW.work_unit_ids_json) unit
             JOIN review_correction_link link
               ON link.correction_work_unit_id = unit.value
              AND link.task_id = NEW.task_id
              AND link.report_artifact_id = NEW.report_artifact_id
              AND link.finding_id = requested.value
         )
  )
  -- Every appended correction starts at the current successful integrated HEAD
  -- for its repository; a historical review HEAD never supplies a stale base.
  OR EXISTS (
      SELECT 1 FROM json_each(NEW.work_unit_ids_json) requested
      JOIN review_correction_link link
        ON link.correction_work_unit_id = requested.value
       AND link.task_id = NEW.task_id
       AND link.report_artifact_id = NEW.report_artifact_id
      WHERE link.base_commit IS NOT (
          SELECT integration.target_after_sha
          FROM work_unit_repository_integration integration
          WHERE integration.task_id = NEW.task_id
            AND integration.repo_id = link.repo_id
            AND integration.outcome = 'success'
          ORDER BY integration.started_at DESC, integration.id DESC LIMIT 1
      )
  )
  OR (
      NEW.source_kind = 'human_decision_correct'
      AND NOT EXISTS (
          SELECT 1
          FROM human_decision_request decision
          JOIN review_range_report report
            ON report.report_artifact_id = NEW.report_artifact_id
           AND report.task_id = NEW.task_id
          JOIN task current_task
            ON current_task.id = NEW.task_id AND current_task.deleted_at IS NULL
          WHERE decision.id = NEW.source_id
            AND decision.task_id = NEW.task_id
            AND decision.state = 'answered'
            AND decision.answered_option_id = 'correct'
            AND decision.source_kind = 'coordination_request'
            AND decision.source_id = NEW.request_id
            AND decision.authorization_version = NEW.triage_authorization_version
            AND decision.answered_by_user_id = NEW.created_by_id
            AND NEW.created_by_kind = 'human'
            AND json_extract(decision.resume_binding_json, '$.request_id') = NEW.request_id
            AND json_extract(decision.resume_binding_json, '$.request_kind') = 'review_findings'
            AND json_extract(decision.resume_binding_json, '$.authorization_version')
                = NEW.triage_authorization_version
            AND json_extract(decision.resume_binding_json, '$.source_subject.kind')
                = 'commit_range'
            AND json_extract(decision.resume_binding_json,
                             '$.source_subject.review_report_artifact_id')
                = NEW.report_artifact_id
            AND json_extract(decision.resume_binding_json, '$.source_subject.report_digest')
                = report.report_digest
            AND EXISTS (
                SELECT 1 FROM project_member member
                WHERE member.project_id = current_task.project_id
                  AND member.user_id = decision.answered_by_user_id
                  AND member.role IN ('owner', 'admin')
            )
            AND NOT EXISTS (
                SELECT 1 FROM json_each(NEW.finding_ids_json) requested
                WHERE NOT (
                    (
                        EXISTS (
                            SELECT 1 FROM json_each(json_extract(decision.resume_binding_json,
                                                 '$.source_subject.human_finding_ids')) bound
                            WHERE bound.value = requested.value
                        )
                        AND EXISTS (
                            SELECT 1 FROM review_finding_triage finding_triage
                            WHERE finding_triage.finding_id = requested.value
                              AND finding_triage.request_id = NEW.request_id
                              AND finding_triage.task_id = NEW.task_id
                              AND finding_triage.report_artifact_id = NEW.report_artifact_id
                              AND finding_triage.execution_id = NEW.triage_execution_id
                              AND finding_triage.authorization_version
                                  = NEW.triage_authorization_version
                              AND finding_triage.disposition = 'human'
                        )
                    )
                    OR
                    (
                        EXISTS (
                            SELECT 1 FROM json_each(json_extract(decision.resume_binding_json,
                                                 '$.source_subject.correct_finding_ids')) bound
                            WHERE bound.value = requested.value
                        )
                        AND EXISTS (
                            SELECT 1 FROM review_finding_triage finding_triage
                            WHERE finding_triage.finding_id = requested.value
                              AND finding_triage.request_id = NEW.request_id
                              AND finding_triage.task_id = NEW.task_id
                              AND finding_triage.report_artifact_id = NEW.report_artifact_id
                              AND finding_triage.execution_id = NEW.triage_execution_id
                              AND finding_triage.authorization_version
                                  = NEW.triage_authorization_version
                              AND finding_triage.disposition = 'correct'
                        )
                    )
                )
            )
            AND NOT EXISTS (
                SELECT 1 FROM json_each(NEW.finding_ids_json) requested
                JOIN human_decision_request newer
                  ON newer.task_id = NEW.task_id
                 AND newer.state = 'answered'
                 AND newer.source_kind = 'coordination_request'
                 AND newer.authorization_version = decision.authorization_version
                 AND newer.id != decision.id
                 AND newer.answered_at >= decision.answered_at
                WHERE (
                    EXISTS (
                        SELECT 1 FROM json_each(json_extract(newer.resume_binding_json,
                                             '$.source_subject.human_finding_ids')) named
                        WHERE named.value = requested.value
                    )
                    OR EXISTS (
                        SELECT 1 FROM json_each(json_extract(newer.resume_binding_json,
                                             '$.source_subject.correct_finding_ids')) named
                        WHERE named.value = requested.value
                    )
                )
            )
      )
  )
  OR (
      NEW.source_kind = 'recovery_triage'
      AND NOT EXISTS (
          SELECT 1
          FROM task_coordination_request source_request
          JOIN execution execution
            ON execution.id = NEW.triage_execution_id
           AND execution.task_id = NEW.task_id
          JOIN review_range_report report
            ON report.report_artifact_id = NEW.report_artifact_id
           AND report.task_id = NEW.task_id
          WHERE source_request.id = NEW.request_id
            AND source_request.id = NEW.source_id
            AND source_request.task_id = NEW.task_id
            AND source_request.kind = 'review_findings'
            AND source_request.state = 'triaged'
            AND source_request.review_report_artifact_id = NEW.report_artifact_id
            AND source_request.authorization_version = NEW.triage_authorization_version
            AND execution.actor_kind = NEW.created_by_kind
            AND execution.actor_id = NEW.created_by_id
            AND NOT EXISTS (
                SELECT 1 FROM json_each(NEW.finding_ids_json) requested
                WHERE NOT EXISTS (
                    SELECT 1 FROM review_finding_triage finding_triage
                    JOIN review_finding finding
                      ON finding.id = finding_triage.finding_id
                     AND finding.task_id = NEW.task_id
                     AND finding.repo_id = report.repo_id
                    WHERE finding_triage.finding_id = requested.value
                      AND finding_triage.request_id = NEW.request_id
                      AND finding_triage.task_id = NEW.task_id
                      AND finding_triage.report_artifact_id = NEW.report_artifact_id
                      AND finding_triage.execution_id = NEW.triage_execution_id
                      AND finding_triage.authorization_version
                          = NEW.triage_authorization_version
                      AND finding_triage.disposition = 'correct'
                )
            )
      )
  )
BEGIN
    SELECT RAISE(ABORT, 'Review correction batch must bind its exact source, report, triage, scope, links and budget slot');
END;

CREATE TRIGGER review_correction_batch_immutable_update
BEFORE UPDATE ON review_correction_batch
BEGIN
    SELECT RAISE(ABORT, 'Review correction batch is immutable');
END;

CREATE TRIGGER review_correction_batch_immutable_delete
BEFORE DELETE ON review_correction_batch
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'Review correction batch is preserved outside Project teardown');
END;

INSERT INTO _v197_check SELECT NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check);
INSERT INTO _v197_check SELECT (SELECT integrity_check FROM pragma_integrity_check LIMIT 1) = 'ok';
DROP TABLE _v197_check;
INSERT INTO _migration(version, name, applied_at)
VALUES (197, 'expand_review_round_storage', strftime('%Y-%m-%dT%H:%M:%fZ','now'));
COMMIT;
PRAGMA legacy_alter_table = OFF;
PRAGMA foreign_keys = ON;
