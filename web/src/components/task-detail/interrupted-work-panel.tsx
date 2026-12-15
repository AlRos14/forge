import { useRef, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { qk } from '@/api/query-keys'
import { Button } from '@/components/ui/button'
import { useProgressText } from '@/components/work-progress'
import { getApiErrorMessage } from '@/lib/api-error'
import type {
  Agent,
  Execution,
  Task,
  TaskLaunchPreflightResponse,
  WorkUnitResponse,
} from '@/types/generated'
import {
  needsRecoveryChoice,
  recoveryTargets,
  recoverTarget,
  type RecoveryTarget,
} from './interrupted-work'

type Props = {
  task: Task
  dispatch?: TaskLaunchPreflightResponse
  units: WorkUnitResponse[]
  history: Execution[]
  agents: Agent[]
  userId?: string
  loading: boolean
  failed: boolean
  hasMore: boolean
  loadMore: () => void
  loadingMore: boolean
  refresh: () => Promise<unknown>
}

export function InterruptedWorkPanel({
  task,
  dispatch,
  units,
  history,
  agents,
  userId,
  loading,
  failed,
  hasMore,
  loadMore,
  loadingMore,
  refresh,
}: Props) {
  const text = useProgressText()
  const client = useQueryClient()
  const lock = useRef(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [admitted, setAdmitted] = useState<string[]>([])
  const blocked = needsRecoveryChoice(task)
  const waiting = dispatch?.work_units.filter((item) => item.state === 'awaiting_recovery') ?? []
  // Automatic session recovery belongs to the dispatcher. Do not ask the
  // operator to pick it as if it were a manual restart.
  const manual = waiting.filter(
    (item) => history.find((e) => e.work_unit_id === item.work_unit_id)?.resume_policy !== 'auto',
  )
  const visible = blocked || (task.lifecycle.state === 'active' && manual.length > 0)
  if (!visible && !busy && !error && !admitted.length) return null
  const targets =
    dispatch && visible ? recoveryTargets(task, dispatch, units, history, agents, userId) : []
  const pending = targets.filter((t) => !admitted.includes(t.parent.id))
  const unknown = waiting.some((item) => !history.some((e) => e.work_unit_id === item.work_unit_id))
  const paused = dispatch?.dispatch.state === 'paused'
  const disabled = busy || paused || failed || loading || dispatch?.dispatch.state !== 'running'

  async function recover(selected: RecoveryTarget[]) {
    if (lock.current || disabled || !selected.length) return
    lock.current = true
    setBusy(true)
    setError('')
    let current = task
    try {
      for (const [index, target] of selected.entries()) {
        // The first admission releases the aggregate block. Keep the chosen
        // parent and unit version pinned, refreshing only the task preconditions.
        if (index) {
          current = await apiFetch<Task>(`/tasks/${task.id}`)
          const increment = blocked ? 1 : 0
          if (
            current.id !== task.id ||
            current.lifecycle.state !== 'active' ||
            current.version !== task.version + increment ||
            current.lifecycle.version !== task.lifecycle.version + increment
          )
            throw new Error(text('recoveryChanged'))
        }
        const child = await recoverTarget(current, target)
        if (
          child.parent_execution_id !== target.parent.id ||
          child.work_unit_id !== target.unit.id ||
          child.task_id !== task.id
        )
          throw new Error(text('recoveryChanged'))
        setAdmitted((ids) => [...ids, target.parent.id])
      }
    } catch (reason) {
      setError(getApiErrorMessage(reason, text('recoveryChanged')))
    } finally {
      try {
        await refresh()
        void client.invalidateQueries({ queryKey: qk.projectTasks(task.project_id) })
        void client.invalidateQueries({ queryKey: ['projects', task.project_id, 'plan'] })
        void client.invalidateQueries({ queryKey: qk.lifecycleTransitions(task.id) })
      } finally {
        lock.current = false
        setBusy(false)
      }
    }
  }

  return (
    <section
      id="task-interrupted-work"
      aria-labelledby="interrupted-work-title"
      className="scroll-mt-20 space-y-3 rounded-lg border border-amber-400/60 bg-amber-50/60 p-4 text-sm dark:bg-amber-950/20"
    >
      <h2 id="interrupted-work-title" className="text-base font-semibold">
        {text(visible ? 'interruptedTitle' : 'recoveryResult')}
      </h2>
      {visible && <p>{text(blocked ? 'interruptedHint' : 'remainingHint')}</p>}
      {admitted.length > 0 && (
        <p role="status" className="font-medium">
          {text('admitted', { count: admitted.length })}
        </p>
      )}
      {pending.length > 0 && (
        <>
          <ul className="divide-y rounded-md border bg-background">
            {pending.map(({ parent, unit, agent }) => (
              <li key={parent.id} className="flex flex-wrap items-center gap-3 p-3">
                <div className="min-w-0 flex-1 basis-56 [overflow-wrap:anywhere]">
                  <p className="text-xs font-medium text-muted-foreground">
                    {unit.role} · {agent.name}
                    {agent.model && agent.model !== agent.name ? ' · ' + agent.model : ''}
                  </p>
                  <p className="my-1 font-medium">{unit.title}</p>
                  <Link
                    to="/tasks/$taskId/executions/$executionId"
                    params={{ taskId: task.id, executionId: parent.id }}
                    className="text-xs underline underline-offset-2"
                  >
                    {text('interruptedAttempt')}
                  </Link>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant={pending.length > 1 ? 'outline' : 'default'}
                  disabled={disabled}
                  aria-label={text('recoverOne') + ' · ' + unit.title}
                  onClick={() => void recover([{ parent, unit, agent }])}
                >
                  {text('recoverOne')}
                </Button>
              </li>
            ))}
          </ul>
          <p className="text-xs text-muted-foreground">{text('freshSession')}</p>
          {pending.length > 1 && (
            <Button type="button" disabled={disabled} onClick={() => void recover(pending)}>
              {text('recoverGroup', { count: pending.length })}
            </Button>
          )}
        </>
      )}
      {busy && <p aria-live="polite">{text('recovering')}</p>}
      {paused && <p>{text('resumeBeforeRecovery')}</p>}
      {visible && !busy && !failed && loading && <p>{text('loadingAttempts')}</p>}
      {error && (
        <div role="alert" className="break-words text-destructive">
          <p>{text('recoveryError')}</p>
          <p>{error}</p>
        </div>
      )}
      {visible &&
        !busy &&
        !loading &&
        (failed || !targets.length || manual.length > targets.length) && (
          <div className="flex flex-wrap items-center gap-2">
            <span>{text(failed ? 'recoveryUnavailable' : 'checkTargets')}</span>
            {unknown && hasMore && (
              <Button
                size="sm"
                variant="outline"
                type="button"
                disabled={loadingMore}
                onClick={loadMore}
              >
                {text('olderAttempts')}
              </Button>
            )}
            <Button size="sm" variant="outline" type="button" onClick={() => void refresh()}>
              {text('refreshRecovery')}
            </Button>
          </div>
        )}
    </section>
  )
}
