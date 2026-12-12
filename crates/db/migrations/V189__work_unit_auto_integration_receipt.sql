-- Deterministic local continuation of an exact authorized plan/quality/rework
-- result. A running TaskDispatcher may integrate only the exact completed
-- WorkUnit result whose current prepare_and_execute authorization, team,
-- envelope, Task dispatch, lifecycle, caller, and immutable source still match.
-- The receipt is written in the same BEGIN IMMEDIATE transaction as the parent
-- work_unit_integration row, so a restart replays the same idempotency key
-- instead of creating a fresh automatic attempt.
CREATE TABLE work_unit_auto_integration_receipt (
    id                          TEXT PRIMARY KEY,
    task_id                     TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    work_unit_id                TEXT NOT NULL,
    work_unit_version           INTEGER NOT NULL CHECK (work_unit_version >= 1),
    execution_id                TEXT NOT NULL,
    work_unit_integration_id    TEXT REFERENCES work_unit_integration(id) ON DELETE RESTRICT,
    idempotency_key             TEXT NOT NULL
                                    CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 256),
    source_kind                 TEXT NOT NULL
                                    CHECK (source_kind IN ('plan_materialization',
                                                           'quality_request',
                                                           'rework_intent')),
    source_id                   TEXT NOT NULL CHECK (length(trim(source_id)) > 0),
    source_version              INTEGER CHECK (source_version IS NULL OR source_version >= 0),
    source_digest               TEXT NOT NULL CHECK (length(source_digest) = 64),
    plan_artifact_id            TEXT REFERENCES artifact(id) ON DELETE RESTRICT,
    plan_digest                 TEXT CHECK (plan_digest IS NULL OR length(plan_digest) = 64),
    authorization_binding_id    TEXT
                                    REFERENCES task_coordination_plan_authorization_binding(id)
                                    ON DELETE RESTRICT,
    authorization_version       INTEGER NOT NULL CHECK (authorization_version >= 1),
    team_digest                 TEXT NOT NULL CHECK (length(team_digest) = 64),
    envelope_digest             TEXT NOT NULL CHECK (length(envelope_digest) = 64),
    caller_user_id              TEXT NOT NULL REFERENCES user(id) ON DELETE RESTRICT,
    dispatch_version            INTEGER NOT NULL CHECK (dispatch_version >= 1),
    lifecycle_version           INTEGER NOT NULL CHECK (lifecycle_version >= 1),
    lifecycle_state             TEXT NOT NULL
                                    CHECK (lifecycle_state IN ('backlog', 'ready', 'active')),
    state                       TEXT NOT NULL
                                    CHECK (state IN ('running', 'succeeded', 'conflict', 'failed')),
    failure_code                TEXT,
    failure_message             TEXT,
    created_at                  TEXT NOT NULL,
    updated_at                  TEXT NOT NULL,
    finished_at                 TEXT,
    UNIQUE(task_id, idempotency_key),
    UNIQUE(task_id, work_unit_id, execution_id),
    UNIQUE(work_unit_integration_id),
    CHECK (
        (state = 'running' AND finished_at IS NULL
         AND work_unit_integration_id IS NOT NULL
         AND failure_code IS NULL AND failure_message IS NULL)
        OR (state = 'succeeded' AND finished_at IS NOT NULL
            AND work_unit_integration_id IS NOT NULL
            AND failure_code IS NULL AND failure_message IS NULL)
        OR (state IN ('conflict', 'failed') AND finished_at IS NOT NULL
            AND failure_code IS NOT NULL)
    ),
    CHECK (source_kind != 'plan_materialization'
           OR (plan_artifact_id IS NOT NULL AND plan_digest IS NOT NULL)),
    FOREIGN KEY (work_unit_id, task_id)
        REFERENCES work_unit(id, task_id) ON DELETE RESTRICT,
    FOREIGN KEY (execution_id, task_id)
        REFERENCES execution(id, task_id) ON DELETE RESTRICT
);

CREATE INDEX idx_work_unit_auto_integration_task
    ON work_unit_auto_integration_receipt(task_id, created_at DESC, id DESC);
CREATE INDEX idx_work_unit_auto_integration_work_unit
    ON work_unit_auto_integration_receipt(work_unit_id, created_at DESC, id DESC);

CREATE TRIGGER work_unit_auto_integration_receipt_identity_immutable
BEFORE UPDATE ON work_unit_auto_integration_receipt
WHEN NEW.task_id IS NOT OLD.task_id
  OR NEW.work_unit_id IS NOT OLD.work_unit_id
  OR NEW.work_unit_version IS NOT OLD.work_unit_version
  OR NEW.execution_id IS NOT OLD.execution_id
  OR NEW.idempotency_key IS NOT OLD.idempotency_key
  OR NEW.source_kind IS NOT OLD.source_kind
  OR NEW.source_id IS NOT OLD.source_id
  OR NEW.source_version IS NOT OLD.source_version
  OR NEW.source_digest IS NOT OLD.source_digest
  OR NEW.plan_artifact_id IS NOT OLD.plan_artifact_id
  OR NEW.plan_digest IS NOT OLD.plan_digest
  OR NEW.authorization_binding_id IS NOT OLD.authorization_binding_id
  OR NEW.authorization_version IS NOT OLD.authorization_version
  OR NEW.team_digest IS NOT OLD.team_digest
  OR NEW.envelope_digest IS NOT OLD.envelope_digest
  OR NEW.caller_user_id IS NOT OLD.caller_user_id
  OR NEW.dispatch_version IS NOT OLD.dispatch_version
  OR NEW.lifecycle_version IS NOT OLD.lifecycle_version
  OR NEW.lifecycle_state IS NOT OLD.lifecycle_state
  OR NEW.created_at IS NOT OLD.created_at
BEGIN
    SELECT RAISE(ABORT, 'WorkUnit auto-integration receipt identity is immutable');
END;

CREATE TRIGGER work_unit_auto_integration_receipt_terminal_immutable
BEFORE UPDATE ON work_unit_auto_integration_receipt
WHEN OLD.state != 'running'
BEGIN
    SELECT RAISE(ABORT, 'terminal WorkUnit auto-integration receipt is immutable');
END;

CREATE TRIGGER work_unit_auto_integration_receipt_delete_guard
BEFORE DELETE ON work_unit_auto_integration_receipt
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'WorkUnit auto-integration receipts are immutable outside Project teardown');
END;

-- A successful receipt is an exact integration fact, never a projection from
-- successful children or an empty result list under a failed parent.
CREATE TRIGGER work_unit_auto_integration_success_insert_guard
BEFORE INSERT ON work_unit_auto_integration_receipt
WHEN NEW.state = 'succeeded' AND NOT EXISTS (
    SELECT 1 FROM work_unit_integration parent
    WHERE parent.id = NEW.work_unit_integration_id AND parent.task_id = NEW.task_id
      AND parent.work_unit_id = NEW.work_unit_id AND parent.execution_id = NEW.execution_id
      AND parent.outcome = 'success'
)
BEGIN
    SELECT RAISE(ABORT, 'Automatic integration success requires its exact successful parent');
END;

CREATE TRIGGER work_unit_auto_integration_success_update_guard
BEFORE UPDATE ON work_unit_auto_integration_receipt
WHEN NEW.state = 'succeeded' AND NOT EXISTS (
    SELECT 1 FROM work_unit_integration parent
    WHERE parent.id = NEW.work_unit_integration_id AND parent.task_id = NEW.task_id
      AND parent.work_unit_id = NEW.work_unit_id AND parent.execution_id = NEW.execution_id
      AND parent.outcome = 'success'
)
BEGIN
    SELECT RAISE(ABORT, 'Automatic integration success requires its exact successful parent');
END;
