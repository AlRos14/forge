-- Compute the latest direct or recovered integration once per correction.
-- A recovery can materialize more than one WorkUnit. Preserve the same
-- (started_at, id) tie-break within a repository and across equal depths.
WITH RECURSIVE integrated AS MATERIALIZED (
    SELECT work_unit_id, target_after_sha, started_at, id
    FROM work_unit_repository_integration
    WHERE task_id = ?2 AND repo_id = ?3 AND outcome IN ('success','unchanged')
      AND target_after_sha IS NOT NULL
), candidates AS (
    SELECT work_unit_id, target_after_sha, started_at, id FROM integrated
    UNION ALL
    SELECT recovery.source_work_unit_id, i.target_after_sha, i.started_at, i.id
    FROM work_unit_integration_recovery recovery
    JOIN task_coordination_request request ON request.id = recovery.request_id
    JOIN task_coordination_materialization materialization
      ON materialization.task_id = recovery.task_id
     AND materialization.plan_artifact_id = request.plan_artifact_id
    JOIN json_each(materialization.work_unit_ids_json) item
    JOIN integrated i ON i.work_unit_id = item.value
    WHERE recovery.task_id = ?2
), ranked AS (
    SELECT *, ROW_NUMBER() OVER (
        PARTITION BY work_unit_id ORDER BY started_at DESC, id DESC
    ) AS position
    FROM candidates
), edges AS MATERIALIZED (
    SELECT DISTINCT r.head_commit, i.target_after_sha, i.started_at, i.id
    FROM review_range r
    JOIN review_range_report report
      ON report.range_id = r.id AND report.task_id = r.task_id AND report.repo_id = r.repo_id
    JOIN review_correction_link link
      ON link.report_artifact_id = report.report_artifact_id
     AND link.task_id = report.task_id AND link.repo_id = report.repo_id
    JOIN ranked i ON i.work_unit_id = link.correction_work_unit_id AND i.position = 1
    WHERE r.task_id = ?2 AND r.repo_id = ?3
), correction_chain(head_commit, depth, integration_started_at, integration_id) AS (
    SELECT ?1, 0, '', ''
    UNION
    SELECT e.target_after_sha, chain.depth + 1, e.started_at, e.id
    FROM correction_chain chain
    JOIN edges e ON e.head_commit = chain.head_commit
    WHERE chain.depth < 64
)
SELECT head_commit
FROM correction_chain
ORDER BY depth DESC, integration_started_at DESC, integration_id DESC
LIMIT 1
