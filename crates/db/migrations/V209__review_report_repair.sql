-- Expand the closed typed coordinator output set while preserving all
-- existing action receipts and their Execution provenance guard.
PRAGMA legacy_alter_table = ON;
CREATE TABLE orchestrator_action_v209 (
    execution_id    TEXT NOT NULL REFERENCES execution(id) ON DELETE RESTRICT,
    action_index    INTEGER NOT NULL CHECK (action_index >= 0),
    action_type     TEXT NOT NULL CHECK (action_type IN ('message', 'handoff', 'work_unit', 'proposal', 'review_report_repair')),
    action_digest   TEXT NOT NULL,
    result_id       TEXT NOT NULL UNIQUE,
    state           TEXT NOT NULL CHECK (state IN ('reserved', 'completed')),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY(execution_id, action_index)
);
INSERT INTO orchestrator_action_v209 SELECT * FROM orchestrator_action;
DROP TRIGGER orchestrator_action_identity_immutable;
DROP TRIGGER orchestrator_action_completion_guard;
DROP TRIGGER orchestrator_action_delete_guard;
DROP TRIGGER orchestrator_action_execution_guard;
DROP TABLE orchestrator_action;
ALTER TABLE orchestrator_action_v209 RENAME TO orchestrator_action;
PRAGMA legacy_alter_table = OFF;
CREATE TRIGGER orchestrator_action_identity_immutable
BEFORE UPDATE OF execution_id, action_index, action_type, action_digest, result_id, created_at
ON orchestrator_action
BEGIN
    SELECT RAISE(ABORT, 'orchestrator action replay identity is immutable');
END;
CREATE TRIGGER orchestrator_action_completion_guard
BEFORE UPDATE OF state ON orchestrator_action
WHEN OLD.state = 'completed' AND NEW.state != 'completed'
BEGIN
    SELECT RAISE(ABORT, 'completed orchestrator action cannot be reopened');
END;
CREATE TRIGGER orchestrator_action_delete_guard
BEFORE DELETE ON orchestrator_action
WHEN NOT EXISTS (
    SELECT 1 FROM execution e
    JOIN task t ON t.id = e.task_id
    JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE e.id = OLD.execution_id
)
BEGIN
    SELECT RAISE(ABORT, 'orchestrator action history can only be removed by guarded Project teardown');
END;
CREATE TRIGGER orchestrator_action_execution_guard
BEFORE INSERT ON orchestrator_action
WHEN NOT EXISTS (
    SELECT 1 FROM execution AS execution
    JOIN orchestrator_wake_execution AS attempt
      ON attempt.execution_id = execution.id
    JOIN orchestrator_wake AS wake ON wake.id = attempt.wake_id
    JOIN task_role AS role ON role.id = wake.task_role_id
    JOIN role_membership AS member
      ON member.task_role_id = wake.task_role_id
     AND member.actor_kind = wake.actor_kind
     AND member.actor_id = wake.actor_id
     AND member.status = 'active'
    WHERE execution.id = NEW.execution_id
      AND EXISTS (SELECT 1 FROM execution_task_role_authority authority JOIN json_each(authority.capabilities_json) capability WHERE authority.execution_id = execution.id AND capability.type = 'text' AND capability.value = 'orchestration')
      AND execution.status = 'completed'
      AND role.task_id = wake.task_id
      AND EXISTS (SELECT 1 FROM task_role_capability_configuration configuration JOIN json_each(configuration.configuration_json, '$.capabilities') capability WHERE configuration.task_role_id = role.id AND capability.type = 'text' AND capability.value = 'orchestration')
      AND role.version = wake.task_role_version
      AND role.policy_json = wake.task_role_policy_json
      AND role.coordination_mode IS wake.coordination_mode
)
BEGIN
    SELECT RAISE(ABORT, 'orchestrator action requires completed Execution and unchanged current TaskRole policy');
END;

-- INV-016/018/030/038: a malformed range report is repaired by its exact
-- independent reviewer under an explicit coordinator action. No verdict,
-- original Execution, subject, failure receipt or Human answer is rewritten.
CREATE TABLE review_report_repair (
    source_execution_id TEXT PRIMARY KEY REFERENCES execution(id) ON DELETE RESTRICT,
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE RESTRICT,
    work_unit_id TEXT NOT NULL REFERENCES work_unit(id) ON DELETE RESTRICT,
    work_unit_version INTEGER NOT NULL,
    checkpoint_id TEXT NOT NULL REFERENCES review_checkpoint(id) ON DELETE RESTRICT,
    range_id TEXT NOT NULL REFERENCES review_range(id) ON DELETE RESTRICT,
    input_findings_digest TEXT NOT NULL,
    authorization_version INTEGER NOT NULL,
    team_digest TEXT NOT NULL,
    envelope_digest TEXT NOT NULL,
    requested_event_id TEXT NOT NULL REFERENCES domain_event(id) ON DELETE RESTRICT,
    state TEXT NOT NULL CHECK(state IN ('queued','authorized','retrying','reported','superseded')),
    coordinator_execution_id TEXT REFERENCES execution(id) ON DELETE RESTRICT,
    retry_execution_id TEXT UNIQUE REFERENCES execution(id) ON DELETE RESTRICT,
    version INTEGER NOT NULL DEFAULT 1 CHECK(version > 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_review_report_repair_task ON review_report_repair(task_id,state,created_at);

CREATE VIEW review_report_repair_source_current AS
SELECT repair.*, source.actor_kind,source.actor_id,source.error AS validation_error
FROM review_report_repair repair
JOIN execution source ON source.id=repair.source_execution_id
 AND source.task_id=repair.task_id AND source.status='failed' AND source.actor_kind='agent'
 AND source.work_unit_id=repair.work_unit_id AND source.work_unit_version=repair.work_unit_version
JOIN work_unit unit ON unit.id=repair.work_unit_id AND unit.task_id=repair.task_id
 AND unit.version=repair.work_unit_version AND unit.status='open'
 AND unit.role=source.role AND unit.assigned_actor_kind=source.actor_kind
 AND unit.assigned_actor_id=source.actor_id
JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=unit.id
 AND frozen.task_id=unit.task_id AND frozen.range_id=repair.range_id
 AND frozen.checkpoint_id=repair.checkpoint_id
 AND frozen.input_findings_digest=repair.input_findings_digest
JOIN review_checkpoint checkpoint ON checkpoint.id=frozen.checkpoint_id
 AND checkpoint.state IN ('pending','in_review')
JOIN task_coordination coordination ON coordination.task_id=repair.task_id
 AND coordination.authorization_version=repair.authorization_version
 AND coordination.team_digest=repair.team_digest AND coordination.envelope_digest=repair.envelope_digest
 AND coordination.revoked_at IS NULL AND coordination.team_stale=0 AND coordination.mode!='manual'
JOIN task_role role ON role.task_id=unit.task_id AND role.role=unit.role
JOIN role_membership member ON member.task_role_id=role.id
 AND member.actor_kind=source.actor_kind AND member.actor_id=source.actor_id AND member.status='active'
JOIN task_role_capability_configuration capability ON capability.task_role_id=role.id
WHERE EXISTS(SELECT 1 FROM json_each(capability.configuration_json,'$.capabilities') WHERE value='formal_review')
 AND source.id=(SELECT latest.id FROM execution latest WHERE latest.work_unit_id=unit.id
                ORDER BY latest.created_at DESC,latest.id DESC LIMIT 1)
 AND instr(source.error,'completed Review Execution result could not be materialized: coordination review.report.invalid_findings:')=1;

CREATE TRIGGER review_report_repair_insert_guard BEFORE INSERT ON review_report_repair
WHEN NOT EXISTS(
 SELECT 1 FROM execution source JOIN work_unit unit ON unit.id=source.work_unit_id
 JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=unit.id
 JOIN task_coordination coordination ON coordination.task_id=unit.task_id
 JOIN domain_event event ON event.id=NEW.requested_event_id
 WHERE source.id=NEW.source_execution_id AND source.status='failed' AND source.actor_kind='agent'
  AND source.task_id=NEW.task_id AND unit.id=NEW.work_unit_id
  AND source.work_unit_version=NEW.work_unit_version AND unit.version=NEW.work_unit_version
  AND unit.status='open' AND source.actor_kind=unit.assigned_actor_kind AND source.actor_id=unit.assigned_actor_id
  AND source.role=unit.role AND frozen.task_id=NEW.task_id
  AND frozen.checkpoint_id=NEW.checkpoint_id AND frozen.range_id=NEW.range_id
  AND frozen.input_findings_digest=NEW.input_findings_digest
  AND coordination.authorization_version=NEW.authorization_version
  AND coordination.team_digest=NEW.team_digest AND coordination.envelope_digest=NEW.envelope_digest
  AND event.scope_type='task' AND event.scope_id=NEW.task_id
  AND event.event_type IN ('task.rework_requested','task.retry_budget_exhausted')
  AND json_extract(event.payload_json,'$.failure_ref')=source.id
  AND NEW.state='queued' AND NEW.version=1
  AND NEW.coordinator_execution_id IS NULL AND NEW.retry_execution_id IS NULL
  AND instr(source.error,'completed Review Execution result could not be materialized: coordination review.report.invalid_findings:')=1
)
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_REPORT_REPAIR_SOURCE_MISMATCH'); END;

CREATE TRIGGER review_report_repair_authorize_guard BEFORE UPDATE ON review_report_repair
WHEN NEW.source_execution_id IS NOT OLD.source_execution_id
 OR NEW.task_id IS NOT OLD.task_id OR NEW.work_unit_id IS NOT OLD.work_unit_id
 OR NEW.work_unit_version IS NOT OLD.work_unit_version OR NEW.checkpoint_id IS NOT OLD.checkpoint_id
 OR NEW.range_id IS NOT OLD.range_id OR NEW.input_findings_digest IS NOT OLD.input_findings_digest
 OR NEW.authorization_version IS NOT OLD.authorization_version OR NEW.team_digest IS NOT OLD.team_digest
 OR NEW.envelope_digest IS NOT OLD.envelope_digest OR NEW.created_at IS NOT OLD.created_at
 OR NOT EXISTS(SELECT 1 FROM domain_event event WHERE event.id=NEW.requested_event_id
     AND event.scope_type='task' AND event.scope_id=NEW.task_id
     AND event.event_type IN ('task.rework_requested','task.retry_budget_exhausted')
     AND json_extract(event.payload_json,'$.failure_ref')=NEW.source_execution_id)
 OR NEW.version != OLD.version+1
 OR (NEW.state='authorized' AND NOT EXISTS(
   SELECT 1 FROM review_report_repair_source_current current
   JOIN task_coordination coordination ON coordination.task_id=current.task_id
   JOIN execution coordinator ON coordinator.id=NEW.coordinator_execution_id
    AND coordinator.task_id=current.task_id AND coordinator.status='completed'
    AND coordinator.actor_kind=coordination.coordinator_actor_kind
    AND coordinator.actor_id=coordination.coordinator_actor_id
   JOIN orchestrator_wake_execution attempt ON attempt.execution_id=coordinator.id
   JOIN orchestrator_wake wake ON wake.id=attempt.wake_id AND attempt.attempt_number=(SELECT MAX(a.attempt_number) FROM orchestrator_wake_execution a WHERE a.wake_id=wake.id)
    AND wake.task_id=current.task_id AND wake.event_id=OLD.requested_event_id
   JOIN task_dispatch dispatch ON dispatch.task_id=current.task_id AND dispatch.state='running'
   JOIN task_lifecycle lifecycle ON lifecycle.task_id=current.task_id AND lifecycle.state IN ('ready','active')
   WHERE current.source_execution_id=OLD.source_execution_id AND OLD.state='queued'
 ))
 OR (NEW.state='retrying' AND NOT EXISTS(
   SELECT 1 FROM execution child JOIN work_unit unit ON unit.id=child.work_unit_id
   JOIN execution source ON source.id=OLD.source_execution_id
   WHERE OLD.state='authorized' AND child.id=NEW.retry_execution_id
    AND child.task_id=OLD.task_id AND child.work_unit_id=OLD.work_unit_id
    AND child.work_unit_version=OLD.work_unit_version AND child.status IN ('running','pending')
    AND child.actor_kind=source.actor_kind AND child.actor_id=source.actor_id AND child.role=source.role
    AND unit.version=OLD.work_unit_version AND unit.assigned_actor_kind=child.actor_kind
    AND unit.assigned_actor_id=child.actor_id
 ))
 OR (NEW.state='reported' AND NOT EXISTS(
   SELECT 1 FROM review_range_report report WHERE OLD.state='retrying'
    AND report.execution_id=OLD.retry_execution_id AND report.task_id=OLD.task_id
    AND report.review_work_unit_id=OLD.work_unit_id AND report.range_id=OLD.range_id
    AND report.checkpoint_id=OLD.checkpoint_id
 ))
 OR (NEW.state='queued' AND (OLD.state!='queued' OR NEW.coordinator_execution_id IS NOT NULL
       OR NEW.retry_execution_id IS NOT NULL))
 OR (NEW.state='superseded' AND OLD.state NOT IN ('queued','authorized','retrying'))
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_REPORT_REPAIR_STALE'); END;

CREATE TRIGGER review_report_repair_dispatch_guard BEFORE INSERT ON execution
WHEN NEW.work_unit_id IS NOT NULL AND EXISTS(
 SELECT 1 FROM execution source JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=source.work_unit_id
 WHERE source.work_unit_id=NEW.work_unit_id AND source.status='failed'
  AND source.work_unit_version=NEW.work_unit_version
  AND source.actor_kind=NEW.actor_kind AND source.actor_id=NEW.actor_id
  AND source.id=(SELECT latest.id FROM execution latest WHERE latest.work_unit_id=NEW.work_unit_id
                 ORDER BY latest.created_at DESC,latest.id DESC LIMIT 1)
  AND instr(source.error,'completed Review Execution result could not be materialized: coordination review.report.invalid_findings:')=1
  AND EXISTS(SELECT 1 FROM task_coordination c WHERE c.task_id=source.task_id AND c.mode!='manual' AND c.coordinator_actor_kind='agent' AND c.revoked_at IS NULL AND c.team_stale=0)
  AND NOT EXISTS(SELECT 1 FROM review_report_repair_source_current current
    WHERE current.source_execution_id=source.id AND current.state='authorized')
)
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_REPORT_REPAIR_NOT_AUTHORIZED'); END;
CREATE TRIGGER review_report_repair_bind_retry AFTER INSERT ON execution
WHEN NEW.work_unit_id IS NOT NULL
BEGIN
 UPDATE review_report_repair SET state='retrying',retry_execution_id=NEW.id,version=version+1,updated_at=NEW.created_at
 WHERE work_unit_id=NEW.work_unit_id AND work_unit_version=NEW.work_unit_version AND state='authorized';
END;
