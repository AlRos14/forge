-- Reuse exact saved-effect recovery for a Human range continuation blocked by
-- an existing correction owner. The answer, output and failure remain intact;
-- no model turn or new authority is created by restoring effect application.
BEGIN IMMEDIATE;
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
    LEFT JOIN review_range_correction_request_current human_source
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

COMMIT;
