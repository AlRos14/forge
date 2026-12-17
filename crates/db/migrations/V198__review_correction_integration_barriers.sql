-- Durable barriers for same-repository commit-range corrections.
--
-- A canonical range correction may start only from the exact current integrated
-- head. While an earlier correction for the same Task and repository is still
-- pending (open, or completed without a terminal integration receipt), a later
-- correction cannot prepare or admit a provider Start. A successful, unchanged,
-- conflict, failed, or rejected integration is terminal for this prerequisite
-- fence; conflicts therefore remain explicit on their own WorkUnit instead of
-- becoming a permanent repository-wide blockade. An authorized newer review or
-- the existing explicit integration/recovery route can establish the next action.
--
-- The ownership projection also prevents a second active link for one immutable
-- finding. A pending owner defers overlapping completed triage output without a
-- new provider turn, rework round, or replacement WorkUnit. A genuinely newer
-- failing review may create a new correction after the earlier correction
-- integrated; automatic reports left over from an older HEAD are suppressed by
-- the source-level current-head check.
--
-- No historical row, trigger, view, or migration is edited.

PRAGMA foreign_keys = OFF;
BEGIN IMMEDIATE;
CREATE TEMP TABLE _v198_check(ok INTEGER NOT NULL CHECK(ok = 1));

CREATE INDEX idx_review_correction_link_task_repo_finding
    ON review_correction_link(task_id, repo_id, finding_id);

-- One row per immutable correction link and whether its WorkUnit still owns the
-- finding pending integration. `open` covers pending/running/awaiting-acceptance;
-- `completed` owns until a terminal repository integration receipt exists.
-- Integration `running` is not terminal.
CREATE VIEW review_correction_ownership AS
SELECT
    link.task_id,
    link.repo_id,
    link.finding_id,
    link.correction_work_unit_id,
    link.report_artifact_id,
    link.rowid AS link_rowid,
    CASE
        WHEN unit.status = 'open' THEN 1
        WHEN unit.status = 'completed' AND NOT EXISTS (
            SELECT 1
            FROM work_unit_repository_integration integration
            WHERE integration.task_id = link.task_id
              AND integration.repo_id = link.repo_id
              AND integration.work_unit_id = link.correction_work_unit_id
              AND integration.outcome IN
                  ('success', 'unchanged', 'conflict', 'failed', 'rejected')
        ) THEN 1
        ELSE 0
    END AS pending_owner
FROM review_correction_link AS link
JOIN work_unit AS unit
  ON unit.id = link.correction_work_unit_id
 AND unit.task_id = link.task_id;

-- The latest successful/unchanged integrated commit for each Task repository.
-- Conflict/failed/rejected attempts do not advance this head.
CREATE VIEW review_correction_current_integrated_head AS
SELECT
    latest.task_id,
    latest.repo_id,
    latest.target_after_sha AS head_sha
FROM work_unit_repository_integration AS latest
WHERE latest.outcome IN ('success', 'unchanged')
  AND latest.target_after_sha IS NOT NULL
  AND NOT EXISTS (
      SELECT 1
      FROM work_unit_repository_integration AS newer
      WHERE newer.task_id = latest.task_id
        AND newer.repo_id = latest.repo_id
        AND newer.outcome IN ('success', 'unchanged')
        AND newer.target_after_sha IS NOT NULL
        AND (newer.started_at, newer.id) > (latest.started_at, latest.id)
  );

-- A later correction in the same Task/repository waits for the earlier pending
-- correction. Different repositories and unrelated WorkUnits remain independent.
CREATE VIEW review_correction_pending_repo_barrier AS
SELECT DISTINCT
    candidate.task_id,
    candidate.correction_work_unit_id AS work_unit_id,
    candidate.repo_id
FROM review_correction_link AS candidate
JOIN review_correction_ownership AS blocker
  ON blocker.task_id = candidate.task_id
 AND blocker.repo_id = candidate.repo_id
 AND blocker.link_rowid < candidate.rowid
 AND blocker.pending_owner = 1
 AND blocker.correction_work_unit_id != candidate.correction_work_unit_id;

-- A correction Workspace prepared before another same-repository integration
-- advanced HEAD is stale. It is fenced rather than rebased or destroyed.
CREATE VIEW review_correction_stale_base_barrier AS
SELECT DISTINCT
    link.task_id,
    link.correction_work_unit_id AS work_unit_id,
    link.repo_id
FROM review_correction_link AS link
JOIN review_correction_ownership AS owner
  ON owner.correction_work_unit_id = link.correction_work_unit_id
 AND owner.finding_id = link.finding_id
 AND owner.task_id = link.task_id
 AND owner.repo_id = link.repo_id
JOIN workspace_scope AS scope
  ON scope.task_id = link.task_id
 AND scope.repo_id = link.repo_id
 AND scope.work_unit_id = link.correction_work_unit_id
 AND scope.scope_kind = 'work_unit'
JOIN workspace AS bound_workspace
  ON bound_workspace.id = scope.workspace_id
 AND bound_workspace.task_id = link.task_id
JOIN review_correction_current_integrated_head AS head
  ON head.task_id = link.task_id
 AND head.repo_id = link.repo_id
WHERE owner.pending_owner = 1
  AND bound_workspace.status = 'ready'
  AND bound_workspace.before_sha IS NOT head.head_sha;

CREATE VIEW review_correction_execution_barrier AS
SELECT task_id, work_unit_id, repo_id, 'pending_correction_prerequisite' AS reason
FROM review_correction_pending_repo_barrier
UNION
SELECT task_id, work_unit_id, repo_id, 'stale_integrated_base' AS reason
FROM review_correction_stale_base_barrier;

-- A concurrent triage cannot create another active link for one finding.
-- Pending ownership is the only comparison; a successful integration releases
-- the finding so a genuinely newer failing review may request the next correction.
CREATE TRIGGER review_correction_pending_owner_guard
BEFORE INSERT ON review_correction_link
WHEN EXISTS (
    SELECT 1
    FROM review_correction_ownership AS owner
    WHERE owner.task_id = NEW.task_id
      AND owner.repo_id = NEW.repo_id
      AND owner.finding_id = NEW.finding_id
      AND owner.correction_work_unit_id != NEW.correction_work_unit_id
      AND owner.pending_owner = 1
)
BEGIN
    SELECT RAISE(ABORT, 'FORGE_REVIEW_CORRECTION_OWNER_ACTIVE');
END;

-- Execution admission is the authoritative boundary. It does not depend on
-- dispatcher scheduling order, Agent capacity, or a service preflight.
CREATE TRIGGER review_correction_execution_barrier_guard
BEFORE INSERT ON execution
WHEN NEW.work_unit_id IS NOT NULL
 AND NEW.status = 'running'
 AND EXISTS (
     SELECT 1
     FROM review_correction_execution_barrier barrier
     WHERE barrier.task_id = NEW.task_id
       AND barrier.work_unit_id = NEW.work_unit_id
 )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING');
END;

-- Provider Start is a second boundary. An admitted Execution whose Workspace
-- became stale, or whose prerequisite correction is still pending, cannot start
-- the harness. A pending provider attempt remains retryable after the fence clears.
CREATE TRIGGER provider_start_review_correction_barrier_guard
BEFORE INSERT ON domain_event
WHEN NEW.event_type = 'execution.provider_start_attempted'
 AND NEW.entity_type = 'execution'
 AND EXISTS (
     SELECT 1
     FROM execution AS execution_row
     JOIN review_correction_execution_barrier AS barrier
       ON barrier.task_id = execution_row.task_id
      AND barrier.work_unit_id = execution_row.work_unit_id
     WHERE execution_row.id = NEW.entity_id
       AND execution_row.status = 'running'
 )
BEGIN
    SELECT RAISE(ABORT, 'FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING');
END;

INSERT INTO _v198_check SELECT NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check);
INSERT INTO _v198_check SELECT (SELECT integrity_check FROM pragma_integrity_check LIMIT 1) = 'ok';
DROP TABLE _v198_check;
INSERT INTO _migration(version, name, applied_at)
VALUES (198, 'review_correction_integration_barriers', strftime('%Y-%m-%dT%H:%M:%fZ','now'));
COMMIT;
PRAGMA foreign_keys = ON;
