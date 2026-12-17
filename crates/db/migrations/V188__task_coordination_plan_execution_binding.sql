-- Explicit Human execution of an approved coordination plan after a compatible
-- authorization change. The plan Artifact, its original authorization version,
-- and its request remain immutable; this ledger records the exact current
-- authorization that materializes and launches the same plan.
CREATE TABLE task_coordination_plan_authorization_binding (
    id                          TEXT PRIMARY KEY,
    task_id                     TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    plan_artifact_id            TEXT NOT NULL
                                    REFERENCES task_coordination_plan(artifact_id)
                                    ON DELETE RESTRICT,
    plan_request_id             TEXT NOT NULL
                                    REFERENCES task_coordination_request(id)
                                    ON DELETE RESTRICT,
    plan_digest                 TEXT NOT NULL CHECK (length(plan_digest) = 64),
    plan_authorization_version  INTEGER NOT NULL
                                    CHECK (plan_authorization_version >= 1),
    plan_version                INTEGER NOT NULL CHECK (plan_version >= 1),
    task_version                INTEGER NOT NULL CHECK (task_version >= 1),
    authorization_version       INTEGER NOT NULL CHECK (authorization_version >= 1),
    team_digest                 TEXT NOT NULL CHECK (length(team_digest) = 64),
    envelope_digest             TEXT NOT NULL CHECK (length(envelope_digest) = 64),
    coordinator_task_role_id    TEXT NOT NULL
                                    REFERENCES task_role(id) ON DELETE RESTRICT,
    coordinator_actor_kind      TEXT NOT NULL
                                    CHECK (coordinator_actor_kind IN ('human', 'agent')),
    coordinator_actor_id        TEXT NOT NULL
                                    CHECK (length(trim(coordinator_actor_id)) > 0),
    request_execution_id        TEXT NOT NULL
                                    REFERENCES execution(id) ON DELETE RESTRICT,
    bound_by                    TEXT NOT NULL REFERENCES user(id) ON DELETE RESTRICT,
    idempotency_key             TEXT NOT NULL
                                    CHECK (length(trim(idempotency_key)) BETWEEN 1 AND 256),
    request_digest              TEXT NOT NULL CHECK (length(request_digest) = 64),
    created_at                  TEXT NOT NULL,
    CHECK (plan_authorization_version != authorization_version),
    UNIQUE(plan_artifact_id, authorization_version),
    UNIQUE(task_id, idempotency_key)
);

CREATE INDEX idx_task_coordination_plan_authorization_binding_task
    ON task_coordination_plan_authorization_binding(task_id, created_at DESC, id DESC);

CREATE TRIGGER task_coordination_plan_authorization_binding_immutable_update
BEFORE UPDATE ON task_coordination_plan_authorization_binding
BEGIN
    SELECT RAISE(ABORT, 'Task coordination plan authorization bindings are immutable');
END;

CREATE TRIGGER task_coordination_plan_authorization_binding_immutable_delete
BEFORE DELETE ON task_coordination_plan_authorization_binding
WHEN NOT EXISTS (
    SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id = t.project_id
    WHERE t.id = OLD.task_id
)
BEGIN
    SELECT RAISE(ABORT, 'Task coordination plan authorization bindings are immutable outside Project teardown');
END;
