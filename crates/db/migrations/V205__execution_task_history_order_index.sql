-- Keep Task-scoped history pagination on the index before loading large frozen
-- prompts/configuration. Preserve the existing ordering and every stored row.
CREATE INDEX idx_execution_task_created_id
    ON execution(task_id, created_at DESC, id DESC);
