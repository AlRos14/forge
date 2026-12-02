-- V091 admitted a WorkUnit integration parent row only when the scalar
-- Execution carried the exact source Workspace and result SHA. A WorkUnit that
-- selected only non-primary writable repositories has no scalar Execution
-- Workspace/SHA; its exact per-repository result is the authoritative source
-- binding. Keep the historical scalar binding and add one narrowly scoped
-- fallback for a completed Execution whose scalar binding is absent and whose
-- exact repository result matches the parent source Workspace, repository, and
-- SHA. The target must name the same repository as the source.
DROP TRIGGER work_unit_integration_admission_guard;
CREATE TRIGGER work_unit_integration_admission_guard
BEFORE INSERT ON work_unit_integration
WHEN NEW.outcome != 'running'
  OR NOT EXISTS (
      SELECT 1 FROM work_unit w
      JOIN execution e ON e.work_unit_id = w.id AND e.task_id = w.task_id
      JOIN workspace_scope src ON src.workspace_id = NEW.source_workspace_id
                                AND src.task_id = NEW.task_id
      JOIN workspace_scope dst ON dst.workspace_id = NEW.target_workspace_id
                                AND dst.task_id = NEW.task_id
      JOIN workspace sw ON sw.id = src.workspace_id
      JOIN workspace tw ON tw.id = dst.workspace_id
      WHERE w.id = NEW.work_unit_id AND w.task_id = NEW.task_id
        AND w.status = 'completed' AND w.requires_integration = 1
        AND e.id = NEW.execution_id AND e.status = 'completed'
        AND e.work_unit_version = w.version - 1
        AND src.scope_kind = 'work_unit' AND src.work_unit_id = w.id
        AND dst.scope_kind = 'integration' AND dst.work_unit_id IS NULL
        AND sw.repo_id = dst.repo_id
        AND sw.branch = NEW.source_branch AND tw.branch = NEW.target_branch
        AND (
            (e.workspace_id = NEW.source_workspace_id
             AND e.after_sha = NEW.source_sha)
            OR (
                e.workspace_id IS NULL AND e.after_sha IS NULL
                AND EXISTS (
                    SELECT 1 FROM execution_repository_result result
                    WHERE result.execution_id = e.id
                      AND result.task_id = e.task_id
                      AND result.repo_id = sw.repo_id
                      AND result.workspace_id = NEW.source_workspace_id
                      AND result.after_sha = NEW.source_sha
                      AND result.after_sha IS NOT NULL
                )
            )
        )
  )
BEGIN
    SELECT RAISE(ABORT, 'WorkUnit integration source or target binding is invalid');
END;
