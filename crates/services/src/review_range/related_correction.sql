-- Defer only an automatic boundary review of the first correction after
-- the covered frontier. The next integration therefore ends this wait.
SELECT EXISTS (
    SELECT 1
    FROM work_unit_repository_integration i
    JOIN work_unit_auto_integration_receipt a ON a.task_id=i.task_id
        AND a.work_unit_integration_id=i.work_unit_integration_id AND a.work_unit_id=i.work_unit_id
    JOIN task_coordination c ON c.task_id=i.task_id AND c.authorization_version=a.authorization_version
    JOIN task_dispatch d ON d.task_id=i.task_id AND d.version=a.dispatch_version
    JOIN review_correction_link prev ON prev.correction_work_unit_id=i.work_unit_id
        AND prev.task_id=i.task_id AND prev.repo_id=i.repo_id
    JOIN review_finding_location old ON old.task_id=i.task_id AND old.finding_id=prev.finding_id
    JOIN work_unit w ON w.task_id=i.task_id AND w.id<>i.work_unit_id
    JOIN review_correction_link next ON next.correction_work_unit_id=w.id
        AND next.task_id=i.task_id AND next.repo_id=i.repo_id AND next.report_artifact_id=w.provenance_id
    JOIN review_finding_triage f ON f.finding_id=next.finding_id AND f.task_id=w.task_id
        AND f.report_artifact_id=next.report_artifact_id AND f.authorization_version=c.authorization_version
    JOIN review_finding_location loc ON loc.task_id=w.task_id AND loc.finding_id=next.finding_id
        AND loc.path=old.path
    WHERE i.id=?1 AND i.task_id=?2 AND i.repo_id=?3 AND i.target_before_sha=?4
      AND i.outcome='success' AND i.target_after_sha<>i.target_before_sha
      AND a.source_kind='range_correction' AND a.state='succeeded'
      AND c.mode='prepare_and_execute' AND c.revoked_at IS NULL AND c.team_stale=0
      AND d.state='running' AND f.disposition='correct'
      AND w.assigned_actor_kind='agent' AND w.requires_integration=1
      AND w.created_by_kind='agent' AND w.created_by_id=c.coordinator_actor_id
      AND w.created_at<=i.finished_at
      AND unixepoch('now')-unixepoch(i.finished_at) BETWEEN 0 AND 1200
      AND (
          (w.status='open' AND EXISTS (
              SELECT 1 FROM execution x WHERE x.task_id=w.task_id AND x.work_unit_id=w.id
                AND x.work_unit_version=w.version AND x.status='running'))
          OR (w.status='open' AND unixepoch('now')-unixepoch(i.finished_at)<20
              AND NOT EXISTS (SELECT 1 FROM execution x WHERE x.work_unit_id=w.id))
          OR (w.status='completed' AND w.updated_at>=i.finished_at
              AND unixepoch('now')-unixepoch(w.updated_at) BETWEEN 0 AND 19
              AND NOT EXISTS (SELECT 1 FROM work_unit_auto_integration_receipt done
                              WHERE done.work_unit_id=w.id AND done.state<>'running'))
      )
)
