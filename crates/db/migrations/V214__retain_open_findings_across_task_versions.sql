-- INV-018/030/038. Keeping an exact finding open grants no action.
-- Task.version also advances on interruption, recovery and metadata writes.
-- As in V204, accept a proven earlier Task version only within the same
-- authorization, team, envelope, repository revision and review policy.
-- Never relax the current-HEAD or Task-version checks for correction writers.
-- Reuse applies to existing evidence without changing any answer or receipt.
DROP VIEW review_finding_hold_current;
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
JOIN review_range source_range
  ON source_range.id = source_report.range_id
 AND source_range.task_id = hold.task_id AND source_range.repo_id = hold.repo_id
JOIN review_finding_triage source_triage
  ON source_triage.finding_id = hold.finding_id
 AND source_triage.request_id = hold.source_request_id
 AND source_triage.task_id = hold.task_id
 AND source_triage.report_artifact_id = hold.source_report_artifact_id
 AND source_triage.authorization_version = hold.authorization_version
 AND source_triage.disposition = 'human'
JOIN review_checkpoint source_checkpoint
  ON source_checkpoint.id = source_report.checkpoint_id
 AND source_checkpoint.range_id = source_range.id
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
  AND (
      json_type(decision.resume_binding_json, '$.source_subject.human_finding_digests') IS NULL
      OR EXISTS (
          SELECT 1 FROM json_each(decision.resume_binding_json, '$.source_subject.human_finding_digests') fingerprint
          WHERE fingerprint.key = hold.finding_id AND fingerprint.value = hold.finding_digest
      )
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
       AND typeof(resume_scope.context_task_version) = 'integer'
       AND resume_scope.context_task_version BETWEEN 1 AND task.version)
      OR
      ((resume_scope.team_digest IS NULL OR resume_scope.envelope_digest IS NULL)
       AND source_scope.team_digest = hold.team_digest
       AND source_scope.envelope_digest = hold.envelope_digest
       AND source_scope.context_authorization_version = hold.authorization_version
       AND source_scope.context_review_report_artifact_id = hold.source_report_artifact_id
       AND source_scope.context_review_report_digest = hold.source_report_digest
       AND typeof(source_scope.context_task_version) = 'integer'
       AND source_scope.context_task_version BETWEEN 1 AND task.version)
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
        AND revision.revision = source_range.repository_set_revision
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
