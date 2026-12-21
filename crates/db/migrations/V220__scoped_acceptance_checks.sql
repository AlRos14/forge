-- Catalog digests cover command and version, but intentionally omit repository.
-- Revalidate exact scope under the same writer that saves an authorization.
CREATE TRIGGER validation_exact_authorization
BEFORE UPDATE OF envelope_json, authorization_version ON task_coordination
WHEN NEW.revoked_at IS NULL AND NEW.authorization_version<>OLD.authorization_version
BEGIN
    SELECT CASE
      WHEN (EXISTS (SELECT 1 FROM json_each(NEW.envelope_json,'$.validation_checks') p
                     WHERE json_extract(p.value,'$.definition_id') IS NOT NULL)
         OR EXISTS (SELECT 1 FROM json_each(OLD.envelope_json,'$.validation_checks') p
                     WHERE json_extract(p.value,'$.definition_id') IS NOT NULL))
        AND NOT EXISTS (SELECT 1 FROM project_member m JOIN task t ON t.project_id=m.project_id
          WHERE t.id=NEW.task_id AND m.user_id=NEW.requested_by AND m.role IN ('owner','admin'))
      THEN RAISE(ABORT,'FORGE_VALIDATION_CHECK_NOT_AUTHORIZED')
      WHEN EXISTS (
        SELECT 1 FROM json_each(NEW.envelope_json,'$.validation_checks') p
        WHERE json_extract(p.value,'$.definition_id') IS NOT NULL AND NOT EXISTS (
          SELECT 1 FROM validation_check_definition d JOIN task t ON t.project_id=d.project_id
          JOIN task_repository tr ON tr.task_id=t.id AND tr.role IN ('primary','affected')
          WHERE t.id=NEW.task_id AND d.state='active' AND (d.repo_id IS NULL OR d.repo_id=tr.repo_id)
            AND d.id=json_extract(p.value,'$.definition_id')
            AND d.check_key=json_extract(p.value,'$.check_key')
            AND d.definition_digest=json_extract(p.value,'$.definition_digest')))
      THEN RAISE(ABORT,'FORGE_VALIDATION_CHECK_STALE_PIN')
    END;
END;

-- Preserve V171's queue, membership of the pin, and lease guards. Authorize
-- affected repositories by exact id only. Older repository grants stay primary.
DROP TRIGGER validation_check_request_insert_guard;
CREATE TRIGGER validation_check_request_insert_guard
BEFORE INSERT ON validation_check_request
BEGIN
    SELECT CASE
        WHEN NEW.state != 'queued' OR NEW.version != 1 OR NEW.candidate_run_id IS NOT NULL
            THEN RAISE(ABORT, 'ValidationCheckRequest must be created queued')
        WHEN NOT EXISTS (
            SELECT 1 FROM validation_check_definition d JOIN task t ON t.id = NEW.task_id
            WHERE d.id = NEW.check_definition_id AND d.definition_digest = NEW.definition_digest
              AND d.state = 'active' AND d.project_id = t.project_id
              AND EXISTS (
                  SELECT 1 FROM workspace w JOIN task_repository tr
                    ON tr.task_id=w.task_id AND tr.repo_id=w.repo_id
                  WHERE w.id=NEW.workspace_id AND w.task_id=t.id
                    AND tr.role IN ('primary','affected')
                    AND (d.repo_id IS NULL OR d.repo_id=w.repo_id)))
            THEN RAISE(ABORT, 'FORGE_VALIDATION_CHECK_STALE_PIN')
        WHEN NOT EXISTS (
            SELECT 1 FROM task_coordination c
            JOIN validation_check_definition d ON d.id = NEW.check_definition_id
            WHERE c.task_id = NEW.task_id AND c.authorization_version = NEW.authorization_version
              AND c.revoked_at IS NULL AND c.mode != 'manual' AND c.team_stale = 0
              AND EXISTS (
                  SELECT 1 FROM json_each(c.envelope_json, '$.validation_checks') pin
                  WHERE json_extract(pin.value, '$.check_key') = d.check_key
                    AND json_extract(pin.value, '$.definition_digest') = NEW.definition_digest
                    AND (json_extract(pin.value, '$.definition_id')=d.id OR
                         (json_extract(pin.value, '$.definition_id') IS NULL AND
                            (d.repo_id IS NULL OR d.repo_id=(SELECT repo_id FROM task WHERE id=c.task_id))))
                    AND json_extract(pin.value, '$.trigger') = CASE NEW.trigger_kind
                        WHEN 'coordinator_request' THEN 'on_request' ELSE 'after_integration' END))
            THEN RAISE(ABORT, 'FORGE_VALIDATION_CHECK_NOT_AUTHORIZED')
        WHEN EXISTS (
            SELECT 1 FROM workspace_lease l
            WHERE l.workspace_id = NEW.workspace_id AND l.status = 'active' AND l.role = 'worker')
            THEN RAISE(ABORT, 'FORGE_VALIDATION_WORKSPACE_LEASED')
    END;
END;

-- Used after the workspace lock and inside the writer that starts a run.
CREATE VIEW current_validation_check_request AS
SELECT q.id
FROM validation_check_request q
JOIN task_coordination c ON c.task_id=q.task_id AND c.authorization_version=q.authorization_version
JOIN task t ON t.id=q.task_id AND t.deleted_at IS NULL
JOIN workspace w ON w.id=q.workspace_id AND w.task_id=t.id
JOIN task_repository tr ON tr.task_id=t.id AND tr.repo_id=w.repo_id AND tr.role IN ('primary','affected')
JOIN validation_check_definition d ON d.id=q.check_definition_id AND d.project_id=t.project_id
 AND d.state='active' AND d.definition_digest=q.definition_digest
 AND (d.repo_id IS NULL OR d.repo_id=w.repo_id)
WHERE c.mode<>'manual' AND c.team_stale=0 AND c.revoked_at IS NULL
  AND EXISTS (SELECT 1 FROM json_each(c.envelope_json,'$.validation_checks') pin
    WHERE json_extract(pin.value,'$.check_key')=d.check_key
      AND json_extract(pin.value,'$.definition_digest')=d.definition_digest
      AND json_extract(pin.value,'$.trigger')=CASE q.trigger_kind
        WHEN 'coordinator_request' THEN 'on_request' ELSE 'after_integration' END
      AND ((json_extract(pin.value,'$.definition_id') IS NULL AND (d.repo_id IS NULL OR d.repo_id=t.repo_id))
        OR (json_extract(pin.value,'$.definition_id')=d.id AND EXISTS (
          SELECT 1 FROM project_member m WHERE m.project_id=t.project_id
          AND m.user_id=c.requested_by AND m.role IN ('owner','admin')))));

CREATE TRIGGER validation_catalog_start_authority BEFORE INSERT ON validation_run
WHEN NEW.check_request_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM current_validation_check_request WHERE id=NEW.check_request_id)
BEGIN SELECT RAISE(ABORT,'FORGE_VALIDATION_CHECK_NOT_AUTHORIZED'); END;
