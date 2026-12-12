import { useRef } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { ArrowClockwise, Spinner } from '@phosphor-icons/react'
import { toast } from 'sonner'

import { apiFetch } from '@/api/client'
import { useExecutionAvailabilityRetry } from '@/api/execution-availability'
import { qk } from '@/api/query-keys'
import { Button } from '@/components/ui/button'
import { getApiErrorMessage } from '@/lib/api-error'
import type { Execution } from '@/types/generated'
import type { RetryExecutionAvailabilityRequest } from '@/types/generated/bindings/RetryExecutionAvailabilityRequest'

export function ExecutionAvailabilityRetry({
  executionId,
  onRetried,
}: {
  executionId: string
  onRetried: (execution: Execution) => void
}) {
  const queryClient = useQueryClient()
  const requestRef = useRef<{ identity: string; key: string } | null>(null)
  const query = useExecutionAvailabilityRetry(executionId)
  const mutation = useMutation({
    mutationFn: (body: RetryExecutionAvailabilityRequest) => apiFetch<Execution>(
      `/executions/${executionId}/availability-retry`,
      { method: 'POST', body: JSON.stringify(body) },
    ),
    onSuccess: (execution) => {
      requestRef.current = null
      void queryClient.invalidateQueries({ queryKey: qk.execution(executionId) })
      void queryClient.invalidateQueries({ queryKey: qk.task(execution.task_id) })
      void queryClient.invalidateQueries({ queryKey: ['executionAvailabilityRetry', executionId] })
      toast.success('Retry requested')
      onRetried(execution)
    },
    onError: (error) => {
      toast.error(getApiErrorMessage(error, 'Availability retry failed'))
      void query.refetch()
    },
  })
  const status = query.data
  if (!status?.is_current_failure) return null

  const retry = () => {
    if (!status.can_retry_now || status.work_unit_version === null || mutation.isPending) return
    const identity = JSON.stringify([
      executionId, status.task_version, status.lifecycle_version, status.work_unit_version,
    ])
    if (requestRef.current?.identity !== identity) {
      requestRef.current = { identity, key: crypto.randomUUID() }
    }
    mutation.mutate({
      expected_task_version: status.task_version,
      expected_lifecycle_version: status.lifecycle_version,
      expected_work_unit_version: status.work_unit_version,
      idempotency_key: requestRef.current.key,
    })
  }
  const retryAt = status.retry_at ? new Date(status.retry_at) : null
  const waiting = retryAt && Number.isFinite(retryAt.getTime()) && retryAt.getTime() > Date.now()

  return (
    <section aria-label="Agent availability" className="mx-3 my-2 rounded-lg border border-amber-500/30 bg-amber-500/5 p-3">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 text-sm">
          <p className="font-medium">Agent unavailable</p>
          <p className="mt-1 text-xs text-muted-foreground">
            {waiting
              ? `Next automatic attempt: ${retryAt?.toLocaleString()}.`
              : 'Forge will retry when this work item is eligible.'}
            {' '}If quota has been restored, request one attempt now. If the provider is still unavailable, Forge waits again.
          </p>
          {status.reason && <p className="mt-1 text-xs text-muted-foreground">{status.reason}</p>}
        </div>
        <Button size="sm" variant="outline" disabled={!status.can_retry_now || mutation.isPending} onClick={retry}>
          {mutation.isPending ? <Spinner className="mr-1.5 h-3.5 w-3.5 animate-spin" /> : <ArrowClockwise className="mr-1.5 h-3.5 w-3.5" />}
          Retry now
        </Button>
      </div>
    </section>
  )
}
