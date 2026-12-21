-- A Human can request another independent review of a covered head when
-- an open prerequisite has new input. Ignore title edits, rearrangements,
-- deletions, and context for other repositories. Match the latest route
-- against the exact report that saw the prior snapshot.
WITH latest AS (
    SELECT revision,content_json FROM task_review_context
    WHERE task_id=?1 ORDER BY revision DESC LIMIT 1
), last_review AS (
    SELECT r.report_artifact_id, pin.revision
    FROM review_range_report r
    JOIN review_checkpoint c ON c.id=r.checkpoint_id AND c.state='reviewed'
    LEFT JOIN review_work_unit_context pin ON pin.work_unit_id=r.review_work_unit_id
    WHERE r.task_id=?1 AND r.repo_id=?2 AND c.head_commit=?3 AND c.policy_revision=?4
    ORDER BY r.created_at DESC,r.report_artifact_id DESC LIMIT 1
)
SELECT latest.revision FROM latest CROSS JOIN last_review prior
LEFT JOIN task_review_context old ON old.task_id=?1 AND old.revision=prior.revision
WHERE latest.revision>COALESCE(prior.revision,0)
  AND EXISTS (
    SELECT 1 FROM review_finding_wait w
    JOIN task_coordination t ON t.task_id=w.task_id AND t.authorization_version=w.authorization_version
    WHERE w.task_id=?1 AND w.report_artifact_id=prior.report_artifact_id
      AND t.revoked_at IS NULL AND t.team_stale=0
      AND w.finding_id IN (SELECT value FROM json_each(?5))
      AND NOT EXISTS (
        SELECT 1 FROM review_finding_routes newer WHERE newer.finding_id=w.finding_id
        AND (newer.created_at,newer.request_id)>(w.created_at,w.request_id)
      )
  )
  AND EXISTS (
    SELECT 1 FROM json_each(latest.content_json) item
    WHERE COALESCE(json_extract(item.value,'$.repo_id'),?2)=?2
      AND NOT EXISTS (
        SELECT 1 FROM json_each(old.content_json) previous
        WHERE COALESCE(json_extract(previous.value,'$.repo_id'),?2)=?2
          AND trim(json_extract(previous.value,'$.content'))=trim(json_extract(item.value,'$.content'))
          AND json_extract(previous.value,'$.media_asset_id') IS json_extract(item.value,'$.media_asset_id')
      )
  )
