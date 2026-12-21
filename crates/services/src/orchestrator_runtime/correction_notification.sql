-- Only the success notifications of a live, coordinator-owned range repair.
-- Neither a free-form event payload nor the most recent worker proves ownership.
SELECT EXISTS (
    SELECT 1
    FROM domain_event e
    JOIN work_unit w ON w.task_id=e.scope_id AND w.id=json_extract(e.payload_json,'$.work_unit_id')
    JOIN task_coordination c ON c.task_id=w.task_id
    JOIN task_dispatch d ON d.task_id=w.task_id
    JOIN task_lifecycle life ON life.task_id=w.task_id
    JOIN task_review_policy_revision p ON p.task_id=w.task_id AND p.state='current'
    JOIN review_range_report r ON r.task_id=w.task_id AND r.report_artifact_id=w.provenance_id
    JOIN review_checkpoint cp ON cp.id=r.checkpoint_id AND cp.task_id=w.task_id
        AND cp.repo_id=r.repo_id AND cp.policy_revision=p.revision AND cp.state='reviewed'
    JOIN review_rework_round rr ON rr.task_id=w.task_id AND rr.report_artifact_id=w.provenance_id
        AND rr.created_by_kind='agent' AND rr.created_by_id=w.created_by_id
    WHERE e.id=?1 AND e.scope_type='task' AND e.scope_id=?2
      AND w.status='completed' AND w.requires_integration=1 AND w.provenance_kind='artifact'
      AND w.created_by_kind='agent' AND w.created_by_id=c.coordinator_actor_id
      AND c.coordinator_actor_kind='agent' AND c.mode='prepare_and_execute'
      AND c.revoked_at IS NULL AND c.team_stale=0 AND d.state='running' AND life.state='active'
      AND json_extract(c.envelope_json,'$.allow_integration')=1
      AND json_extract(c.envelope_json,'$.orchestrator_reviews_findings')=1
      AND json_extract(p.policy_json,'$.trigger_mode')='auto'
      AND EXISTS (SELECT 1 FROM review_correction_link l WHERE l.correction_work_unit_id=w.id)
      AND NOT EXISTS (
          SELECT 1 FROM review_correction_link l
          WHERE l.correction_work_unit_id=w.id AND (
              l.task_id<>w.task_id OR l.repo_id<>r.repo_id OR l.report_artifact_id<>w.provenance_id
              OR NOT EXISTS (
                  SELECT 1 FROM review_finding_triage f
                  WHERE f.finding_id=l.finding_id AND f.task_id=w.task_id
                    AND f.report_artifact_id=w.provenance_id AND f.request_id=rr.request_id
                    AND f.authorization_version=c.authorization_version AND f.disposition='correct'
              )
          )
      )
      AND (
          (e.event_type='execution.completed' AND e.entity_type='execution' AND e.actor_type='agent'
           AND EXISTS (
               SELECT 1 FROM execution x WHERE x.id=e.entity_id AND x.task_id=w.task_id
                 AND x.work_unit_id=w.id AND x.work_unit_version=w.version-1 AND x.status='completed'
           ))
          OR (e.event_type='work_unit.completed' AND e.entity_type='work_unit'
              AND e.entity_id=w.id AND e.actor_type='system'
              AND json_extract(e.payload_json,'$.version')=w.version)
          OR (e.event_type='work_unit.integration_succeeded' AND e.entity_type='work_unit_integration'
              AND EXISTS (
                  SELECT 1 FROM work_unit_auto_integration_receipt a
                  WHERE a.work_unit_integration_id=e.entity_id AND a.task_id=w.task_id
                    AND a.work_unit_id=w.id AND a.work_unit_version=w.version
                    AND a.source_kind='range_correction' AND a.state='succeeded'
                    AND a.authorization_version=c.authorization_version AND a.dispatch_version=d.version
              ))
      )
)
