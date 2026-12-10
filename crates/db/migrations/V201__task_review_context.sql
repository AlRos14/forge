-- Human-supplied review context is immutable input, never a ReviewReport or verdict.
CREATE TABLE task_review_context (
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    content_json TEXT NOT NULL CHECK(json_valid(content_json) AND json_type(content_json)='array'),
    media_checksums_json TEXT NOT NULL CHECK(json_valid(media_checksums_json)),
    content_digest TEXT NOT NULL CHECK(length(content_digest)=64),
    created_by TEXT NOT NULL REFERENCES user(id),
    created_at TEXT NOT NULL,
    idempotency_key TEXT NOT NULL CHECK(length(idempotency_key) BETWEEN 1 AND 256),
    request_digest TEXT NOT NULL,
    PRIMARY KEY(task_id,revision),
    UNIQUE(task_id,idempotency_key)
);
CREATE TRIGGER task_review_context_immutable_update BEFORE UPDATE ON task_review_context
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_CONTEXT_IMMUTABLE'); END;
CREATE TRIGGER task_review_context_immutable_delete BEFORE DELETE ON task_review_context
WHEN NOT EXISTS(SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id=t.project_id WHERE t.id=OLD.task_id)
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_CONTEXT_IMMUTABLE'); END;

-- A trigger pins even empty revisions in the same transaction that freezes the
-- review range. No context is retroactively attached to an existing reviewer.
CREATE TABLE review_work_unit_context (
    work_unit_id TEXT PRIMARY KEY REFERENCES work_unit(id) ON DELETE RESTRICT,
    task_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    FOREIGN KEY(task_id,revision) REFERENCES task_review_context(task_id,revision) ON DELETE RESTRICT
);
CREATE TRIGGER review_work_unit_context_pin AFTER INSERT ON work_unit_review_range
BEGIN
    INSERT INTO review_work_unit_context(work_unit_id,task_id,revision)
    SELECT NEW.review_work_unit_id,NEW.task_id,MAX(revision) FROM task_review_context
    WHERE task_id=NEW.task_id HAVING MAX(revision) IS NOT NULL;
END;
CREATE TRIGGER review_work_unit_context_immutable_update BEFORE UPDATE ON review_work_unit_context
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_CONTEXT_IMMUTABLE'); END;
CREATE TRIGGER review_work_unit_context_immutable_delete BEFORE DELETE ON review_work_unit_context
WHEN NOT EXISTS(SELECT 1 FROM task t JOIN project_deletion_guard g ON g.project_id=t.project_id WHERE t.id=OLD.task_id)
BEGIN SELECT RAISE(ABORT,'FORGE_REVIEW_CONTEXT_IMMUTABLE'); END;
