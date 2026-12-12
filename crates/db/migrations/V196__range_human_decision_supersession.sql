-- Durable reconciliation of redundant open commit-range Human questions.
--
-- Successive exact range ReviewReports can carry the same unresolved
-- Human-routed finding IDs and digests. A newer report/triage raises a new open
-- question; the older open question is then redundant and may be superseded by
-- the exact current replacement. This ledger is immutable provenance. It never
-- answers a question, creates correction work, or consumes a coordination turn
-- or rework round.
PRAGMA foreign_keys = OFF;
BEGIN IMMEDIATE;
CREATE TEMP TABLE _v196_check(ok INTEGER NOT NULL CHECK(ok = 1));

CREATE TABLE range_human_decision_supersession (
    id                                  TEXT PRIMARY KEY,
    task_id                             TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    superseded_decision_id              TEXT NOT NULL UNIQUE
                                            REFERENCES human_decision_request(id) ON DELETE RESTRICT,
    superseded_decision_version         INTEGER NOT NULL CHECK (superseded_decision_version >= 1),
    superseded_request_id               TEXT NOT NULL
                                            REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    superseded_report_artifact_id       TEXT NOT NULL
                                            REFERENCES review_range_report(report_artifact_id)
                                            ON DELETE RESTRICT,
    superseded_report_digest            TEXT NOT NULL
                                            CHECK (length(trim(superseded_report_digest)) > 0),
    replacement_decision_id             TEXT NOT NULL
                                            REFERENCES human_decision_request(id) ON DELETE RESTRICT,
    replacement_request_id              TEXT NOT NULL
                                            REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    replacement_report_artifact_id      TEXT NOT NULL
                                            REFERENCES review_range_report(report_artifact_id)
                                            ON DELETE RESTRICT,
    replacement_report_digest           TEXT NOT NULL
                                            CHECK (length(trim(replacement_report_digest)) > 0),
    authorization_version               INTEGER NOT NULL CHECK (authorization_version >= 1),
    task_version                        INTEGER NOT NULL CHECK (task_version >= 1),
    team_digest                         TEXT NOT NULL CHECK (length(team_digest) = 64),
    envelope_digest                     TEXT NOT NULL CHECK (length(envelope_digest) = 64),
    review_policy_revision              INTEGER,
    review_policy_digest                TEXT,
    repository_set_revision             INTEGER NOT NULL CHECK (repository_set_revision >= 1),
    repo_id                             TEXT NOT NULL REFERENCES repo(id) ON DELETE RESTRICT,
    superseded_human_finding_ids_json   TEXT NOT NULL
                                            CHECK (json_valid(superseded_human_finding_ids_json)
                                                   AND json_type(superseded_human_finding_ids_json) = 'array'
                                                   AND json_array_length(superseded_human_finding_ids_json) BETWEEN 1 AND 256),
    superseded_human_finding_digests_json TEXT NOT NULL
                                            CHECK (json_valid(superseded_human_finding_digests_json)
                                                   AND json_type(superseded_human_finding_digests_json) = 'array'
                                                   AND json_array_length(superseded_human_finding_digests_json)
                                                       = json_array_length(superseded_human_finding_ids_json)),
    superseded_correct_finding_ids_json TEXT NOT NULL
                                            CHECK (json_valid(superseded_correct_finding_ids_json)
                                                   AND json_type(superseded_correct_finding_ids_json) = 'array'
                                                   AND json_array_length(superseded_correct_finding_ids_json) <= 256),
    superseded_correct_finding_digests_json TEXT NOT NULL
                                            CHECK (json_valid(superseded_correct_finding_digests_json)
                                                   AND json_type(superseded_correct_finding_digests_json) = 'array'
                                                   AND json_array_length(superseded_correct_finding_digests_json)
                                                       = json_array_length(superseded_correct_finding_ids_json)),
    replacement_human_finding_ids_json  TEXT NOT NULL
                                            CHECK (json_valid(replacement_human_finding_ids_json)
                                                   AND json_type(replacement_human_finding_ids_json) = 'array'
                                                   AND json_array_length(replacement_human_finding_ids_json) BETWEEN 1 AND 256),
    replacement_human_finding_digests_json TEXT NOT NULL
                                            CHECK (json_valid(replacement_human_finding_digests_json)
                                                   AND json_type(replacement_human_finding_digests_json) = 'array'
                                                   AND json_array_length(replacement_human_finding_digests_json)
                                                       = json_array_length(replacement_human_finding_ids_json)),
    replacement_correct_finding_ids_json TEXT NOT NULL
                                            CHECK (json_valid(replacement_correct_finding_ids_json)
                                                   AND json_type(replacement_correct_finding_ids_json) = 'array'
                                                   AND json_array_length(replacement_correct_finding_ids_json) <= 256),
    replacement_correct_finding_digests_json TEXT NOT NULL
                                            CHECK (json_valid(replacement_correct_finding_digests_json)
                                                   AND json_type(replacement_correct_finding_digests_json) = 'array'
                                                   AND json_array_length(replacement_correct_finding_digests_json)
                                                       = json_array_length(replacement_correct_finding_ids_json)),
    superseded_options_json             TEXT NOT NULL
                                            CHECK (json_valid(superseded_options_json)
                                                   AND json_type(superseded_options_json) = 'array'),
    replacement_options_json            TEXT NOT NULL
                                            CHECK (json_valid(replacement_options_json)
                                                   AND json_type(replacement_options_json) = 'array'),
    created_at                          TEXT NOT NULL,
    CHECK (superseded_decision_id <> replacement_decision_id),
    CHECK ((review_policy_revision IS NULL) = (review_policy_digest IS NULL)),
    CHECK (review_policy_digest IS NULL OR length(review_policy_digest) = 64)
);
CREATE INDEX idx_range_human_decision_supersession_replacement
    ON range_human_decision_supersession(replacement_decision_id, created_at, id);
CREATE INDEX idx_range_human_decision_supersession_task
    ON range_human_decision_supersession(task_id, created_at DESC, id);

CREATE TRIGGER range_human_decision_supersession_insert_guard
BEFORE INSERT ON range_human_decision_supersession
WHEN NOT EXISTS (
    SELECT 1
    FROM human_decision_request superseded
    JOIN human_decision_request replacement
      ON replacement.id = NEW.replacement_decision_id
     AND replacement.task_id = NEW.task_id
    JOIN task task
      ON task.id = NEW.task_id AND task.deleted_at IS NULL
     AND task.version = NEW.task_version
    JOIN task_coordination_request superseded_request
      ON superseded_request.id = NEW.superseded_request_id
     AND superseded_request.task_id = NEW.task_id
    JOIN task_coordination_request replacement_request
      ON replacement_request.id = NEW.replacement_request_id
     AND replacement_request.task_id = NEW.task_id
    JOIN review_range_report superseded_report
      ON superseded_report.report_artifact_id = NEW.superseded_report_artifact_id
     AND superseded_report.task_id = NEW.task_id
     AND superseded_report.repo_id = NEW.repo_id
     AND superseded_report.report_digest = NEW.superseded_report_digest
    JOIN review_range_report replacement_report
      ON replacement_report.report_artifact_id = NEW.replacement_report_artifact_id
     AND replacement_report.task_id = NEW.task_id
     AND replacement_report.repo_id = NEW.repo_id
     AND replacement_report.report_digest = NEW.replacement_report_digest
    JOIN review_range superseded_range
      ON superseded_range.id = superseded_report.range_id
     AND superseded_range.task_id = NEW.task_id
     AND superseded_range.repo_id = NEW.repo_id
     AND superseded_range.repository_set_revision = NEW.repository_set_revision
    JOIN review_range replacement_range
      ON replacement_range.id = replacement_report.range_id
     AND replacement_range.task_id = NEW.task_id
     AND replacement_range.repo_id = NEW.repo_id
     AND replacement_range.repository_set_revision = NEW.repository_set_revision
    JOIN review_checkpoint superseded_checkpoint
      ON superseded_checkpoint.id = superseded_report.checkpoint_id
     AND superseded_checkpoint.task_id = NEW.task_id
     AND superseded_checkpoint.repo_id = NEW.repo_id
     AND superseded_checkpoint.policy_revision = NEW.review_policy_revision
    JOIN review_checkpoint replacement_checkpoint
      ON replacement_checkpoint.id = replacement_report.checkpoint_id
     AND replacement_checkpoint.task_id = NEW.task_id
     AND replacement_checkpoint.repo_id = NEW.repo_id
     AND replacement_checkpoint.policy_revision = NEW.review_policy_revision
    JOIN review_brief_historical_scope superseded_scope
      ON superseded_scope.request_id = superseded_request.id
     AND superseded_scope.task_id = NEW.task_id
    JOIN review_brief_historical_scope replacement_scope
      ON replacement_scope.request_id = replacement_request.id
     AND replacement_scope.task_id = NEW.task_id
    JOIN task_coordination coordination
      ON coordination.task_id = NEW.task_id
    JOIN execution superseded_execution
      ON superseded_execution.id = superseded_request.execution_id
     AND superseded_execution.task_id = NEW.task_id
     AND superseded_execution.actor_kind = coordination.coordinator_actor_kind
     AND superseded_execution.actor_id = coordination.coordinator_actor_id
    JOIN execution replacement_execution
      ON replacement_execution.id = replacement_request.execution_id
     AND replacement_execution.task_id = NEW.task_id
     AND replacement_execution.actor_kind = coordination.coordinator_actor_kind
     AND replacement_execution.actor_id = coordination.coordinator_actor_id
    WHERE superseded.id = NEW.superseded_decision_id
      AND superseded.task_id = NEW.task_id
      AND superseded.state = 'open'
      AND superseded.version = NEW.superseded_decision_version
      AND superseded.resume_request_id IS NULL
      AND replacement.state = 'open'
      AND replacement.resume_request_id IS NULL
      AND superseded.source_kind = 'coordination_request'
      AND replacement.source_kind = 'coordination_request'
      AND superseded.source_id = NEW.superseded_request_id
      AND replacement.source_id = NEW.replacement_request_id
      AND superseded.authorization_version = NEW.authorization_version
      AND replacement.authorization_version = NEW.authorization_version
      AND superseded.options_json = NEW.superseded_options_json
      AND replacement.options_json = NEW.replacement_options_json
      AND superseded_request.kind = 'review_findings'
      AND replacement_request.kind = 'review_findings'
      AND superseded_request.state = 'triaged'
      AND replacement_request.state = 'triaged'
      AND superseded_request.review_producer_execution_id = superseded_report.execution_id
      AND replacement_request.review_producer_execution_id = replacement_report.execution_id
      AND NOT EXISTS (
          SELECT 1 FROM task_coordination_request resume
          WHERE resume.task_id = NEW.task_id
            AND resume.resumes_request_id IN
                (NEW.superseded_request_id, NEW.replacement_request_id)
      )
      AND superseded_request.authorization_version = NEW.authorization_version
      AND replacement_request.authorization_version = NEW.authorization_version
      AND superseded_request.review_report_artifact_id = NEW.superseded_report_artifact_id
      AND superseded_request.review_report_digest = NEW.superseded_report_digest
      AND replacement_request.review_report_artifact_id = NEW.replacement_report_artifact_id
      AND replacement_request.review_report_digest = NEW.replacement_report_digest
      AND superseded_scope.request_authorization_version = NEW.authorization_version
      AND replacement_scope.request_authorization_version = NEW.authorization_version
      AND superseded_scope.context_authorization_version = NEW.authorization_version
      AND replacement_scope.context_authorization_version = NEW.authorization_version
      AND superseded_scope.context_task_version
          = replacement_scope.context_task_version
      AND replacement_scope.context_task_version = NEW.task_version
      AND json_extract(superseded.resume_binding_json, '$.request_id')
          = superseded_request.id
      AND json_extract(replacement.resume_binding_json, '$.request_id')
          = replacement_request.id
      AND json_extract(superseded.resume_binding_json, '$.request_kind')
          = 'review_findings'
      AND json_extract(replacement.resume_binding_json, '$.request_kind')
          = 'review_findings'
      AND json_extract(superseded.resume_binding_json, '$.authorization_version')
          = NEW.authorization_version
      AND json_extract(replacement.resume_binding_json, '$.authorization_version')
          = NEW.authorization_version
      AND json_extract(superseded.resume_binding_json, '$.source_subject.kind')
          = 'commit_range'
      AND json_extract(replacement.resume_binding_json, '$.source_subject.kind')
          = 'commit_range'
      AND json_extract(superseded.resume_binding_json,
                       '$.source_subject.review_report_artifact_id')
          = NEW.superseded_report_artifact_id
      AND json_extract(replacement.resume_binding_json,
                       '$.source_subject.review_report_artifact_id')
          = NEW.replacement_report_artifact_id
      AND json_extract(superseded.resume_binding_json, '$.source_subject.report_digest')
          = NEW.superseded_report_digest
      AND json_extract(replacement.resume_binding_json, '$.source_subject.report_digest')
          = NEW.replacement_report_digest
      AND superseded_scope.team_digest = NEW.team_digest
      AND replacement_scope.team_digest = NEW.team_digest
      AND superseded_scope.envelope_digest = NEW.envelope_digest
      AND replacement_scope.envelope_digest = NEW.envelope_digest
      AND superseded_scope.context_review_report_artifact_id = NEW.superseded_report_artifact_id
      AND superseded_scope.context_review_report_digest = NEW.superseded_report_digest
      AND replacement_scope.context_review_report_artifact_id = NEW.replacement_report_artifact_id
      AND replacement_scope.context_review_report_digest = NEW.replacement_report_digest
      AND (superseded.created_at < replacement.created_at
           OR (superseded.created_at = replacement.created_at AND superseded.id < replacement.id))
      AND EXISTS (
          SELECT 1 FROM review_finding_hold_current_scope scope
          WHERE scope.task_id = NEW.task_id
            AND scope.authorization_version = NEW.authorization_version
            AND scope.team_digest = NEW.team_digest
            AND scope.envelope_digest = NEW.envelope_digest
            AND scope.review_policy_revision IS NEW.review_policy_revision
            AND scope.review_policy_digest IS NEW.review_policy_digest
      )
      AND EXISTS (
          SELECT 1 FROM task_review_policy_revision policy
          WHERE policy.task_id = NEW.task_id
            AND policy.revision = NEW.review_policy_revision
            AND policy.digest = NEW.review_policy_digest
            AND policy.state = 'current'
      )
      AND EXISTS (
          SELECT 1 FROM task_repository_set_revision revision
          JOIN task_repository_set_revision_repo repository
            ON repository.task_id = revision.task_id
           AND repository.revision = revision.revision
          WHERE revision.task_id = NEW.task_id AND revision.state = 'current'
            AND revision.revision = NEW.repository_set_revision
            AND repository.repo_id = NEW.repo_id
            AND repository.role IN ('primary', 'affected')
      )
      AND EXISTS (
          SELECT 1 FROM review_range_correction_request_current current
          WHERE current.request_id = NEW.replacement_request_id
            AND current.task_id = NEW.task_id
            AND current.report_artifact_id = NEW.replacement_report_artifact_id
            AND current.authorization_version = NEW.authorization_version
      )
      AND json(NEW.superseded_human_finding_ids_json)
          = json(COALESCE(json_extract(superseded.resume_binding_json,
                                       '$.source_subject.human_finding_ids'), '[]'))
      AND json(NEW.superseded_correct_finding_ids_json)
          = json(COALESCE(json_extract(superseded.resume_binding_json,
                                       '$.source_subject.correct_finding_ids'), '[]'))
      AND json(NEW.replacement_human_finding_ids_json)
          = json(COALESCE(json_extract(replacement.resume_binding_json,
                                       '$.source_subject.human_finding_ids'), '[]'))
      AND json(NEW.replacement_correct_finding_ids_json)
          = json(COALESCE(json_extract(replacement.resume_binding_json,
                                       '$.source_subject.correct_finding_ids'), '[]'))
      AND (SELECT COUNT(*) FROM json_each(json_extract(
               superseded.resume_binding_json,
               '$.source_subject.human_finding_digests')))
          = CASE WHEN json_type(superseded.resume_binding_json,
                                '$.source_subject.human_finding_digests') IS NULL
                 THEN 0
                 ELSE json_array_length(NEW.superseded_human_finding_ids_json)
            END
      AND NOT EXISTS (
          SELECT 1 FROM json_each(json_extract(
              superseded.resume_binding_json,
              '$.source_subject.human_finding_digests')) digest
          WHERE digest.type != 'text'
             OR NOT EXISTS (
                 SELECT 1 FROM json_each(NEW.superseded_human_finding_ids_json) bound
                 WHERE bound.value = digest.key
                   AND json_extract(NEW.superseded_human_finding_digests_json,
                                    '$[' || bound.key || ']') = digest.value
             )
      )
      AND (SELECT COUNT(*) FROM json_each(json_extract(
               replacement.resume_binding_json,
               '$.source_subject.human_finding_digests')))
          = CASE WHEN json_type(replacement.resume_binding_json,
                                '$.source_subject.human_finding_digests') IS NULL
                 THEN 0
                 ELSE json_array_length(NEW.replacement_human_finding_ids_json)
            END
      AND NOT EXISTS (
          SELECT 1 FROM json_each(json_extract(
              replacement.resume_binding_json,
              '$.source_subject.human_finding_digests')) digest
          WHERE digest.type != 'text'
             OR NOT EXISTS (
                 SELECT 1 FROM json_each(NEW.replacement_human_finding_ids_json) bound
                 WHERE bound.value = digest.key
                   AND json_extract(NEW.replacement_human_finding_digests_json,
                                    '$[' || bound.key || ']') = digest.value
             )
      )
      AND NOT EXISTS (
          SELECT 1 FROM json_each(NEW.superseded_options_json) old_option
          WHERE old_option.type != 'object'
             OR NOT EXISTS (
                 SELECT 1 FROM json_each(NEW.replacement_options_json) new_option
                 WHERE json_extract(new_option.value, '$.id')
                       = json_extract(old_option.value, '$.id')
                   AND json_extract(new_option.value, '$.label')
                       = json_extract(old_option.value, '$.label')
                   AND json_extract(new_option.value, '$.description')
                       = json_extract(old_option.value, '$.description')
                   AND json_extract(new_option.value, '$.consequence')
                       = json_extract(old_option.value, '$.consequence')
                   AND json_extract(new_option.value, '$.authority_effect')
                       = json_extract(old_option.value, '$.authority_effect')
             )
      )
      AND NOT EXISTS (
          SELECT 1 FROM json_each(NEW.replacement_options_json) new_option
          WHERE new_option.type != 'object'
             OR NOT EXISTS (
                 SELECT 1 FROM json_each(NEW.superseded_options_json) old_option
                 WHERE json_extract(old_option.value, '$.id')
                       = json_extract(new_option.value, '$.id')
                   AND json_extract(old_option.value, '$.label')
                       = json_extract(new_option.value, '$.label')
                   AND json_extract(old_option.value, '$.description')
                       = json_extract(new_option.value, '$.description')
                   AND json_extract(old_option.value, '$.consequence')
                       = json_extract(new_option.value, '$.consequence')
                   AND json_extract(old_option.value, '$.authority_effect')
                       = json_extract(new_option.value, '$.authority_effect')
             )
      )
      AND (SELECT COUNT(*) FROM json_each(NEW.superseded_human_finding_ids_json))
          = (SELECT COUNT(DISTINCT value) FROM json_each(NEW.superseded_human_finding_ids_json))
      AND (SELECT COUNT(*) FROM json_each(NEW.replacement_human_finding_ids_json))
          = (SELECT COUNT(DISTINCT value) FROM json_each(NEW.replacement_human_finding_ids_json))
      AND (SELECT COUNT(*) FROM json_each(NEW.superseded_correct_finding_ids_json))
          = (SELECT COUNT(DISTINCT value) FROM json_each(NEW.superseded_correct_finding_ids_json))
      AND (SELECT COUNT(*) FROM json_each(NEW.replacement_correct_finding_ids_json))
          = (SELECT COUNT(DISTINCT value) FROM json_each(NEW.replacement_correct_finding_ids_json))
      AND json_array_length(NEW.superseded_human_finding_ids_json)
          = json_array_length(NEW.replacement_human_finding_ids_json)
      AND json_array_length(NEW.superseded_human_finding_digests_json)
          = json_array_length(NEW.replacement_human_finding_digests_json)
      AND NOT EXISTS (
          SELECT 1 FROM json_each(NEW.superseded_human_finding_ids_json) bound
          WHERE bound.type != 'text'
             OR NOT EXISTS (
                 SELECT 1 FROM review_finding finding
                 WHERE finding.id = bound.value AND finding.task_id = NEW.task_id
                   AND finding.repo_id = NEW.repo_id
                   AND finding.digest = json_extract(
                       NEW.superseded_human_finding_digests_json,
                       '$[' || bound.key || ']')
             )
             OR NOT EXISTS (
                 SELECT 1 FROM json_each(NEW.replacement_human_finding_ids_json) covered
                 WHERE covered.value = bound.value
                   AND json_extract(NEW.replacement_human_finding_digests_json,
                                    '$[' || covered.key || ']')
                       = json_extract(NEW.superseded_human_finding_digests_json,
                                      '$[' || bound.key || ']')
             )
      )
      AND NOT EXISTS (
          SELECT 1 FROM json_each(NEW.replacement_human_finding_ids_json) bound
          WHERE bound.type != 'text'
             OR NOT EXISTS (
                 SELECT 1 FROM review_finding finding
                 WHERE finding.id = bound.value AND finding.task_id = NEW.task_id
                   AND finding.repo_id = NEW.repo_id
                   AND finding.digest = json_extract(
                       NEW.replacement_human_finding_digests_json,
                       '$[' || bound.key || ']')
             )
             OR NOT EXISTS (
                 SELECT 1 FROM json_each(NEW.superseded_human_finding_ids_json) original
                 WHERE original.value = bound.value
                   AND json_extract(NEW.superseded_human_finding_digests_json,
                                    '$[' || original.key || ']')
                       = json_extract(NEW.replacement_human_finding_digests_json,
                                      '$[' || bound.key || ']')
             )
      )
      AND NOT EXISTS (
          SELECT 1 FROM json_each(NEW.superseded_correct_finding_ids_json) bound
          WHERE bound.type != 'text'
             OR NOT EXISTS (
                 SELECT 1 FROM review_finding finding
                 WHERE finding.id = bound.value AND finding.task_id = NEW.task_id
                   AND finding.repo_id = NEW.repo_id
                   AND finding.digest = json_extract(
                       NEW.superseded_correct_finding_digests_json,
                       '$[' || bound.key || ']')
             )
             OR (
                 NOT EXISTS (
                     SELECT 1 FROM review_correction_link link
                     JOIN work_unit unit
                       ON unit.id = link.correction_work_unit_id
                      AND unit.task_id = link.task_id
                     WHERE link.task_id = NEW.task_id AND link.finding_id = bound.value
                       AND link.repo_id = NEW.repo_id
                       AND unit.status IN ('open', 'completed')
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM review_finding_resolution resolution
                     WHERE resolution.task_id = NEW.task_id
                       AND resolution.finding_id = bound.value
                       AND resolution.repo_id = NEW.repo_id
                 )
             )
      )
      AND NOT EXISTS (
          SELECT 1 FROM json_each(NEW.replacement_correct_finding_ids_json) bound
          WHERE bound.type != 'text'
             OR NOT EXISTS (
                 SELECT 1 FROM review_finding finding
                 WHERE finding.id = bound.value AND finding.task_id = NEW.task_id
                   AND finding.repo_id = NEW.repo_id
                   AND finding.digest = json_extract(
                       NEW.replacement_correct_finding_digests_json,
                       '$[' || bound.key || ']')
             )
      )
      AND NOT EXISTS (
          SELECT 1
          FROM human_decision_request newer
          JOIN task_coordination_request newer_request
            ON newer_request.id = newer.source_id
           AND newer_request.task_id = NEW.task_id
          JOIN review_range_report newer_report
            ON newer_report.report_artifact_id = newer_request.review_report_artifact_id
           AND newer_report.task_id = NEW.task_id
           AND newer_report.repo_id = NEW.repo_id
           AND newer_report.report_digest = newer_request.review_report_digest
          JOIN review_range newer_range
            ON newer_range.id = newer_report.range_id
           AND newer_range.task_id = NEW.task_id
           AND newer_range.repo_id = NEW.repo_id
           AND newer_range.repository_set_revision = NEW.repository_set_revision
          JOIN review_checkpoint newer_checkpoint
            ON newer_checkpoint.id = newer_report.checkpoint_id
           AND newer_checkpoint.task_id = NEW.task_id
           AND newer_checkpoint.repo_id = NEW.repo_id
           AND newer_checkpoint.policy_revision = NEW.review_policy_revision
          JOIN review_brief_historical_scope newer_scope
            ON newer_scope.request_id = newer_request.id
           AND newer_scope.task_id = NEW.task_id
          WHERE newer.task_id = NEW.task_id AND newer.state = 'open'
            AND newer.resume_request_id IS NULL
            AND newer.source_kind = 'coordination_request'
            AND newer.id != NEW.replacement_decision_id
            AND (newer.created_at > replacement.created_at
                 OR (newer.created_at = replacement.created_at
                     AND newer.id > replacement.id))
            AND newer.authorization_version = NEW.authorization_version
            AND newer_request.kind = 'review_findings'
            AND newer_request.state = 'triaged'
            AND newer_request.authorization_version = NEW.authorization_version
            AND newer_scope.request_authorization_version = NEW.authorization_version
            AND newer_scope.context_authorization_version = NEW.authorization_version
            AND newer_scope.context_task_version = replacement_scope.context_task_version
            AND newer_scope.team_digest = NEW.team_digest
            AND newer_scope.envelope_digest = NEW.envelope_digest
            AND json_extract(newer.resume_binding_json, '$.request_id')
                = newer_request.id
            AND json_extract(newer.resume_binding_json, '$.request_kind')
                = 'review_findings'
            AND json_extract(newer.resume_binding_json, '$.authorization_version')
                = NEW.authorization_version
            AND json_extract(newer.resume_binding_json, '$.source_subject.kind')
                = 'commit_range'
            AND json_extract(newer.resume_binding_json,
                             '$.source_subject.review_report_artifact_id')
                = newer_report.report_artifact_id
            AND json_extract(newer.resume_binding_json,
                             '$.source_subject.report_digest')
                = newer_report.report_digest
            AND NOT EXISTS (
                SELECT 1 FROM json_each(newer.options_json) newer_option
                WHERE newer_option.type != 'object'
                   OR NOT EXISTS (
                       SELECT 1 FROM json_each(NEW.replacement_options_json) replacement_option
                       WHERE json_extract(replacement_option.value, '$.id')
                             = json_extract(newer_option.value, '$.id')
                         AND json_extract(replacement_option.value, '$.label')
                             = json_extract(newer_option.value, '$.label')
                         AND json_extract(replacement_option.value, '$.description')
                             = json_extract(newer_option.value, '$.description')
                         AND json_extract(replacement_option.value, '$.consequence')
                             = json_extract(newer_option.value, '$.consequence')
                         AND json_extract(replacement_option.value, '$.authority_effect')
                             = json_extract(newer_option.value, '$.authority_effect')
                   )
            )
            AND NOT EXISTS (
                SELECT 1 FROM json_each(NEW.replacement_options_json) replacement_option
                WHERE replacement_option.type != 'object'
                   OR NOT EXISTS (
                       SELECT 1 FROM json_each(newer.options_json) newer_option
                       WHERE json_extract(newer_option.value, '$.id')
                             = json_extract(replacement_option.value, '$.id')
                         AND json_extract(newer_option.value, '$.label')
                             = json_extract(replacement_option.value, '$.label')
                         AND json_extract(newer_option.value, '$.description')
                             = json_extract(replacement_option.value, '$.description')
                         AND json_extract(newer_option.value, '$.consequence')
                             = json_extract(replacement_option.value, '$.consequence')
                         AND json_extract(newer_option.value, '$.authority_effect')
                             = json_extract(replacement_option.value, '$.authority_effect')
                   )
            )
            AND json_type(newer.resume_binding_json,
                          '$.source_subject.human_finding_ids') = 'array'
            AND json_array_length(json_extract(newer.resume_binding_json,
                                                '$.source_subject.human_finding_ids'))
                = json_array_length(NEW.superseded_human_finding_ids_json)
            AND (SELECT COUNT(DISTINCT value) FROM json_each(json_extract(
                     newer.resume_binding_json, '$.source_subject.human_finding_ids')))
                = json_array_length(NEW.superseded_human_finding_ids_json)
            AND NOT EXISTS (
                SELECT 1 FROM json_each(json_extract(newer.resume_binding_json,
                                        '$.source_subject.human_finding_ids')) newer_id
                WHERE newer_id.type != 'text' OR NOT EXISTS (
                    SELECT 1 FROM json_each(NEW.superseded_human_finding_ids_json) old_id
                    WHERE old_id.value = newer_id.value
                )
            )
            AND NOT EXISTS (
                SELECT 1 FROM json_each(NEW.superseded_human_finding_ids_json) old_id
                WHERE NOT EXISTS (
                    SELECT 1 FROM json_each(json_extract(newer.resume_binding_json,
                                            '$.source_subject.human_finding_ids')) newer_id
                    WHERE newer_id.value = old_id.value
                )
            )
            AND (SELECT COUNT(*) FROM json_each(json_extract(
                     newer.resume_binding_json,
                     '$.source_subject.human_finding_digests')))
                = CASE WHEN json_type(newer.resume_binding_json,
                                      '$.source_subject.human_finding_digests') IS NULL
                       THEN 0
                       ELSE json_array_length(NEW.superseded_human_finding_ids_json)
                  END
            AND NOT EXISTS (
                SELECT 1 FROM json_each(json_extract(
                    newer.resume_binding_json,
                    '$.source_subject.human_finding_digests')) digest
                WHERE digest.type != 'text'
                   OR NOT EXISTS (
                       SELECT 1 FROM json_each(NEW.superseded_human_finding_ids_json) bound
                       WHERE bound.value = digest.key
                         AND json_extract(NEW.superseded_human_finding_digests_json,
                                          '$[' || bound.key || ']') = digest.value
                   )
            )
            AND EXISTS (
                SELECT 1 FROM review_range_correction_request_current current
                WHERE current.request_id = newer_request.id
                  AND current.task_id = NEW.task_id
                  AND current.report_artifact_id = newer_report.report_artifact_id
                  AND current.authorization_version = NEW.authorization_version
            )
      )
)
BEGIN
    SELECT RAISE(ABORT, 'Range Human decision supersession must bind its exact current replacement and immutable finding evidence');
END;

CREATE TRIGGER range_human_decision_supersession_immutable_update
BEFORE UPDATE ON range_human_decision_supersession
BEGIN
    SELECT RAISE(ABORT, 'Range Human decision supersession is immutable');
END;

CREATE TRIGGER range_human_decision_supersession_immutable_delete
BEFORE DELETE ON range_human_decision_supersession
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'Range Human decision supersession is preserved outside Project teardown');
END;

INSERT INTO _v196_check SELECT NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check);
INSERT INTO _v196_check SELECT (SELECT integrity_check FROM pragma_integrity_check LIMIT 1) = 'ok';
DROP TABLE _v196_check;
INSERT INTO _migration(version, name, applied_at)
VALUES (196, 'range_human_decision_supersession', strftime('%Y-%m-%dT%H:%M:%fZ','now'));
COMMIT;
PRAGMA foreign_keys = ON;
