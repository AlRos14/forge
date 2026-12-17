-- Mixed range triage: remember prior Human keep_open dispositions and admit
-- bounded correction batches without rewriting the one-round-per-report ledger.
--
-- All rows here are immutable evidence. A hold is only a hold-open disposition
-- over one exact immutable finding; it is never a waiver, resolution,
-- correction or permission. Existing V184/V191 rows and triggers are preserved.

PRAGMA foreign_keys = OFF;
BEGIN IMMEDIATE;
CREATE TEMP TABLE _v194_check(ok INTEGER NOT NULL CHECK(ok = 1));

CREATE TABLE review_finding_hold (
    id                       TEXT PRIMARY KEY,
    task_id                  TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    repo_id                  TEXT NOT NULL REFERENCES repo(id) ON DELETE RESTRICT,
    finding_id               TEXT NOT NULL REFERENCES review_finding(id) ON DELETE RESTRICT,
    finding_digest           TEXT NOT NULL CHECK (length(finding_digest) = 64),
    decision_id              TEXT NOT NULL REFERENCES human_decision_request(id) ON DELETE RESTRICT,
    decision_version         INTEGER NOT NULL CHECK (decision_version >= 1),
    source_request_id        TEXT NOT NULL REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    source_report_artifact_id TEXT NOT NULL
                                 REFERENCES review_range_report(report_artifact_id)
                                 ON DELETE RESTRICT,
    source_report_digest     TEXT NOT NULL CHECK (length(source_report_digest) = 64),
    authorization_version    INTEGER NOT NULL CHECK (authorization_version >= 1),
    team_digest              TEXT NOT NULL CHECK (length(team_digest) = 64),
    envelope_digest          TEXT NOT NULL CHECK (length(envelope_digest) = 64),
    review_policy_revision   INTEGER,
    review_policy_digest     TEXT,
    answered_by_user_id      TEXT NOT NULL REFERENCES user(id) ON DELETE RESTRICT,
    answered_at              TEXT NOT NULL,
    created_at               TEXT NOT NULL,
    UNIQUE (task_id, finding_id, finding_digest, decision_id),
    CHECK ((review_policy_revision IS NULL) = (review_policy_digest IS NULL)),
    CHECK (review_policy_digest IS NULL OR length(review_policy_digest) = 64)
);
CREATE INDEX idx_review_finding_hold_exact
    ON review_finding_hold(task_id, finding_id, finding_digest);
CREATE INDEX idx_review_finding_hold_decision
    ON review_finding_hold(decision_id);

-- One current-authority projection shared by the hold-use and correction-batch
-- guards. Every writer of derived authority must re-read this view inside its
-- BEGIN IMMEDIATE transaction; a service preflight is not proof at write time.
CREATE VIEW review_finding_hold_current_scope AS
SELECT coordination.task_id,
       task.project_id,
       coordination.authorization_version,
       coordination.team_digest,
       coordination.envelope_digest,
       policy.revision AS review_policy_revision,
       policy.digest AS review_policy_digest
FROM task_coordination coordination
JOIN task task
  ON task.id = coordination.task_id AND task.deleted_at IS NULL
JOIN task_dispatch dispatch
  ON dispatch.task_id = coordination.task_id AND dispatch.state = 'running'
JOIN task_lifecycle lifecycle
  ON lifecycle.task_id = coordination.task_id
 AND lifecycle.state IN ('ready', 'active', 'blocked', 'ready_to_merge')
LEFT JOIN task_review_policy_revision policy
  ON policy.task_id = coordination.task_id AND policy.state = 'current'
WHERE coordination.revoked_at IS NULL
  AND coordination.team_stale = 0
  AND coordination.mode != 'manual'
  AND coordination.coordinator_task_role_id IS NOT NULL
  AND coordination.coordinator_actor_kind IS NOT NULL
  AND coordination.coordinator_actor_id IS NOT NULL
  AND EXISTS (
      SELECT 1 FROM task_role role
      JOIN role_membership membership ON membership.task_role_id = role.id
      JOIN task_role_capability_configuration configuration ON configuration.task_role_id = role.id
      WHERE role.id = coordination.coordinator_task_role_id AND role.task_id = coordination.task_id
        AND membership.actor_kind = coordination.coordinator_actor_kind
        AND membership.actor_id = coordination.coordinator_actor_id AND membership.status = 'active'
        AND EXISTS (SELECT 1 FROM json_each(configuration.configuration_json, '$.capabilities')
                    WHERE type = 'text' AND value = 'orchestration')
  )
  AND COALESCE(json_extract(coordination.envelope_json,
                            '$.orchestrator_reviews_findings'), 0) = 1;

-- Exact frozen request fingerprint. `context` is stored as a JSON string by
-- real coordination briefs, so the inner json_extract decodes that string (and
-- also accepts a legacy object). NULL means the brief has no historical proof.
CREATE VIEW review_brief_historical_scope AS
SELECT request.id AS request_id,
       request.task_id,
       request.kind AS request_kind,
       request.authorization_version AS request_authorization_version,
       request.review_report_artifact_id,
       request.review_report_digest,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.authorization_version') AS context_authorization_version,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.task_version') AS context_task_version,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.team_digest') AS team_digest,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.envelope_digest') AS envelope_digest,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.review_report_artifact_id') AS context_review_report_artifact_id,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.review_report_digest') AS context_review_report_digest,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.human_decision_id') AS human_decision_id,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.resumes_request_id') AS resumes_request_id,
       json_extract(json_extract(request.brief_json, '$.context'),
                    '$.answered_option_id') AS answered_option_id
FROM task_coordination_request request;

-- A persisted triage may be recovered without another model turn, but its
-- exact range, repository-set pin, policy and coordinator must still be current
-- at the write. This also covers the first round, before any batch exists.
CREATE VIEW review_range_correction_request_current AS
SELECT request.id AS request_id, request.task_id, request.execution_id,
       request.authorization_version, report.report_artifact_id, report.repo_id,
       report.report_digest, coordination.coordinator_actor_kind,
       coordination.coordinator_actor_id
FROM task_coordination_request request
JOIN task task ON task.id = request.task_id AND task.deleted_at IS NULL
JOIN task_coordination coordination ON coordination.task_id = request.task_id
JOIN review_finding_hold_current_scope scope ON scope.task_id = request.task_id
JOIN review_brief_historical_scope frozen ON frozen.request_id = request.id
JOIN review_range_report report
  ON report.report_artifact_id = request.review_report_artifact_id
 AND report.task_id = request.task_id AND report.report_digest = request.review_report_digest
 AND report.execution_id = request.review_producer_execution_id
JOIN review_checkpoint checkpoint
  ON checkpoint.id = report.checkpoint_id AND checkpoint.task_id = report.task_id
 AND checkpoint.repo_id = report.repo_id AND checkpoint.state = 'reviewed'
JOIN review_range range
  ON range.id = report.range_id AND range.task_id = report.task_id
 AND range.repo_id = report.repo_id AND checkpoint.range_id = range.id
JOIN task_repository_set_revision revision
  ON revision.task_id = request.task_id AND revision.state = 'current'
 AND revision.revision = range.repository_set_revision
JOIN task_repository_set_revision_repo repository
  ON repository.task_id = revision.task_id AND repository.revision = revision.revision
 AND repository.repo_id = report.repo_id AND repository.role IN ('primary', 'affected')
JOIN execution coordinator
  ON coordinator.id = request.execution_id AND coordinator.task_id = request.task_id
 AND coordinator.actor_kind = coordination.coordinator_actor_kind
 AND coordinator.actor_id = coordination.coordinator_actor_id
LEFT JOIN task_review_policy_revision policy
  ON policy.task_id = request.task_id AND policy.revision = checkpoint.policy_revision
WHERE request.kind = 'review_findings' AND request.state IN ('running', 'uncertain', 'triaged')
  AND report.verdict = 'request_changes'
  AND request.authorization_version = scope.authorization_version
  AND frozen.context_authorization_version = request.authorization_version
  AND frozen.team_digest = scope.team_digest AND frozen.envelope_digest = scope.envelope_digest
  AND (frozen.context_task_version IS NULL OR frozen.context_task_version = task.version)
  AND ((scope.review_policy_revision IS NULL AND checkpoint.policy_revision IS NULL)
       OR (policy.revision = scope.review_policy_revision AND policy.digest = scope.review_policy_digest))
  AND range.head_commit = (
      SELECT integration.target_after_sha FROM work_unit_repository_integration integration
      WHERE integration.task_id = request.task_id AND integration.repo_id = report.repo_id
        AND integration.outcome = 'success'
      ORDER BY integration.started_at DESC, integration.id DESC LIMIT 1
  )
  AND NOT EXISTS (
      SELECT 1 FROM review_checkpoint newer
      WHERE newer.range_id = checkpoint.range_id AND newer.attempt > checkpoint.attempt
        AND newer.state = 'reviewed'
  );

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

-- Current validity of one keep_open hold: exact historical Decision/source
-- request/report/finding/fingerprint, current authority, current policy and no
-- newer correct Human answer or resolution. Service readers and both write
-- guards must use this view instead of re-deriving authority.
CREATE VIEW review_finding_hold_current AS
SELECT hold.*
FROM review_finding_hold hold
JOIN task task
  ON task.id = hold.task_id AND task.deleted_at IS NULL
JOIN review_finding_hold_current_scope scope
  ON scope.task_id = hold.task_id
 AND scope.authorization_version = hold.authorization_version
 AND scope.team_digest = hold.team_digest
 AND scope.envelope_digest = hold.envelope_digest
JOIN review_finding finding
  ON finding.id = hold.finding_id AND finding.task_id = hold.task_id
 AND finding.repo_id = hold.repo_id AND finding.digest = hold.finding_digest
JOIN human_decision_request decision
  ON decision.id = hold.decision_id AND decision.task_id = hold.task_id
JOIN task_coordination_request source
  ON source.id = hold.source_request_id AND source.task_id = hold.task_id
JOIN review_range_report source_report
  ON source_report.report_artifact_id = hold.source_report_artifact_id
 AND source_report.task_id = hold.task_id
 AND source_report.repo_id = hold.repo_id
 AND source_report.report_digest = hold.source_report_digest
JOIN review_finding_triage source_triage
  ON source_triage.finding_id = hold.finding_id
 AND source_triage.request_id = hold.source_request_id
 AND source_triage.task_id = hold.task_id
 AND source_triage.report_artifact_id = hold.source_report_artifact_id
 AND source_triage.authorization_version = hold.authorization_version
 AND source_triage.disposition = 'human'
JOIN review_checkpoint source_checkpoint
  ON source_checkpoint.id = source_report.checkpoint_id
 AND source_checkpoint.task_id = hold.task_id
 AND source_checkpoint.repo_id = hold.repo_id
LEFT JOIN task_review_policy_revision source_policy
  ON source_policy.task_id = hold.task_id
 AND source_policy.revision = source_checkpoint.policy_revision
LEFT JOIN review_brief_historical_scope resume_scope
  ON resume_scope.request_id = decision.resume_request_id
 AND resume_scope.task_id = hold.task_id
LEFT JOIN review_brief_historical_scope source_scope
  ON source_scope.request_id = hold.source_request_id
 AND source_scope.task_id = hold.task_id
WHERE decision.state = 'answered'
  AND decision.answered_option_id = 'keep_open'
  AND decision.source_kind = 'coordination_request'
  AND decision.source_id = hold.source_request_id
  AND decision.authorization_version = hold.authorization_version
  AND decision.answered_by_user_id = hold.answered_by_user_id
  AND decision.answered_at = hold.answered_at
  AND decision.version >= hold.decision_version
  AND json_extract(decision.resume_binding_json, '$.request_id') = hold.source_request_id
  AND json_extract(decision.resume_binding_json, '$.request_kind') = 'review_findings'
  AND json_extract(decision.resume_binding_json, '$.authorization_version') = hold.authorization_version
  AND json_extract(decision.resume_binding_json, '$.source_subject.kind') = 'commit_range'
  AND json_extract(decision.resume_binding_json, '$.source_subject.review_report_artifact_id')
      = hold.source_report_artifact_id
  AND json_extract(decision.resume_binding_json, '$.source_subject.report_digest')
      = hold.source_report_digest
  AND EXISTS (
      SELECT 1 FROM json_each(json_extract(decision.resume_binding_json,
                                           '$.source_subject.human_finding_ids')) held
      WHERE held.value = hold.finding_id
  )
  AND source.kind = 'review_findings' AND source.state = 'triaged'
  AND source.review_report_artifact_id = hold.source_report_artifact_id
  AND source.review_report_digest = hold.source_report_digest
  AND source.authorization_version = hold.authorization_version
  AND (
      (hold.review_policy_revision IS NULL AND hold.review_policy_digest IS NULL)
      OR (source_policy.revision = hold.review_policy_revision
          AND source_policy.digest = hold.review_policy_digest)
  )
  -- Historical team/envelope/task proof comes only from the exact frozen
  -- resume brief, falling back to the exact frozen source brief. It is never
  -- copied from current coordination, and any mismatch fails closed.
  AND (
      (resume_scope.team_digest IS NOT NULL
       AND resume_scope.envelope_digest IS NOT NULL
       AND resume_scope.team_digest = hold.team_digest
       AND resume_scope.envelope_digest = hold.envelope_digest
       AND resume_scope.context_authorization_version = hold.authorization_version
       AND resume_scope.human_decision_id = decision.id
       AND resume_scope.resumes_request_id = hold.source_request_id
       AND resume_scope.answered_option_id = 'keep_open'
       AND (resume_scope.context_task_version IS NULL
            OR resume_scope.context_task_version = task.version))
      OR
      ((resume_scope.team_digest IS NULL OR resume_scope.envelope_digest IS NULL)
       AND source_scope.team_digest = hold.team_digest
       AND source_scope.envelope_digest = hold.envelope_digest
       AND source_scope.context_authorization_version = hold.authorization_version
       AND source_scope.context_review_report_artifact_id = hold.source_report_artifact_id
       AND source_scope.context_review_report_digest = hold.source_report_digest
       AND (source_scope.context_task_version IS NULL
            OR source_scope.context_task_version = task.version))
  )
  AND (
      (hold.review_policy_revision IS NULL
       AND scope.review_policy_revision IS NULL
       AND scope.review_policy_digest IS NULL)
      OR (scope.review_policy_revision = hold.review_policy_revision
          AND scope.review_policy_digest = hold.review_policy_digest)
  )
  AND EXISTS (
      SELECT 1 FROM project_member member
      WHERE member.project_id = task.project_id
        AND member.user_id = hold.answered_by_user_id
        AND member.role IN ('owner', 'admin')
  )
  AND EXISTS (
      SELECT 1 FROM task_repository_set_revision revision
      JOIN task_repository_set_revision_repo repo
        ON repo.task_id = revision.task_id AND repo.revision = revision.revision
      WHERE revision.task_id = hold.task_id AND revision.state = 'current'
        AND repo.repo_id = hold.repo_id
        AND repo.role IN ('primary', 'affected')
  )
  AND NOT EXISTS (
      SELECT 1 FROM review_finding_resolution resolution
      WHERE resolution.finding_id = hold.finding_id
  )
  AND NOT EXISTS (
      SELECT 1 FROM human_decision_request newer
      JOIN task_coordination_request newer_request
        ON newer_request.id = newer.source_id
       AND newer_request.task_id = newer.task_id
      WHERE newer.task_id = hold.task_id
        AND newer.state = 'answered'
        AND newer.answered_option_id = 'correct'
        AND newer.source_kind = 'coordination_request'
        AND newer_request.kind = 'review_findings'
        AND newer.authorization_version = hold.authorization_version
        AND newer.id != hold.decision_id
        AND newer.answered_at >= hold.answered_at
        AND (
            EXISTS (
                SELECT 1 FROM json_each(json_extract(newer.resume_binding_json,
                                                     '$.source_subject.human_finding_ids')) named
                WHERE named.value = hold.finding_id
            )
            OR EXISTS (
                SELECT 1 FROM json_each(json_extract(newer.resume_binding_json,
                                                     '$.source_subject.correct_finding_ids')) named
                WHERE named.value = hold.finding_id
            )
        )
  );

CREATE TRIGGER review_finding_hold_insert_guard
BEFORE INSERT ON review_finding_hold
WHEN NOT EXISTS (
    SELECT 1
    FROM human_decision_request decision
    JOIN task_coordination_request request
      ON request.id = NEW.source_request_id AND request.task_id = NEW.task_id
    JOIN review_range_report report
      ON report.report_artifact_id = NEW.source_report_artifact_id
     AND report.task_id = NEW.task_id AND report.repo_id = NEW.repo_id
     AND report.report_digest = NEW.source_report_digest
    JOIN review_finding finding
      ON finding.id = NEW.finding_id AND finding.task_id = NEW.task_id
     AND finding.repo_id = NEW.repo_id AND finding.digest = NEW.finding_digest
    JOIN review_finding_triage triage
      ON triage.finding_id = NEW.finding_id
     AND triage.request_id = NEW.source_request_id
     AND triage.task_id = NEW.task_id
     AND triage.report_artifact_id = NEW.source_report_artifact_id
     AND triage.authorization_version = NEW.authorization_version
     AND triage.disposition = 'human'
    JOIN user answerer ON answerer.id = NEW.answered_by_user_id
    WHERE decision.id = NEW.decision_id AND decision.task_id = NEW.task_id
      AND decision.state = 'answered'
      AND decision.answered_option_id = 'keep_open'
      AND decision.answered_by_user_id = NEW.answered_by_user_id
      AND decision.answered_at = NEW.answered_at
      AND decision.version >= NEW.decision_version
      AND decision.source_kind = 'coordination_request'
      AND decision.source_id = NEW.source_request_id
      AND decision.authorization_version = NEW.authorization_version
      AND request.kind = 'review_findings' AND request.state = 'triaged'
      AND request.review_report_artifact_id = NEW.source_report_artifact_id
      AND request.review_report_digest = NEW.source_report_digest
      AND request.authorization_version = NEW.authorization_version
      AND json_extract(decision.resume_binding_json, '$.request_id') = NEW.source_request_id
      AND json_extract(decision.resume_binding_json, '$.request_kind') = 'review_findings'
      AND json_extract(decision.resume_binding_json, '$.authorization_version') = NEW.authorization_version
      AND json_extract(decision.resume_binding_json, '$.source_subject.kind') = 'commit_range'
      AND json_extract(decision.resume_binding_json, '$.source_subject.review_report_artifact_id')
          = NEW.source_report_artifact_id
      AND json_extract(decision.resume_binding_json, '$.source_subject.report_digest')
          = NEW.source_report_digest
      AND EXISTS (
          SELECT 1 FROM json_each(json_extract(decision.resume_binding_json,
                                               '$.source_subject.human_finding_ids')) held
          WHERE held.value = NEW.finding_id
      )
)
BEGIN
    SELECT RAISE(ABORT, 'Review finding hold must bind its exact keep_open decision, triage and finding');
END;

CREATE TRIGGER review_finding_hold_immutable_update
BEFORE UPDATE ON review_finding_hold
BEGIN
    SELECT RAISE(ABORT, 'Review finding hold is immutable');
END;

CREATE TRIGGER review_finding_hold_immutable_delete
BEFORE DELETE ON review_finding_hold
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'Review finding hold is preserved outside Project teardown');
END;

CREATE TABLE review_finding_hold_use (
    id                      TEXT PRIMARY KEY,
    hold_id                 TEXT NOT NULL REFERENCES review_finding_hold(id) ON DELETE RESTRICT,
    task_id                 TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    request_id              TEXT NOT NULL REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    report_artifact_id      TEXT NOT NULL
                                REFERENCES review_range_report(report_artifact_id)
                                ON DELETE RESTRICT,
    execution_id            TEXT NOT NULL REFERENCES execution(id) ON DELETE RESTRICT,
    authorization_version   INTEGER NOT NULL CHECK (authorization_version >= 1),
    finding_id              TEXT NOT NULL REFERENCES review_finding(id) ON DELETE RESTRICT,
    created_at              TEXT NOT NULL,
    UNIQUE (request_id, finding_id)
);
CREATE INDEX idx_review_finding_hold_use_hold ON review_finding_hold_use(hold_id);

CREATE TRIGGER review_finding_hold_use_insert_guard
BEFORE INSERT ON review_finding_hold_use
WHEN NOT EXISTS (
    SELECT 1
    FROM review_finding_hold_current current_hold
    JOIN task_coordination_request request
      ON request.id = NEW.request_id AND request.task_id = NEW.task_id
    JOIN review_range_report report
      ON report.report_artifact_id = NEW.report_artifact_id
     AND report.task_id = NEW.task_id
     AND report.repo_id = current_hold.repo_id
     AND report.report_digest = request.review_report_digest
    JOIN review_finding_triage triage
      ON triage.finding_id = NEW.finding_id
     AND triage.request_id = NEW.request_id
     AND triage.task_id = NEW.task_id
     AND triage.report_artifact_id = NEW.report_artifact_id
     AND triage.execution_id = NEW.execution_id
     AND triage.authorization_version = NEW.authorization_version
     AND triage.disposition = 'human'
    JOIN review_finding finding
      ON finding.id = NEW.finding_id AND finding.task_id = NEW.task_id
     AND finding.repo_id = report.repo_id
     AND finding.digest = current_hold.finding_digest
    WHERE current_hold.id = NEW.hold_id
      AND current_hold.task_id = NEW.task_id
      AND current_hold.finding_id = NEW.finding_id
      AND current_hold.authorization_version = NEW.authorization_version
      AND request.kind = 'review_findings'
      AND request.review_report_artifact_id = NEW.report_artifact_id
      AND request.execution_id = NEW.execution_id
      AND request.authorization_version = NEW.authorization_version
      AND request.state IN ('running', 'uncertain', 'triaged')
)
BEGIN
    SELECT RAISE(ABORT, 'Review finding hold use requires a current valid hold and exact target triage');
END;

CREATE TRIGGER review_finding_hold_use_immutable_update
BEFORE UPDATE ON review_finding_hold_use
BEGIN
    SELECT RAISE(ABORT, 'Review finding hold use is immutable');
END;

CREATE TRIGGER review_finding_hold_use_immutable_delete
BEFORE DELETE ON review_finding_hold_use
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'Review finding hold use is preserved outside Project teardown');
END;

-- Every correction batch consumes one normal rework slot. The view includes
-- the historical one-round-per-report ledger and the recheck reservation.
CREATE VIEW task_rework_consumption AS
SELECT task_id, COUNT(*) AS consumed
FROM (
    SELECT task_id FROM task_rework_receipt
    UNION ALL
    SELECT task_id FROM review_rework_round
    UNION ALL
    SELECT task_id FROM review_correction_batch
    UNION ALL
    SELECT triage.task_id
    FROM task_review_triage triage
    WHERE triage.disposition = 'recheck'
       OR EXISTS (
           SELECT 1 FROM review_finding_triage finding_triage
           WHERE finding_triage.report_artifact_id = triage.review_report_artifact_id
             AND finding_triage.disposition = 'recheck'
       )
)
GROUP BY task_id;

CREATE TABLE review_correction_batch (
    id                              TEXT PRIMARY KEY,
    task_id                         TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    report_artifact_id              TEXT NOT NULL
                                        REFERENCES review_range_report(report_artifact_id)
                                        ON DELETE RESTRICT,
    request_id                      TEXT NOT NULL
                                        REFERENCES task_coordination_request(id)
                                        ON DELETE RESTRICT,
    round                           INTEGER NOT NULL CHECK (round BETWEEN 1 AND 8),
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
  OR NOT EXISTS (
      SELECT 1 FROM review_range_correction_request_current current_source
      WHERE current_source.request_id = NEW.request_id
        AND current_source.task_id = NEW.task_id
        AND current_source.report_artifact_id = NEW.report_artifact_id
        AND current_source.execution_id = NEW.triage_execution_id
        AND current_source.authorization_version = NEW.triage_authorization_version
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
      )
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

INSERT INTO _v194_check SELECT NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check);
INSERT INTO _v194_check SELECT (SELECT integrity_check FROM pragma_integrity_check LIMIT 1) = 'ok';
DROP TABLE _v194_check;
INSERT INTO _migration(version, name, applied_at)
VALUES (194, 'review_mixed_triage_holds_and_batches', strftime('%Y-%m-%dT%H:%M:%fZ','now'));
COMMIT;
PRAGMA foreign_keys = ON;
