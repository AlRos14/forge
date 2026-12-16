-- Match the review subject, never a Task-wide title. A correction counts
-- only after it reached this repository before the current report.
SELECT x.finding_id, x.report_artifact_id, i.work_unit_id, l.path, f.invariant_text,
       (a.head_commit=b.head_commit AND a.base_commit=b.base_commit
        AND old.revision IS new.revision AND
        (x.disposition='recheck' OR
         (link.base_commit=b.head_commit AND i.target_after_sha=b.head_commit
          AND i.target_before_sha=b.head_commit))) IS TRUE,
       x.disposition='recheck'
FROM review_range_report current
JOIN review_checkpoint b ON b.id=current.checkpoint_id
JOIN review_finding_triage x ON x.task_id=current.task_id AND x.authorization_version=?2
JOIN review_range_report prev ON prev.report_artifact_id=x.report_artifact_id
    AND prev.task_id=current.task_id AND prev.repo_id=current.repo_id
JOIN review_checkpoint a ON a.id=prev.checkpoint_id AND a.policy_revision=b.policy_revision
JOIN review_finding f ON f.id=x.finding_id AND f.task_id=current.task_id AND f.repo_id=current.repo_id
LEFT JOIN review_work_unit_context old ON old.work_unit_id=prev.review_work_unit_id
LEFT JOIN review_work_unit_context new ON new.work_unit_id=current.review_work_unit_id
LEFT JOIN review_correction_link link ON link.task_id=x.task_id AND link.repo_id=current.repo_id
    AND link.finding_id=x.finding_id AND link.report_artifact_id=x.report_artifact_id
LEFT JOIN work_unit_repository_integration i ON i.work_unit_id=link.correction_work_unit_id
    AND i.task_id=x.task_id AND i.repo_id=current.repo_id AND i.outcome IN ('success','unchanged')
    AND i.finished_at<current.created_at
LEFT JOIN review_finding_location l ON l.task_id=x.task_id AND l.finding_id=x.finding_id
WHERE current.report_artifact_id=?1 AND prev.created_at<current.created_at
  AND x.created_at<current.created_at
  AND (x.disposition='recheck' OR (x.disposition='correct' AND i.work_unit_id IS NOT NULL))
ORDER BY x.created_at DESC,x.finding_id,l.ordinal
LIMIT 2048
