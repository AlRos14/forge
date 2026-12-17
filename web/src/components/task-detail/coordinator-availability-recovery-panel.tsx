import { useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import { Button } from '@/components/ui/button'
import type { CoordinatorAvailabilityRetryResponse } from '@/types/generated/bindings/CoordinatorAvailabilityRetryResponse'
import type { RetryCoordinatorAvailabilityRequest } from '@/types/generated/bindings/RetryCoordinatorAvailabilityRequest'

export function CoordinatorAvailabilityRecoveryPanel({ taskId }: { taskId: string }) {
  const client = useQueryClient()
  const intent = useRef<RetryCoordinatorAvailabilityRequest | null>(null)
  const [error, setError] = useState<string | null>(null)
  const key = ['coordinator-availability', taskId]
  const path = `/tasks/${taskId}/coordination/availability-retry`
  const query = useQuery({
    queryKey: key,
    queryFn: () => apiFetch<CoordinatorAvailabilityRetryResponse | null>(path),
    refetchInterval: 10_000,
  })
  const mutation = useMutation({
    mutationFn: async () => {
      const status = query.data
      if (!status?.can_retry_now) throw new Error('Refresh the exact coordinator retry state')
      intent.current ??= {
        execution_id: status.execution_id,
        wake_id: status.wake_id,
        expected_task_version: status.task_version,
        expected_lifecycle_version: status.lifecycle_version,
        expected_wake_version: status.wake_version,
        expected_authorization_version: status.authorization_version,
        idempotency_key: crypto.randomUUID(),
      }
      return apiFetch<void>(path, { method: 'POST', body: JSON.stringify(intent.current) })
    },
    onSuccess: async () => {
      intent.current = null
      setError(null)
      await Promise.all([
        client.invalidateQueries({ queryKey: key }),
        client.invalidateQueries({ queryKey: ['tasks', taskId] }),
      ])
    },
    onError: async (failure) => {
      if (isApiStatus(failure, 409) || isApiStatus(failure, 403)) intent.current = null
      setError(getApiErrorMessage(failure, 'Coordinator availability retry failed'))
      await query.refetch()
    },
  })
  const status = query.data
  if (!status && !query.isError) return null
  return (
    <section
      aria-label="Coordinator availability"
      className="space-y-2 rounded-md border border-amber-400/60 p-3"
    >
      <h3 className="font-semibold">Coordinator waiting for provider quota</h3>
      <p className="text-sm">
        Forge retries automatically when the saved wait expires. If quota has already returned,
        request one attempt now. A quota rejection returns the coordinator to waiting.
      </p>
      {status?.retry_at ? (
        <p className="text-sm text-muted-foreground">
          Saved retry time: {new Date(status.retry_at).toLocaleString()}.
        </p>
      ) : null}
      {status?.reason ? <p className="text-sm">{status.reason}</p> : null}
      {query.isError ? <p role="alert">Coordinator recovery state could not be loaded.</p> : null}
      {error ? <p role="alert">{error}</p> : null}
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
          Refresh recovery state
        </Button>
        <Button
          size="sm"
          disabled={!status?.can_retry_now || mutation.isPending}
          onClick={() => mutation.mutate()}
        >
          {mutation.isPending ? 'Retry requested…' : 'Retry coordinator now'}
        </Button>
      </div>
      <p className="text-xs text-muted-foreground">
        Uses the same coordinator and authorized scope. Existing work, approvals and consumed
        budgets are preserved.
      </p>
    </section>
  )
}
