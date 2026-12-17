-- INV-016/018/030/038: an increased checkpoint allowance does not revoke an
-- exact Human correction answer. All other policy fields, current authority,
-- report/finding pins, independent review and consumed budgets remain binding.
-- No records or historical failures are rewritten by this migration.
CREATE VIEW review_policy_budget_extension AS
SELECT source.task_id, source.revision AS source_revision, source.digest AS source_digest,
       current.revision AS current_revision, current.digest AS current_digest
FROM task_review_policy_revision source
JOIN task_review_policy_revision current ON current.task_id = source.task_id
 AND current.state = 'current' AND current.revision > source.revision
WHERE json_type(source.policy_json, '$.max_checkpoints_per_repo') = 'integer'
  AND json_type(current.policy_json, '$.max_checkpoints_per_repo') = 'integer'
  AND json_extract(current.policy_json, '$.max_checkpoints_per_repo') >
      json_extract(source.policy_json, '$.max_checkpoints_per_repo')
  AND NOT EXISTS (
      SELECT fullkey, type, atom FROM json_tree(source.policy_json)
      WHERE path != '$' OR key IS NOT 'max_checkpoints_per_repo'
      EXCEPT SELECT fullkey, type, atom FROM json_tree(current.policy_json)
      WHERE path != '$' OR key IS NOT 'max_checkpoints_per_repo'
  )
  AND NOT EXISTS (
      SELECT fullkey, type, atom FROM json_tree(current.policy_json)
      WHERE path != '$' OR key IS NOT 'max_checkpoints_per_repo'
      EXCEPT SELECT fullkey, type, atom FROM json_tree(source.policy_json)
      WHERE path != '$' OR key IS NOT 'max_checkpoints_per_repo'
  );

DROP VIEW review_range_correction_human_source_current;
CREATE VIEW review_range_correction_human_source_current AS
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
       OR (policy.revision = scope.review_policy_revision AND policy.digest = scope.review_policy_digest)
       OR EXISTS (SELECT 1 FROM review_policy_budget_extension extension
           WHERE extension.task_id = request.task_id
             AND extension.source_revision = policy.revision
             AND extension.source_digest = policy.digest
             AND extension.current_revision = scope.review_policy_revision
             AND extension.current_digest = scope.review_policy_digest))
  AND NOT EXISTS (
      SELECT 1 FROM review_checkpoint newer
      WHERE newer.range_id = checkpoint.range_id AND newer.attempt > checkpoint.attempt
        AND newer.state = 'reviewed'
  );


DROP TRIGGER review_correction_batch_insert_guard;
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
          OR (NEW.source_kind = 'human_decision_correct' AND EXISTS (
              SELECT 1 FROM review_policy_budget_extension extension
              WHERE extension.task_id = NEW.task_id
                AND extension.source_revision = source_policy.revision
                AND extension.source_digest = source_policy.digest
                AND extension.current_revision = scope.review_policy_revision
                AND extension.current_digest = scope.review_policy_digest
          ))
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

-- This one historical failure is recoverable only for an exact saved Human
-- `correct` continuation across a strictly budget-only policy increase.
CREATE VIEW review_human_budget_extension_retry_source AS
SELECT q.id AS request_id, q.task_id
FROM task_coordination_request q
JOIN human_decision_request decision ON decision.id=q.source_subject_id
 AND decision.task_id=q.task_id AND decision.resume_request_id=q.id
 AND decision.source_id=q.resumes_request_id
JOIN review_range_correction_human_source_current source
 ON source.request_id=q.resumes_request_id AND source.task_id=q.task_id
 AND source.authorization_version=q.authorization_version
JOIN review_range_report report ON report.report_artifact_id=source.report_artifact_id
JOIN review_checkpoint checkpoint ON checkpoint.id=report.checkpoint_id
JOIN review_policy_budget_extension extension
 ON extension.task_id=q.task_id AND extension.source_revision=checkpoint.policy_revision
WHERE q.kind='human_decision_resume' AND q.state='failed'
 AND q.failure_code='review.correction_batch_rejected'
 AND decision.state='answered' AND decision.answered_option_id='correct'
 AND decision.source_kind='coordination_request'
 AND decision.authorization_version=q.authorization_version;

DROP TRIGGER task_coordination_effect_retry_guard;
CREATE TRIGGER task_coordination_effect_retry_guard
BEFORE INSERT ON task_coordination_effect_retry
WHEN NOT EXISTS (
    SELECT 1 FROM task_coordination_request q
    JOIN task t ON t.id=q.task_id AND t.deleted_at IS NULL
    JOIN task_coordination c ON c.task_id=t.id
    JOIN task_autonomy_limits l ON l.task_id=t.id
    JOIN execution e ON e.id=q.execution_id AND e.task_id=t.id
    JOIN task_coordination_request source_request
      ON source_request.id=CASE WHEN q.kind='human_decision_resume'
        THEN q.resumes_request_id ELSE q.id END
     AND source_request.task_id=q.task_id AND source_request.kind='review_findings'
    LEFT JOIN human_decision_request decision
      ON decision.id=q.source_subject_id AND decision.task_id=q.task_id
     AND decision.resume_request_id=q.id AND decision.source_id=q.resumes_request_id
    JOIN review_range_report report ON report.report_artifact_id=source_request.review_report_artifact_id
      AND report.task_id=q.task_id AND report.report_digest=source_request.review_report_digest
    JOIN project_member m ON m.project_id=t.project_id AND m.user_id=NEW.requested_by
    JOIN user u ON u.id=m.user_id
    LEFT JOIN task_review_coordination_source_current source
      ON source.task_id=q.task_id AND source.report_id=source_request.review_report_artifact_id
     AND source.report_digest=source_request.review_report_digest
     AND source.producer_execution_id=source_request.review_producer_execution_id
     AND source.authorization_version=q.authorization_version
    LEFT JOIN review_range_correction_human_source_current human_source
      ON human_source.request_id=source_request.id AND human_source.task_id=q.task_id
     AND human_source.authorization_version=q.authorization_version
    WHERE q.id=NEW.request_id AND q.task_id=NEW.task_id
      AND ((q.kind='review_findings' AND source.task_id IS NOT NULL)
        OR (q.kind='human_decision_resume' AND human_source.request_id IS NOT NULL))
      AND q.kind IN ('review_findings','human_decision_resume') AND q.state='failed'
      AND q.version=NEW.failed_request_version AND t.version=NEW.task_version
      AND c.authorization_version=NEW.authorization_version
      AND q.authorization_version=c.authorization_version AND q.mode=c.mode
      AND c.revoked_at IS NULL AND c.team_stale=0 AND c.mode!='manual'
      AND l.version=NEW.limits_version
      AND COALESCE((SELECT consumed FROM task_rework_consumption WHERE task_id=t.id),0) < l.max_rework_rounds
      AND e.id=NEW.execution_id AND e.status='completed' AND e.summary=NEW.output_json
      AND ((q.kind='review_findings' AND json_extract(NEW.output_json,'$.schema_version')=3)
        OR (q.kind='human_decision_resume'
          AND json_extract(NEW.output_json,'$.schema_version')=2
          AND q.source_subject_kind='human_decision'
          AND decision.state='answered' AND decision.source_kind='coordination_request'
          AND decision.authorization_version=q.authorization_version
          AND decision.answered_by_user_id IS NOT NULL AND decision.answered_at IS NOT NULL
          AND decision.answered_option_id IN ('correct','keep_open')
          AND json_extract(NEW.output_json,'$.human_decision_id')=decision.id
          AND json_extract(NEW.output_json,'$.resumes_request_id')=source_request.id
          AND json_extract(NEW.output_json,'$.answered_option_id')=decision.answered_option_id
          AND json_extract(NEW.output_json,'$.range_review.decision')=decision.answered_option_id
          AND json_extract(NEW.output_json,'$.range_review.review_report_artifact_id')=report.report_artifact_id
          AND json_extract(NEW.output_json,'$.range_review.report_digest')=report.report_digest
          AND source_request.state='triaged'
          AND source_request.authorization_version=q.authorization_version))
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
      AND ((q.kind='human_decision_resume' AND q.failure_code='review_correction_owner_active')
        OR EXISTS (SELECT 1 FROM review_human_budget_extension_retry_source compatible
                   WHERE compatible.request_id=q.id AND compatible.task_id=q.task_id)
        OR q.failure_code='coordination.rework_budget_exhausted'
        OR (q.failure_code='coordination.plan_invalid'
            AND q.failure_message='conflict: range correction and recheck round budget is exhausted')
        OR EXISTS(SELECT 1 FROM task_coordination_effect_retry old
                  WHERE old.request_id=q.id AND old.execution_id=e.id
                    AND old.output_json=NEW.output_json))
)
BEGIN
    SELECT RAISE(ABORT, 'FORGE_COORDINATION_EFFECT_RETRY_STALE');
END;
