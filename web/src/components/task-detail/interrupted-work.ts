import { apiFetch } from '@/api/client'
import type {
  Agent,
  Execution,
  Task,
  TaskCoordinationOverviewResponse,
  TaskLaunchPreflightResponse,
  WorkUnitResponse,
} from '@/types/generated'
import type { RecoverWorkUnitExecutionRequest } from '@/types/generated/bindings/RecoverWorkUnitExecutionRequest'

export function needsRecoveryChoice(task: Task) {
  return (
    task.lifecycle.state === 'blocked' && task.lifecycle.reason_kind === 'recovery_target_ambiguous'
  )
}

export type RecoveryTarget = { unit: WorkUnitResponse; parent: Execution; agent: Agent }

// The dispatch projection identifies interrupted work. Only the exact current
// attempt for that unit can be selected. Never substitute a team member.
export function recoveryTargets(
  task: Task,
  dispatch: TaskLaunchPreflightResponse,
  units: WorkUnitResponse[],
  history: Execution[],
  agents: Agent[],
  userId?: string,
) {
  const targets: RecoveryTarget[] = []
  if (
    dispatch.task_id !== task.id ||
    dispatch.task_version !== task.version ||
    dispatch.lifecycle.version !== task.lifecycle.version ||
    dispatch.lifecycle.state !== task.lifecycle.state ||
    (!needsRecoveryChoice(task) && task.lifecycle.state !== 'active')
  )
    return targets

  const waiting = new Set(
    dispatch.work_units
      .filter((entry) => entry.state === 'awaiting_recovery')
      .map((entry) => entry.work_unit_id),
  )
  // Execution pages are in descending (created_at, id) order.
  const seen = new Set<string>()
  const parents = new Set(history.map((e) => e.parent_execution_id))
  for (const parent of history) {
    const id = parent.work_unit_id
    if (!id || !waiting.has(id) || parent.task_id !== task.id || seen.has(id)) continue
    seen.add(id)
    if (
      parents.has(parent.id) ||
      parent.status !== 'cancelled' ||
      parent.resume_policy !== 'manual' ||
      !['crash_recovery', 'agent_timeout', 'graceful_shutdown'].includes(
        parent.stop_reason ?? '',
      ) ||
      parent.actor_ref?.kind !== 'agent'
    )
      continue
    const unit = units.find((u) => u.id === id && u.task_id === task.id)
    if (
      !unit ||
      unit.status !== 'open' ||
      unit.version !== parent.work_unit_version ||
      unit.role !== parent.role ||
      unit.readiness.active_execution_ids.length ||
      unit.assigned_actor?.kind !== 'agent' ||
      unit.assigned_actor.id !== parent.actor_ref.id
    )
      continue
    const agent = agents.find((a) => a.id === parent.actor_ref?.id)
    const role = task.task_roles.find((r) => r.role === unit.role && r.task_id === task.id)
    if (
      !agent ||
      agent.paused ||
      !userId ||
      agent.owner_id !== userId ||
      !role?.members.some(
        (m) => m.status === 'active' && m.actor_ref.kind === 'agent' && m.actor_ref.id === agent.id,
      )
    )
      continue
    targets.push({ unit, parent, agent })
  }
  return targets
}

// The generated i64 fields are bigint in TS but REST uses JSON integers.
type RecoveryBody = {
  [K in keyof RecoverWorkUnitExecutionRequest]: RecoverWorkUnitExecutionRequest[K] extends bigint
    ? number
    : RecoverWorkUnitExecutionRequest[K]
}

// Use the exact server-projected blocker even when the failed attempt is on
// an older execution page. A different lifecycle or assignment invalidates it.
export function stalledTarget(
  task: Task,
  overview: TaskCoordinationOverviewResponse,
  units: WorkUnitResponse[],
) {
  const { lifecycle } = overview
  const source = overview.blockers.find((item) => item.code === 'execution.fresh_recovery')
  if (
    !source?.work_unit_id ||
    source.actor_ref?.kind !== 'agent' ||
    overview.task_id !== task.id ||
    overview.task_version !== task.version ||
    overview.dispatch.state !== 'running' ||
    lifecycle.state !== 'blocked' ||
    (lifecycle.reason_kind !== 'executor_failed' && lifecycle.reason_kind !== 'crash_recovery') ||
    !lifecycle.reason_ref ||
    task.lifecycle.version !== lifecycle.version ||
    task.lifecycle.state !== lifecycle.state ||
    task.lifecycle.reason_kind !== lifecycle.reason_kind ||
    task.lifecycle.reason_ref !== lifecycle.reason_ref
  )
    return
  const unit = units.find((item) => item.id === source.work_unit_id && item.task_id === task.id)
  if (
    unit?.status !== 'open' ||
    unit.assigned_actor?.kind !== 'agent' ||
    unit.assigned_actor.id !== source.actor_ref.id ||
    unit.readiness.active_execution_ids.length
  )
    return
  return { unit, parent: { id: lifecycle.reason_ref } }
}

export async function recoverTarget(
  task: Task,
  { unit, parent }: { unit: WorkUnitResponse; parent: Pick<Execution, 'id'> },
) {
  const body: RecoveryBody = {
    work_unit_id: unit.id,
    expected_task_version: task.version,
    expected_lifecycle_version: task.lifecycle.version,
    expected_work_unit_version: unit.version,
    idempotency_key: [
      'ui-recovery',
      parent.id,
      task.version,
      task.lifecycle.version,
      unit.version,
    ].join('-'),
  }
  return apiFetch<Execution>(`/tasks/${task.id}/executions/${parent.id}/recovery`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}
