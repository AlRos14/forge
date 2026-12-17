-- Narrow projections on hot reads. Keep prompt/config blobs out of execution
-- counts, activity totals and the Task-wide list of exact worker attempts.
CREATE INDEX idx_execution_task_status_projection
    ON execution(task_id, status, created_at, id, work_unit_id, work_unit_version, stopped_at, updated_at);

-- Look up a reachable edge by its starting commit and a member's last
-- integration by its identity. Retain the same successful outcomes as V190.
CREATE INDEX idx_work_unit_integration_chain
    ON work_unit_repository_integration(task_id, repo_id, target_before_sha, target_after_sha)
    WHERE outcome IN ('success', 'unchanged') AND target_after_sha IS NOT NULL;
CREATE INDEX idx_work_unit_integration_latest
    ON work_unit_repository_integration(task_id, repo_id, work_unit_id, started_at DESC, id DESC)
    WHERE outcome IN ('success', 'unchanged') AND target_after_sha IS NOT NULL;
CREATE INDEX idx_work_unit_dependency_successor
    ON work_unit_dependency(task_id, work_unit_id, depends_on_work_unit_id);
CREATE INDEX idx_review_correction_candidate
    ON review_correction_link(task_id, correction_work_unit_id, repo_id, report_artifact_id);
CREATE INDEX idx_review_checkpoint_range_attempt
    ON review_checkpoint(range_id, attempt DESC);
CREATE INDEX idx_review_checkpoint_head_attempt
    ON review_checkpoint(task_id, repo_id, head_commit, attempt DESC);

-- V190 chose the member for which no later (started_at, id) existed.
-- Both values are non-null on a recorded integration and id is unique.
-- Order once within the same checkpoint and repo, avoiding a nested scan
-- of the effective repository view for every member. V193 still owns pass.
DROP VIEW review_plan_checkpoint_repo_boundary;
CREATE VIEW review_plan_checkpoint_repo_boundary AS
SELECT
    boundary.task_id,
    boundary.plan_artifact_id,
    boundary.plan_key,
    boundary.checkpoint_created_at,
    boundary.repo_id,
    COUNT(*) AS work_unit_count,
    SUM(CASE
            WHEN boundary.work_unit_status = 'completed'
             AND boundary.requires_integration = 1
             AND boundary.integration_id IS NOT NULL
            THEN 1 ELSE 0
        END) AS integrated_work_unit_count,
    (
        SELECT last_unit.head_commit
        FROM review_plan_checkpoint_boundary_integration AS last_unit
        WHERE last_unit.task_id = boundary.task_id
          AND last_unit.plan_artifact_id = boundary.plan_artifact_id
          AND last_unit.plan_key = boundary.plan_key
          AND last_unit.repo_id = boundary.repo_id
          AND last_unit.integration_id IS NOT NULL
        ORDER BY last_unit.integration_started_at DESC, last_unit.integration_id DESC
        LIMIT 1
    ) AS head_commit
FROM review_plan_checkpoint_boundary_integration AS boundary
GROUP BY
    boundary.task_id,
    boundary.plan_artifact_id,
    boundary.plan_key,
    boundary.checkpoint_created_at,
    boundary.repo_id;

-- Presentation only. Receipt membership spans materializations. Reconciliation
-- can have its own plan and must never displace the underlying deliverables.
CREATE VIEW work_unit_progress AS
SELECT u.task_id, u.id AS work_unit_id, u.status,
       CASE
         WHEN EXISTS (SELECT 1 FROM work_unit_review_range r
                      WHERE r.task_id=u.task_id AND r.review_work_unit_id=u.id)
           OR EXISTS (SELECT 1 FROM work_unit_review_subject r
                      WHERE r.task_id=u.task_id AND r.review_work_unit_id=u.id)
           THEN 'review'
         WHEN EXISTS (SELECT 1 FROM work_unit_integration_recovery r
                      WHERE r.task_id=u.task_id AND r.recovery_work_unit_id=u.id)
           THEN 'recovery'
         WHEN EXISTS (SELECT 1 FROM review_correction_link l
                      WHERE l.task_id=u.task_id AND l.correction_work_unit_id=u.id)
           OR EXISTS (SELECT 1 FROM task_rework_receipt r
                      WHERE r.task_id=u.task_id AND r.correction_work_unit_id=u.id)
           THEN 'correction'
         WHEN EXISTS (
             SELECT 1 FROM task_coordination_materialization m, json_each(m.work_unit_ids_json) item
             WHERE m.task_id=u.task_id AND item.value=u.id
         ) THEN 'planned'
         ELSE 'other'
       END AS progress_kind
FROM work_unit u;
