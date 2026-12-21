-- New-task defaults only. Preserve every installed Task's authorized limits
-- and all consumed work. A Project change is not a Task authorization update.
CREATE TABLE project_autonomy_defaults (
    project_id TEXT PRIMARY KEY REFERENCES project(id) ON DELETE CASCADE,
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    max_turns INTEGER NOT NULL DEFAULT 256 CHECK (max_turns BETWEEN 1 AND 1000),
    max_quality_requests INTEGER NOT NULL DEFAULT 64 CHECK (max_quality_requests BETWEEN 1 AND 1000),
    max_rework_rounds INTEGER NOT NULL DEFAULT 64 CHECK (max_rework_rounds BETWEEN 1 AND 1000),
    max_route_requests INTEGER NOT NULL DEFAULT 16 CHECK (max_route_requests BETWEEN 1 AND 1000),
    updated_at TEXT NOT NULL
);

INSERT INTO project_autonomy_defaults(project_id, updated_at)
SELECT id, updated_at FROM project;

CREATE TABLE project_autonomy_limit_receipt (
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    idempotency_key TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    response_json TEXT NOT NULL CHECK (json_valid(response_json)),
    created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, idempotency_key)
);

CREATE TRIGGER project_autonomy_defaults_new_project
AFTER INSERT ON project
BEGIN
    INSERT INTO project_autonomy_defaults(project_id, updated_at)
    VALUES (NEW.id, NEW.updated_at);
END;

DROP TRIGGER task_autonomy_limits_new_task;
CREATE TRIGGER task_autonomy_limits_new_task
AFTER INSERT ON task_coordination
BEGIN
    INSERT INTO task_autonomy_limits(task_id, max_rework_rounds, max_route_requests, updated_at)
    SELECT NEW.task_id, d.max_rework_rounds, d.max_route_requests, NEW.updated_at
    FROM task t JOIN project_autonomy_defaults d ON d.project_id = t.project_id
    WHERE t.id = NEW.task_id;

    UPDATE task_coordination
    SET max_turns = (SELECT d.max_turns FROM task t
                    JOIN project_autonomy_defaults d ON d.project_id = t.project_id
                    WHERE t.id = NEW.task_id),
        max_quality_requests = (SELECT d.max_quality_requests FROM task t
                    JOIN project_autonomy_defaults d ON d.project_id = t.project_id
                    WHERE t.id = NEW.task_id)
    WHERE task_id = NEW.task_id;
END;
