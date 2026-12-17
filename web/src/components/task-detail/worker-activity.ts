import type { ExecutionResponse, WorkUnitResponse } from '@/types/generated'

/** The Actor label can outlive a profile switch. Use only a matching live attempt. */
export function currentWorkerModel(unit: WorkUnitResponse, executions: ExecutionResponse[]) {
  const execution = executions.find(
    (item) =>
      unit.readiness?.active_execution_ids.includes(item.id) &&
      item.task_id === unit.task_id &&
      item.work_unit_id === unit.id &&
      item.status === 'running' &&
      item.actor_ref?.kind === 'agent' &&
      item.actor_ref.id === unit.assigned_actor?.id,
  )
  const model = execution?.executor_config_snapshot?.model
  return typeof model === 'string' && model.trim() ? model : null
}
