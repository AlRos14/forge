-- A recovery is a new bounded coordination plan, never a rewrite of a failed
-- integration receipt or permission to write the Task integration workspace.
CREATE TABLE work_unit_integration_recovery (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    integration_id TEXT NOT NULL REFERENCES work_unit_integration(id) ON DELETE RESTRICT,
    source_work_unit_id TEXT NOT NULL REFERENCES work_unit(id) ON DELETE RESTRICT,
    source_execution_id TEXT NOT NULL REFERENCES execution(id) ON DELETE RESTRICT,
    source_work_unit_version INTEGER NOT NULL,
    sources_json TEXT NOT NULL CHECK (json_valid(sources_json)),
    authorization_version INTEGER NOT NULL,
    team_digest TEXT NOT NULL,
    envelope_digest TEXT NOT NULL,
    brief_json TEXT NOT NULL CHECK (json_valid(brief_json)),
    request_id TEXT UNIQUE REFERENCES task_coordination_request(id) ON DELETE RESTRICT,
    recovery_work_unit_id TEXT UNIQUE REFERENCES work_unit(id) ON DELETE RESTRICT,
    state TEXT NOT NULL CHECK (state IN ('queued','planning','working','integrating','reviewing','finalizing','resolved','blocked','superseded')),
    detail TEXT,
    verified_targets_json TEXT CHECK (verified_targets_json IS NULL OR json_valid(verified_targets_json)),
    last_review_observation_json TEXT CHECK (last_review_observation_json IS NULL OR json_valid(last_review_observation_json)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(integration_id,authorization_version),
    UNIQUE(source_work_unit_id,source_work_unit_version,authorization_version)
);
CREATE INDEX idx_integration_recovery_task_state ON work_unit_integration_recovery(task_id,state);
CREATE TRIGGER integration_recovery_source_immutable
BEFORE UPDATE ON work_unit_integration_recovery
WHEN NEW.id IS NOT OLD.id OR NEW.task_id IS NOT OLD.task_id
 OR NEW.integration_id IS NOT OLD.integration_id
 OR NEW.source_work_unit_id IS NOT OLD.source_work_unit_id
 OR NEW.source_execution_id IS NOT OLD.source_execution_id
 OR NEW.source_work_unit_version IS NOT OLD.source_work_unit_version
 OR NEW.sources_json IS NOT OLD.sources_json
 OR NEW.authorization_version IS NOT OLD.authorization_version
 OR NEW.team_digest IS NOT OLD.team_digest OR NEW.envelope_digest IS NOT OLD.envelope_digest
 OR NEW.brief_json IS NOT OLD.brief_json OR NEW.created_at IS NOT OLD.created_at
 OR (OLD.request_id IS NOT NULL AND NEW.request_id IS NOT OLD.request_id)
 OR (OLD.recovery_work_unit_id IS NOT NULL AND NEW.recovery_work_unit_id IS NOT OLD.recovery_work_unit_id)
 OR (OLD.state IN ('resolved','superseded') AND NEW.state IS NOT OLD.state)
BEGIN SELECT RAISE(ABORT,'integration recovery source and completed resolution are immutable'); END;

-- The automatic planning request spends the normal coordinator budget. Its
-- authority is rechecked in the same transaction that creates the request.
CREATE TRIGGER integration_recovery_plan_authority
BEFORE INSERT ON task_coordination_request
WHEN NEW.idempotency_key LIKE 'integration-recovery-plan:%'
 AND NOT EXISTS (
 SELECT 1 FROM work_unit_integration_recovery r
 JOIN task_coordination c ON c.task_id=r.task_id
 JOIN task_dispatch d ON d.task_id=r.task_id
 JOIN task_lifecycle l ON l.task_id=r.task_id
 JOIN work_unit_integration i ON i.id=r.integration_id
 JOIN work_unit u ON u.id=r.source_work_unit_id
 JOIN execution e ON e.id=r.source_execution_id AND e.task_id=r.task_id
   AND e.work_unit_id=u.id AND e.work_unit_version=u.version-1 AND e.status='completed'
 WHERE NEW.idempotency_key='integration-recovery-plan:'||r.id
 AND NEW.task_id=r.task_id AND NEW.authorization_version=r.authorization_version
 AND NEW.kind='work_unit_plan' AND NEW.brief_json=r.brief_json
 AND c.authorization_version=r.authorization_version AND c.team_digest=r.team_digest
 AND c.envelope_digest=r.envelope_digest AND c.mode='prepare_and_execute'
 AND c.revoked_at IS NULL AND c.team_stale=0 AND d.state='running'
 AND l.state IN ('backlog','ready','active')
 AND json_extract(c.envelope_json,'$.allow_repository_write')=1
 AND json_extract(c.envelope_json,'$.allow_integration')=1
 AND i.task_id=r.task_id AND i.work_unit_id=u.id AND i.execution_id=r.source_execution_id
 AND i.outcome='conflict' AND u.status='completed' AND u.version=r.source_work_unit_version
 AND NOT EXISTS (SELECT 1 FROM work_unit_integration s WHERE s.work_unit_id=u.id AND s.outcome='success')
 )
BEGIN SELECT RAISE(ABORT,'integration recovery planning authority is stale'); END;

-- Finalization uses ordinary serialized integration. The reserved key is
-- admitted only after Rust has verified source ancestry and passing coverage
-- of these exact target heads. A pause/revocation/team race wins atomically.
CREATE TRIGGER integration_recovery_settlement_authority
BEFORE INSERT ON work_unit_integration
WHEN NEW.operation_idempotency_key LIKE 'integration-recovery-settle:%'
 AND NOT EXISTS (
 SELECT 1 FROM work_unit_integration_recovery r
 JOIN task_coordination c ON c.task_id=r.task_id
 JOIN task_dispatch d ON d.task_id=r.task_id
 JOIN task_lifecycle l ON l.task_id=r.task_id
 JOIN work_unit u ON u.id=r.source_work_unit_id
 JOIN work_unit recovered ON recovered.id=r.recovery_work_unit_id
 JOIN task_coordination_request request ON request.id=r.request_id AND request.task_id=r.task_id
 JOIN task_coordination_materialization m ON m.plan_artifact_id=request.plan_artifact_id
   AND m.task_id=r.task_id AND m.authorization_version=r.authorization_version
 WHERE recovered.id IN (SELECT value FROM json_each(m.work_unit_ids_json))
 AND NEW.operation_idempotency_key='integration-recovery-settle:'||r.id
 AND NEW.task_id=r.task_id AND NEW.work_unit_id=r.source_work_unit_id
 AND NEW.execution_id=r.source_execution_id AND u.version=r.source_work_unit_version
 AND u.status='completed' AND recovered.status='completed' AND r.state='finalizing'
 AND c.authorization_version=r.authorization_version AND c.team_digest=r.team_digest
 AND c.envelope_digest=r.envelope_digest AND c.mode='prepare_and_execute'
 AND c.revoked_at IS NULL AND c.team_stale=0 AND d.state='running'
 AND l.state IN ('backlog','ready','active')
 AND json_extract(c.envelope_json,'$.allow_repository_write')=1
 AND json_extract(c.envelope_json,'$.allow_integration')=1
 AND EXISTS (SELECT 1 FROM work_unit_integration success
             WHERE success.work_unit_id=recovered.id AND success.outcome='success')
 AND EXISTS (SELECT 1 FROM json_each(r.verified_targets_json) target
             WHERE json_extract(target.value,'$.workspace_id')=NEW.target_workspace_id
               AND json_extract(target.value,'$.head')=NEW.target_before_sha)
 AND NOT EXISTS (
     SELECT 1 FROM json_each(r.verified_targets_json) proof
     WHERE NOT EXISTS (SELECT 1 FROM task_review_policy_revision policy
                       WHERE policy.task_id=r.task_id AND policy.state='current'
                         AND policy.digest=json_extract(proof.value,'$.policy_digest')
                         AND policy.revision=json_extract(proof.value,'$.policy_revision'))
        OR NOT EXISTS (SELECT 1 FROM task_review_coverage_state coverage
                       WHERE coverage.task_id=r.task_id
                         AND coverage.repo_id=json_extract(proof.value,'$.repo_id')
                         AND coverage.revision=json_extract(proof.value,'$.coverage_revision'))
 )
 )
BEGIN SELECT RAISE(ABORT,'integration recovery settlement authority or reviewed target is stale'); END;
CREATE TRIGGER integration_recovery_repository_target
BEFORE INSERT ON work_unit_repository_integration
WHEN EXISTS (SELECT 1 FROM work_unit_integration p WHERE p.id=NEW.work_unit_integration_id
             AND p.operation_idempotency_key LIKE 'integration-recovery-settle:%')
 AND NOT EXISTS (
 SELECT 1 FROM work_unit_integration p JOIN work_unit_integration_recovery r
 ON p.operation_idempotency_key='integration-recovery-settle:'||r.id,
 json_each(r.verified_targets_json) target, json_each(r.sources_json) source
 WHERE p.id=NEW.work_unit_integration_id
 AND json_extract(target.value,'$.repo_id')=NEW.repo_id
 AND json_extract(target.value,'$.head')=NEW.target_before_sha
 AND json_extract(source.value,'$.repo_id')=NEW.repo_id
 AND json_extract(source.value,'$.source_sha')=NEW.source_sha
 )
BEGIN SELECT RAISE(ABORT,'integration recovery repository source or reviewed target changed'); END;
