-- A current typed ReviewFindings source owns the coordinator's correction
-- circuit. Generic Actor-provenance work must not race it and create unlinked
-- corrections. Canonical plan and range corrections retain Artifact provenance.
-- The guard runs in the WorkUnit writer transaction, closing the race between
-- runtime preflight and the committed insert. Existing rows remain unchanged.
CREATE TRIGGER work_unit_coordinator_pending_review_guard
BEFORE INSERT ON work_unit
WHEN NEW.created_by_kind = 'agent'
 AND NEW.provenance_kind = 'actor'
 AND EXISTS (
     SELECT 1 FROM task_coordination coordination
     WHERE coordination.task_id = NEW.task_id
       AND coordination.coordinator_actor_kind = 'agent'
       AND coordination.coordinator_actor_id = NEW.created_by_id
 )
 AND EXISTS (
     SELECT 1 FROM task_review_coordination_source_current source
     WHERE source.task_id = NEW.task_id
 )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_COORDINATION_REVIEW_SOURCE_STALE');
END;

-- Intermediate release agrees with canonical coverage at the current
-- integrated candidate. Preserve passing range edges as historical evidence;
-- resolve blocking findings at this candidate or an integrated ancestor.
DROP VIEW review_plan_checkpoint_repo_coverage;
CREATE VIEW review_plan_checkpoint_repo_coverage AS
SELECT
    boundary.*,
    CASE
        WHEN boundary.integrated_work_unit_count = boundary.work_unit_count
         AND boundary.head_commit IS NOT NULL
         AND EXISTS (
             SELECT 1
             FROM review_barrier_current_base AS base
             JOIN work_unit_repository_integration AS latest_integration
               ON latest_integration.task_id = boundary.task_id
              AND latest_integration.repo_id = boundary.repo_id
              AND latest_integration.outcome IN ('success', 'unchanged')
              AND latest_integration.target_after_sha IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1
                  FROM work_unit_repository_integration AS newer_integration
                  WHERE newer_integration.task_id = latest_integration.task_id
                    AND newer_integration.repo_id = latest_integration.repo_id
                    AND newer_integration.outcome IN ('success', 'unchanged')
                    AND newer_integration.target_after_sha IS NOT NULL
                    AND (newer_integration.started_at, newer_integration.id)
                        > (latest_integration.started_at, latest_integration.id)
              )
             WHERE base.task_id = boundary.task_id
               AND base.repo_id = boundary.repo_id
               -- Finding closure belongs to the current integrated candidate,
               -- so a later finding cannot invalidate an earlier passing edge.
               AND NOT EXISTS (
                   SELECT 1 FROM review_finding finding
                   WHERE finding.task_id = boundary.task_id
                     AND finding.repo_id = boundary.repo_id
                     AND finding.severity IN ('P0', 'P1')
                     AND NOT EXISTS (
                         SELECT 1 FROM review_finding_resolution resolution
                         WHERE resolution.finding_id = finding.id
                           AND resolution.task_id = boundary.task_id
                           AND resolution.repo_id = boundary.repo_id
                           AND (resolution.anchor_commit = latest_integration.target_after_sha
                                OR EXISTS (
                                    SELECT 1 FROM work_unit_integration_reachable integrated
                                    WHERE integrated.task_id = boundary.task_id
                                      AND integrated.repo_id = boundary.repo_id
                                      AND integrated.start_commit = resolution.anchor_commit
                                      AND integrated.head_commit = latest_integration.target_after_sha
                                ))
                     )
               )
               AND (
                   base.base_commit = latest_integration.target_after_sha
                   OR EXISTS (
                       SELECT 1
                       FROM review_pass_reachable AS reachable
                       WHERE reachable.task_id = boundary.task_id
                         AND reachable.repo_id = boundary.repo_id
                         AND reachable.start_commit = base.base_commit
                         AND reachable.head_commit = latest_integration.target_after_sha
                   )
               )
               AND (
                   base.base_commit = boundary.head_commit
                   OR EXISTS (
                       SELECT 1
                       FROM work_unit_integration_reachable AS integrated
                       WHERE integrated.task_id = boundary.task_id
                         AND integrated.repo_id = boundary.repo_id
                         AND integrated.start_commit = base.base_commit
                         AND integrated.head_commit = boundary.head_commit
                   )
               )
         )
        THEN 1
        ELSE 0
    END AS reviewed_pass
FROM review_plan_checkpoint_repo_boundary AS boundary;

