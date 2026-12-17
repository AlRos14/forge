-- Historical reports remain evidence, never fresh triage sources after reauthorization.
-- INV-016, INV-018, INV-030 and INV-038: no answers, grants or review verdicts change.
CREATE VIEW review_range_report_current_head AS
SELECT report.*
FROM review_range_report report
JOIN review_range range ON range.id = report.range_id AND range.task_id = report.task_id
 AND range.repo_id = report.repo_id
JOIN review_checkpoint checkpoint ON checkpoint.id = report.checkpoint_id
 AND checkpoint.range_id = range.id AND checkpoint.task_id = report.task_id
 AND checkpoint.repo_id = report.repo_id AND checkpoint.state = 'reviewed'
JOIN task_repository_set_revision revision ON revision.task_id = report.task_id
 AND revision.state = 'current' AND revision.revision = range.repository_set_revision
JOIN task_repository_set_revision_repo repository ON repository.task_id = revision.task_id
 AND repository.revision = revision.revision AND repository.repo_id = report.repo_id
 AND repository.role IN ('primary', 'affected')
JOIN task_review_policy_revision policy ON policy.task_id = report.task_id
 AND policy.state = 'current' AND policy.revision = checkpoint.policy_revision
WHERE range.head_commit = (
    SELECT integration.target_after_sha FROM work_unit_repository_integration integration
    WHERE integration.task_id = report.task_id AND integration.repo_id = report.repo_id
      AND integration.outcome = 'success'
    ORDER BY integration.started_at DESC, integration.id DESC LIMIT 1
)
AND NOT EXISTS (
    SELECT 1 FROM review_checkpoint newer
    WHERE newer.range_id = range.id AND newer.state = 'reviewed'
      AND newer.attempt > checkpoint.attempt
);

DROP VIEW task_review_coordination_source_current;
CREATE VIEW task_review_coordination_source_current AS
 SELECT report.id AS report_id,report.task_id,report.digest AS report_digest,
        producer.execution_id AS producer_execution_id,c.authorization_version
 FROM artifact report
 JOIN artifact_execution_producer producer ON producer.artifact_id=report.id AND producer.task_id=report.task_id
 JOIN execution reviewer ON reviewer.id=producer.execution_id AND reviewer.task_id=report.task_id
 JOIN work_unit_review_subject subject ON subject.review_work_unit_id=reviewer.work_unit_id AND subject.task_id=report.task_id
 JOIN task_rework_automation_intent intent ON intent.review_report_artifact_id=report.id
  AND intent.task_id=report.task_id AND intent.source_execution_id=reviewer.id
  AND intent.reviewed_work_unit_id=subject.reviewed_work_unit_id
  AND intent.reviewed_work_unit_version=subject.reviewed_work_unit_version AND intent.state='pending'
 JOIN task_coordination c ON c.task_id=report.task_id
 JOIN task t ON t.id=c.task_id AND t.deleted_at IS NULL
 JOIN task_lifecycle lifecycle ON lifecycle.task_id=t.id AND lifecycle.state NOT IN ('done','cancelled','merging')
 JOIN task_dispatch dispatch ON dispatch.task_id=t.id AND dispatch.state='running'
 WHERE report.kind='review_report' AND reviewer.status='completed'
  AND json_extract(report.content,'$.verdict')='request_changes'
  AND c.mode!='manual' AND c.revoked_at IS NULL AND c.team_stale=0
  AND COALESCE(json_extract(c.envelope_json,'$.orchestrator_reviews_findings'),0)=1
  AND NOT EXISTS(SELECT 1 FROM task_review_triage triage WHERE triage.review_report_artifact_id=report.id)
  AND NOT EXISTS(SELECT 1 FROM work_unit_review_line_revision revision
      JOIN work_unit_review_line line ON line.id=revision.line_id
      WHERE revision.review_report_artifact_id=report.id AND line.latest_report_artifact_id IS NOT report.id)
UNION ALL
SELECT report.id, report.task_id, report.digest, producer.execution_id, c.authorization_version
 FROM artifact report
 JOIN artifact_execution_producer producer
   ON producer.artifact_id = report.id AND producer.task_id = report.task_id
 JOIN execution reviewer
   ON reviewer.id = producer.execution_id AND reviewer.task_id = report.task_id
 JOIN review_range_report rr ON rr.report_artifact_id = report.id AND rr.task_id = report.task_id
  AND rr.execution_id = reviewer.id AND rr.report_digest = report.digest
  AND rr.verdict = 'request_changes'
 JOIN review_checkpoint cp ON cp.id = rr.checkpoint_id AND cp.state = 'reviewed'
 JOIN review_range_report_current_head current
   ON current.report_artifact_id = report.id
 JOIN task_coordination c ON c.task_id = report.task_id
 JOIN task t ON t.id = c.task_id AND t.deleted_at IS NULL
 JOIN task_lifecycle lifecycle ON lifecycle.task_id = t.id
  AND lifecycle.state NOT IN ('done','cancelled','merging')
 JOIN task_dispatch dispatch ON dispatch.task_id = t.id AND dispatch.state = 'running'
 WHERE report.kind = 'review_report' AND reviewer.status = 'completed'
  AND c.mode != 'manual' AND c.revoked_at IS NULL AND c.team_stale = 0
  AND COALESCE(json_extract(c.envelope_json,'$.orchestrator_reviews_findings'),0) = 1
  AND NOT EXISTS(SELECT 1 FROM task_review_triage x WHERE x.review_report_artifact_id = report.id)
  AND NOT EXISTS(SELECT 1 FROM review_rework_round x WHERE x.report_artifact_id = report.id)
  AND NOT EXISTS(SELECT 1 FROM review_checkpoint newer WHERE newer.range_id = cp.range_id
       AND newer.attempt > cp.attempt AND newer.state = 'reviewed');


-- Question retirement does not admit work. A completed independent review
-- retains its findings after later work integrates; that later unreviewed work
-- must not revive obsolete Human questions. Keep current authorization, frozen
-- team/envelope, policy, repository-set and exact coordinator/report pins.
CREATE VIEW review_range_question_reconciliation_source AS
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
WHERE request.kind = 'review_findings' AND request.state = 'triaged'
  AND report.verdict = 'request_changes'
  AND request.authorization_version = scope.authorization_version
  AND frozen.context_authorization_version = request.authorization_version
  AND frozen.team_digest = scope.team_digest AND frozen.envelope_digest = scope.envelope_digest
  AND (frozen.context_task_version BETWEEN 1 AND task.version)
  AND ((scope.review_policy_revision IS NULL AND checkpoint.policy_revision IS NULL)
       OR (policy.revision = scope.review_policy_revision AND policy.digest = scope.review_policy_digest))
  AND NOT EXISTS (
      SELECT 1 FROM review_checkpoint newer
      WHERE newer.range_id = checkpoint.range_id AND newer.attempt > checkpoint.attempt
        AND newer.state = 'reviewed'
  );

-- A question created late from an old report may be retired only when every
-- exact finding is independently resolved on the current reviewed head OR is
-- retained in an exact, currently applicable Human question. Creation time of
-- the question does not determine review chronology. An answered question is
-- never changed, and no answer is copied to the surviving question.
CREATE VIEW obsolete_range_human_question AS
SELECT DISTINCT obsolete.id AS decision_id, obsolete.task_id
FROM human_decision_request obsolete
JOIN task_coordination_request old_request ON old_request.id = obsolete.source_id
 AND old_request.task_id = obsolete.task_id AND old_request.kind = 'review_findings'
 AND old_request.state = 'triaged'
JOIN review_range_report old_report ON old_report.report_artifact_id = old_request.review_report_artifact_id
 AND old_report.task_id = obsolete.task_id AND old_report.report_digest = old_request.review_report_digest
 AND old_report.execution_id = old_request.review_producer_execution_id
JOIN review_range old_range ON old_range.id = old_report.range_id
JOIN review_range_question_reconciliation_source current_request ON current_request.task_id = obsolete.task_id
 AND current_request.authorization_version = obsolete.authorization_version
 AND current_request.repo_id = old_report.repo_id
JOIN review_range_report current_report ON current_report.report_artifact_id = current_request.report_artifact_id
 AND current_report.task_id = obsolete.task_id AND current_report.repo_id = old_report.repo_id
JOIN review_range current_range ON current_range.id = current_report.range_id
WHERE obsolete.state = 'open' AND obsolete.source_kind = 'coordination_request'
 AND obsolete.resume_request_id IS NULL
 AND obsolete.authorization_version = old_request.authorization_version
 AND old_report.created_at < current_report.created_at
 AND old_range.head_commit != current_range.head_commit
 AND json_extract(obsolete.resume_binding_json, '$.request_id') = old_request.id
 AND json_extract(obsolete.resume_binding_json, '$.authorization_version') = obsolete.authorization_version
 AND json_extract(obsolete.resume_binding_json, '$.source_subject.kind') = 'commit_range'
 AND json_extract(obsolete.resume_binding_json, '$.source_subject.review_report_artifact_id') = old_report.report_artifact_id
 AND json_extract(obsolete.resume_binding_json, '$.source_subject.report_digest') = old_report.report_digest
 AND json_type(obsolete.resume_binding_json, '$.source_subject.human_finding_ids') = 'array'
 AND json_array_length(obsolete.resume_binding_json, '$.source_subject.human_finding_ids') > 0
 AND NOT EXISTS (SELECT 1 FROM task_coordination_request resume
                 WHERE resume.resumes_request_id = old_request.id AND resume.task_id = obsolete.task_id)
 AND NOT EXISTS (
   SELECT 1 FROM json_each(obsolete.resume_binding_json, '$.source_subject.human_finding_ids') old_finding
   WHERE old_finding.type != 'text' OR NOT EXISTS (
     SELECT 1 FROM review_finding finding
     WHERE finding.id = old_finding.value AND finding.task_id = obsolete.task_id
       AND finding.repo_id = old_report.repo_id
       AND EXISTS (SELECT 1 FROM json_each(obsolete.resume_binding_json, '$.source_subject.human_finding_digests') fingerprint
                   WHERE fingerprint.key = finding.id AND fingerprint.value = finding.digest)
       AND (
         EXISTS (SELECT 1 FROM review_finding_resolution resolution
                 WHERE resolution.finding_id = finding.id AND resolution.task_id = obsolete.task_id
                   AND resolution.repo_id = finding.repo_id AND resolution.outcome IN ('fixed', 'not_reproduced')
                   AND resolution.report_artifact_id = current_report.report_artifact_id
                   AND resolution.anchor_commit = current_range.head_commit)
         OR EXISTS (
           SELECT 1 FROM human_decision_request replacement
           WHERE replacement.task_id = obsolete.task_id AND replacement.source_kind = 'coordination_request'
             AND replacement.source_id = current_request.request_id
             AND replacement.authorization_version = obsolete.authorization_version
             AND replacement.state IN ('open', 'answered')
             AND json_extract(replacement.resume_binding_json, '$.request_id') = current_request.request_id
             AND json_extract(replacement.resume_binding_json, '$.source_subject.kind') = 'commit_range'
             AND json_extract(replacement.resume_binding_json, '$.source_subject.review_report_artifact_id') = current_report.report_artifact_id
             AND json_extract(replacement.resume_binding_json, '$.source_subject.report_digest') = current_report.report_digest
             AND EXISTS (SELECT 1 FROM json_each(replacement.resume_binding_json, '$.source_subject.human_finding_ids') retained
                         WHERE retained.type = 'text' AND retained.value = finding.id)
             AND EXISTS (SELECT 1 FROM json_each(replacement.resume_binding_json, '$.source_subject.human_finding_digests') fingerprint
                         WHERE fingerprint.key = finding.id AND fingerprint.value = finding.digest)
         )
       )
   )
 );
