import { useRef, useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { qk } from '@/api/query-keys'
import { Button } from '@/components/ui/button'
import { getApiErrorMessage } from '@/lib/api-error'
import { useOperabilityText } from '@/lib/operability-copy'
import { useProgressText } from '@/components/work-progress'
import type { Task } from '@/types/generated'
import { recoverTarget, type stalledTarget } from './interrupted-work'

export function StalledWorkerRecovery({
  task,
  target,
}: {
  task: Task
  target: NonNullable<ReturnType<typeof stalledTarget>>
}) {
  const client = useQueryClient()
  const text = useOperabilityText()
  const progress = useProgressText()
  const lock = useRef(false)
  const [state, setState] = useState<'idle' | 'pending' | 'accepted'>('idle')
  const [error, setError] = useState('')

  async function restart() {
    if (lock.current) return
    lock.current = true
    setState('pending')
    setError('')
    try {
      const child = await recoverTarget(task, target)
      if (
        child.task_id !== task.id ||
        child.parent_execution_id !== target.parent.id ||
        child.work_unit_id !== target.unit.id
      )
        throw new Error(progress('recoveryChanged'))
      setState('accepted')
    } catch (reason) {
      setError(getApiErrorMessage(reason, progress('recoveryChanged')))
      setState('idle')
      lock.current = false
    } finally {
      for (const queryKey of [
        qk.task(task.id),
        qk.taskDispatch(task.id),
        qk.projectTasks(task.project_id),
      ]) {
        void client.invalidateQueries({ queryKey })
      }
    }
  }
  return (
    <div className="mt-2 space-y-2 text-sm">
      <p>{text('freshRecoveryHint')}</p>
      {state === 'accepted' ? (
        <p aria-live="polite">{progress('admitted', { count: 1 })}</p>
      ) : (
        <Button
          type="button"
          size="sm"
          disabled={state === 'pending'}
          onClick={() => void restart()}
        >
          {state === 'pending' ? progress('recovering') : text('freshRecoveryAction')}
        </Button>
      )}
      {error && (
        <p role="alert" className="break-words">
          {error}
        </p>
      )}
    </div>
  )
}
