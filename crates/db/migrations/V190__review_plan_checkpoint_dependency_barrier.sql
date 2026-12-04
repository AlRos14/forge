-- Exact plan-checkpoint dependency barrier.
--
-- An active plan checkpoint names integrated WorkUnits whose exact range must
-- be reviewed before dependent work consumes it. The review itself remains
-- asynchronous; this migration only derives whether the named boundary is
-- complete and covered by the current review policy/repository set. It never
-- creates a review, changes a verdict, merges, pushes, or grants authority.
--
-- A checkpoint gates a candidate only when:
--   * the checkpoint is active and every named boundary WorkUnit that actually
--     writes the checkpoint repository is completed and integrated there;
--   * the candidate transitively depends on at least one named boundary
--     WorkUnit;
--   * the candidate is not itself a member of that exact checkpoint (otherwise
--     a multi-unit checkpoint could deadlock its own members);
--   * the candidate is not a formal review WorkUnit (a reviewer must be able to
--     start in order to produce the pass that releases other work); and
--   * the current review baseline reaches the latest integrated head through
--     current pass ranges, and the exact boundary head is inside that durable
--     integration path.
--
-- A checkpoint whose boundary is not complete, or that has been superseded,
-- does not gate anything. This prevents a later checkpoint from blocking the
-- WorkUnits that must run to produce its own boundary.

CREATE VIEW work_unit_transitive_prerequisite AS
WITH RECURSIVE prerequisite(task_id, work_unit_id, prerequisite_work_unit_id) AS (
    SELECT task_id, work_unit_id, depends_on_work_unit_id
    FROM work_unit_dependency
    UNION
    SELECT parent.task_id, parent.work_unit_id, dependency.depends_on_work_unit_id
    FROM prerequisite parent
    JOIN work_unit_dependency dependency
      ON dependency.task_id = parent.task_id
     AND dependency.work_unit_id = parent.prerequisite_work_unit_id
)
SELECT task_id, work_unit_id, prerequisite_work_unit_id
FROM prerequisite;

-- The repository set is the current Task set. An explicit WorkUnit selection
-- narrows it; an empty selection means every writable repository. Context
-- repositories are never executable scope.
CREATE VIEW work_unit_effective_repository AS
WITH writable(task_id, repo_id) AS (
    SELECT revision.task_id, member.repo_id
    FROM task_repository_set_revision AS revision
    JOIN task_repository_set_revision_repo AS member
      ON member.task_id = revision.task_id
     AND member.revision = revision.revision
     AND member.role IN ('primary', 'affected')
    WHERE revision.state = 'current'
)
SELECT work_unit.task_id, work_unit.id AS work_unit_id, writable.repo_id
FROM work_unit
JOIN writable ON writable.task_id = work_unit.task_id
WHERE NOT EXISTS (
    SELECT 1
    FROM work_unit_repository AS selected
    WHERE selected.work_unit_id = work_unit.id
)
UNION
SELECT work_unit.task_id, work_unit.id, selected.repo_id
FROM work_unit
JOIN work_unit_repository AS selected
  ON selected.work_unit_id = work_unit.id
 AND selected.task_id = work_unit.task_id
JOIN writable
  ON writable.task_id = selected.task_id
 AND writable.repo_id = selected.repo_id;

-- One row per active plan checkpoint, repository and boundary WorkUnit that
-- actually writes that repository. `head_commit` is that unit's latest
-- successful integration in the repository.
CREATE VIEW review_plan_checkpoint_boundary_integration AS
SELECT
    plan.task_id,
    plan.plan_artifact_id,
    plan.plan_key,
    plan.created_at AS checkpoint_created_at,
    CAST(repository.value AS TEXT) AS repo_id,
    CAST(unit.value AS TEXT) AS work_unit_id,
    work_unit.status AS work_unit_status,
    COALESCE(work_unit.requires_integration, 0) AS requires_integration,
    latest.id AS integration_id,
    latest.target_after_sha AS head_commit,
    latest.started_at AS integration_started_at
FROM review_plan_checkpoint AS plan
JOIN json_each(plan.repository_ids_json) AS repository
JOIN json_each(plan.work_unit_ids_json) AS unit
JOIN work_unit
  ON work_unit.id = CAST(unit.value AS TEXT)
 AND work_unit.task_id = plan.task_id
JOIN work_unit_effective_repository AS effective
  ON effective.task_id = plan.task_id
 AND effective.work_unit_id = work_unit.id
 AND effective.repo_id = CAST(repository.value AS TEXT)
LEFT JOIN work_unit_repository_integration AS latest
  ON latest.id = (
      SELECT candidate.id
      FROM work_unit_repository_integration AS candidate
      WHERE candidate.task_id = plan.task_id
        AND candidate.repo_id = CAST(repository.value AS TEXT)
        AND candidate.work_unit_id = CAST(unit.value AS TEXT)
        AND candidate.outcome IN ('success', 'unchanged')
        AND candidate.target_after_sha IS NOT NULL
      ORDER BY candidate.started_at DESC, candidate.id DESC
      LIMIT 1
  )
WHERE plan.state = 'active';

-- The boundary is complete only when every applicable boundary WorkUnit is
-- completed and integrated in this repository. The head is the latest real
-- boundary integration in the repository, not the JSON declaration order.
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
          AND NOT EXISTS (
              SELECT 1
              FROM review_plan_checkpoint_boundary_integration AS newer
              WHERE newer.task_id = last_unit.task_id
                AND newer.plan_artifact_id = last_unit.plan_artifact_id
                AND newer.plan_key = last_unit.plan_key
                AND newer.repo_id = last_unit.repo_id
                AND newer.integration_id IS NOT NULL
                AND (newer.integration_started_at, newer.integration_id)
                    > (last_unit.integration_started_at, last_unit.integration_id)
          )
        LIMIT 1
    ) AS head_commit
FROM review_plan_checkpoint_boundary_integration AS boundary
GROUP BY
    boundary.task_id,
    boundary.plan_artifact_id,
    boundary.plan_key,
    boundary.checkpoint_created_at,
    boundary.repo_id;

-- Current review authority and baseline contracts.
CREATE VIEW review_barrier_current_policy AS
SELECT task_id, revision
FROM task_review_policy_revision
WHERE state = 'current';

CREATE VIEW review_barrier_current_repository_set AS
SELECT task_id, revision
FROM task_repository_set_revision
WHERE state = 'current';

CREATE VIEW review_barrier_current_base AS
SELECT base.task_id, base.repo_id, base.base_commit
FROM task_review_base AS base
WHERE base.revision = (
    SELECT MAX(latest.revision)
    FROM task_review_base AS latest
    WHERE latest.task_id = base.task_id AND latest.repo_id = base.repo_id
);

-- Successful repository integration edges, correlated by exact before/after
-- SHA. This proves that a known boundary head is inside the repository history
-- the current review baseline covers.
CREATE VIEW work_unit_integration_reachable AS
WITH RECURSIVE reachable(task_id, repo_id, start_commit, head_commit) AS (
    SELECT task_id, repo_id, target_before_sha, target_after_sha
    FROM work_unit_repository_integration
    WHERE outcome IN ('success', 'unchanged') AND target_after_sha IS NOT NULL
    UNION
    SELECT parent.task_id, parent.repo_id, parent.start_commit, next.target_after_sha
    FROM reachable AS parent
    JOIN work_unit_repository_integration AS next
      ON next.task_id = parent.task_id
     AND next.repo_id = parent.repo_id
     AND next.outcome IN ('success', 'unchanged')
     AND next.target_after_sha IS NOT NULL
     AND next.target_before_sha = parent.head_commit
)
SELECT task_id, repo_id, start_commit, head_commit
FROM reachable;

-- One row per currently passing review range under the current Task review
-- policy and current repository set. The latest attempt at that exact range
-- must be reviewed, contain a pass, and contain no request_changes report.
CREATE VIEW review_range_current_pass AS
SELECT
    range_row.id AS range_id,
    range_row.task_id,
    range_row.repo_id,
    range_row.base_commit,
    range_row.head_commit
FROM review_range AS range_row
WHERE EXISTS (
    SELECT 1
    FROM review_checkpoint AS checkpoint
    JOIN review_range_report AS report
      ON report.range_id = range_row.id
     AND report.checkpoint_id = checkpoint.id
    JOIN review_barrier_current_policy AS policy
      ON policy.task_id = range_row.task_id
     AND policy.revision = checkpoint.policy_revision
    JOIN review_barrier_current_repository_set AS repository_set
      ON repository_set.task_id = range_row.task_id
     AND repository_set.revision = range_row.repository_set_revision
    WHERE checkpoint.range_id = range_row.id
      AND checkpoint.task_id = range_row.task_id
      AND checkpoint.repo_id = range_row.repo_id
      AND checkpoint.state = 'reviewed'
      AND report.verdict = 'pass'
      AND checkpoint.attempt = (
          SELECT MAX(latest.attempt)
          FROM review_checkpoint AS latest
          WHERE latest.range_id = range_row.id
      )
      AND NOT EXISTS (
          SELECT 1
          FROM review_checkpoint AS newer_attempt
          WHERE newer_attempt.task_id = range_row.task_id
            AND newer_attempt.repo_id = range_row.repo_id
            AND newer_attempt.head_commit = range_row.head_commit
            AND newer_attempt.attempt > checkpoint.attempt
      )
      AND NOT EXISTS (
          SELECT 1
          FROM review_range_report AS rejected
          WHERE rejected.checkpoint_id = checkpoint.id
            AND rejected.verdict != 'pass'
      )
);

-- Transitive closure of currently passing range edges, per Task and repository.
CREATE VIEW review_pass_reachable AS
WITH RECURSIVE reachable(task_id, repo_id, start_commit, head_commit) AS (
    SELECT task_id, repo_id, base_commit, head_commit
    FROM review_range_current_pass
    UNION
    SELECT parent.task_id, parent.repo_id, parent.start_commit, next.head_commit
    FROM reachable AS parent
    JOIN review_range_current_pass AS next
      ON next.task_id = parent.task_id
     AND next.repo_id = parent.repo_id
     AND next.base_commit = parent.head_commit
)
SELECT task_id, repo_id, start_commit, head_commit
FROM reachable;

-- `reviewed_pass` requires both a current pass chain from the pinned review base
-- to the latest integrated head and a durable integration path from that base to
-- the checkpoint boundary head. A first request_changes review followed by a
-- full corrected range pass therefore releases the barrier; a delta-only pass
-- after an unreviewed baseline does not.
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
         AND NOT EXISTS (
             SELECT 1
             FROM review_finding AS finding
             WHERE finding.task_id = boundary.task_id
               AND finding.repo_id = boundary.repo_id
               AND finding.severity IN ('P0', 'P1')
               AND NOT EXISTS (
                   SELECT 1
                   FROM review_finding_resolution AS resolution
                   WHERE resolution.finding_id = finding.id
               )
         )
        THEN 1
        ELSE 0
    END AS reviewed_pass
FROM review_plan_checkpoint_repo_boundary AS boundary;

-- Candidate WorkUnits that must wait for a boundary review. A checkpoint is
-- never a barrier to its own members or to formal review WorkUnits. Every
-- correlation keeps the exact plan, plan key and artifact identity.
CREATE VIEW review_plan_checkpoint_candidate_barrier AS
SELECT DISTINCT
    boundary.task_id,
    boundary.plan_artifact_id,
    boundary.plan_key,
    boundary.repo_id,
    boundary.head_commit,
    boundary.reviewed_pass,
    candidate.id AS work_unit_id
FROM review_plan_checkpoint_repo_coverage AS boundary
JOIN work_unit AS candidate
  ON candidate.task_id = boundary.task_id
 AND candidate.status = 'open'
JOIN work_unit_transitive_prerequisite AS dependency
  ON dependency.task_id = candidate.task_id
 AND dependency.work_unit_id = candidate.id
JOIN review_plan_checkpoint_boundary_integration AS prerequisite
  ON prerequisite.task_id = boundary.task_id
 AND prerequisite.plan_artifact_id = boundary.plan_artifact_id
 AND prerequisite.plan_key = boundary.plan_key
 AND prerequisite.repo_id = boundary.repo_id
 AND prerequisite.work_unit_id = dependency.prerequisite_work_unit_id
WHERE boundary.head_commit IS NOT NULL
  AND boundary.integrated_work_unit_count = boundary.work_unit_count
  AND NOT EXISTS (
      SELECT 1
      FROM review_plan_checkpoint AS plan
      JOIN json_each(plan.work_unit_ids_json) AS member
      WHERE plan.task_id = boundary.task_id
        AND plan.plan_artifact_id = boundary.plan_artifact_id
        AND plan.plan_key = boundary.plan_key
        AND CAST(member.value AS TEXT) = candidate.id
  )
  AND NOT EXISTS (
      SELECT 1
      FROM work_unit_review_range AS range_reviewer
      WHERE range_reviewer.review_work_unit_id = candidate.id
  )
  AND NOT EXISTS (
      SELECT 1
      FROM work_unit_review_subject AS result_reviewer
      WHERE result_reviewer.review_work_unit_id = candidate.id
  );

-- Execution admission is the authoritative boundary. Direct Agent launches
-- cannot bypass a pending exact boundary review even when no service preflight
-- ran. The message intentionally reuses the existing dependency admission code
-- so DB/API error mapping stays a typed dependency conflict.
CREATE TRIGGER execution_review_checkpoint_barrier_guard
BEFORE INSERT ON execution
WHEN NEW.work_unit_id IS NOT NULL
 AND NEW.status = 'running'
 AND EXISTS (
     SELECT 1
     FROM review_plan_checkpoint_candidate_barrier AS barrier
     WHERE barrier.task_id = NEW.task_id
       AND barrier.work_unit_id = NEW.work_unit_id
       AND barrier.reviewed_pass = 0
 )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_WU_ADMISSION_DEPENDENCY_UNSATISFIED');
END;

-- Provider Start is a second durable boundary. A review that becomes stale or
-- is rejected after admission cannot still start the Agent process.
CREATE TRIGGER provider_start_review_checkpoint_barrier_guard
BEFORE INSERT ON domain_event
WHEN NEW.event_type = 'execution.provider_start_attempted'
 AND NEW.entity_type = 'execution'
 AND EXISTS (
     SELECT 1
     FROM execution AS execution_row
     JOIN review_plan_checkpoint_candidate_barrier AS barrier
       ON barrier.task_id = execution_row.task_id
      AND barrier.work_unit_id = execution_row.work_unit_id
      AND barrier.reviewed_pass = 0
     WHERE execution_row.id = NEW.entity_id
       AND execution_row.status = 'running'
 )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_WU_ADMISSION_DEPENDENCY_UNSATISFIED');
END;
