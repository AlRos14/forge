import { useOperabilityText } from '@/lib/operability-copy'
import { useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import { Button } from '@/components/ui/button'
import type {
  RetrySavedTriageRequest,
  SavedTriageRecovery,
  TaskCoordinationRequestResponse,
} from '@/types/generated'

export function isCorrectionBudgetFailure(
  request: TaskCoordinationRequestResponse | null | undefined,
) {
  return (
    request?.kind === 'review_findings' &&
    request.state === 'failed' &&
    (request.failure_code === 'coordination.rework_budget_exhausted' ||
      (request.failure_code === 'coordination.plan_invalid' &&
        request.failure_message ===
          'conflict: range correction and recheck round budget is exhausted'))
  )
}

export function openTaskControl(id: string) {
  const control = document.getElementById(id)
  if (!control) return
  let node: HTMLElement | null = control
  while (node) {
    if (node instanceof HTMLDetailsElement) node.open = true
    node = node.parentElement
  }
  control.scrollIntoView({ block: 'center', behavior: 'smooth' })
  if (
    control.matches(
      '[id^="review-finding-"], [id^="review-repository-"], [id^="review-checkpoint-"]',
    )
  ) {
    control.focus({ preventScroll: true })
    return
  }
  control
    .querySelector<HTMLElement>(
      'select:not([disabled]), button:not([disabled]), input:not([disabled]), textarea:not([disabled])',
    )
    ?.focus({ preventScroll: true })
}

export function isCorrectionOwnerFailure(
  request: TaskCoordinationRequestResponse | null | undefined,
) {
  return (
    request?.kind === 'human_decision_resume' &&
    request.state === 'failed' &&
    ['review_correction_owner_active', 'review.correction_batch_rejected'].includes(
      request.failure_code ?? '',
    )
  )
}

export function SavedTriageRecoveryPanel({
  taskId,
  request,
  canManage,
}: {
  taskId: string
  request: TaskCoordinationRequestResponse | null | undefined
  canManage: boolean
}) {
  const client = useQueryClient()
  const text = useOperabilityText()
  const requestId = request?.id ?? ''
  const queryKey = ['saved-triage-recovery', taskId, requestId]
  const query = useQuery({
    queryKey,
    queryFn: () =>
      apiFetch<SavedTriageRecovery>(
        `/tasks/${taskId}/coordination/requests/${requestId}/saved-effects`,
      ),
    enabled: request?.kind === 'review_findings' || request?.kind === 'human_decision_resume',
    staleTime: 15_000,
    refetchInterval: 30_000,
  })
  const intent = useRef<RetrySavedTriageRequest | null>(null)
  const [error, setError] = useState<string | null>(null)
  const retry = useMutation({
    mutationFn: async () => {
      if (!query.data) throw new Error('Load the exact recovery state first')
      intent.current ??= {
        expected_task_version: query.data.task_version,
        expected_request_version: query.data.request_version,
        expected_limits_version: query.data.limits_version,
        idempotency_key: crypto.randomUUID(),
        reason:
          'Human resumes the saved exact review triage after correcting its operational blocker',
      }
      return apiFetch(`/tasks/${taskId}/coordination/requests/${requestId}/saved-effects`, {
        method: 'POST',
        body: JSON.stringify(intent.current),
      })
    },
    onSuccess: async () => {
      intent.current = null
      setError(null)
      await Promise.all([
        client.invalidateQueries({ queryKey: ['tasks', taskId] }),
        client.invalidateQueries({ queryKey }),
        client.invalidateQueries({ queryKey: ['task-autonomy-usage', taskId] }),
      ])
    },
    onError: async (failure) => {
      if (isApiStatus(failure, 409) || isApiStatus(failure, 403)) intent.current = null
      setError(getApiErrorMessage(failure, 'The saved decision could not be applied'))
      await query.refetch()
    },
  })
  if (
    !isCorrectionBudgetFailure(request) &&
    !isCorrectionOwnerFailure(request) &&
    !query.data?.applied &&
    !query.data?.applying &&
    !query.data?.previous_failure_message
  )
    return null
  return (
    <section
      id="task-saved-triage-recovery"
      className="space-y-3 rounded-lg border border-amber-400/60 p-4"
      aria-label="Saved coordinator decision"
    >
      <h3 className="font-semibold">
        {query.data?.applied ? text('recovered') : text('recovery')}
      </h3>
      <p className="text-sm">
        {request?.kind === 'human_decision_resume'
          ? 'Your answer is recorded. Apply its saved continuation while preserving existing corrections and your instructions.'
          : 'The coordinator already completed its review decision. Forge can apply that exact saved output after you authorize enough correction rounds, preserving its original response and failure.'}
      </p>
      <p className="text-sm text-muted-foreground">
        This does not call the model again, reset consumed rounds, answer a Human question or expand
        repository permissions.
      </p>
      {query.isLoading ? (
        <p role="status">Checking exact recovery state…</p>
      ) : query.isError ? (
        <p role="alert">
          Recovery state could not be loaded.{' '}
          <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
            Retry recovery state
          </Button>
        </p>
      ) : (
        <p role="status" className="text-sm">
          {query.data?.reason}
        </p>
      )}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
      {!query.data?.applied ? (
        <div className="flex flex-wrap gap-2">
          {isCorrectionBudgetFailure(request) ? (
            <Button
              size="sm"
              variant="outline"
              onClick={() => openTaskControl('task-autonomy-limits')}
            >
              Review correction budget
            </Button>
          ) : null}
          <Button
            size="sm"
            disabled={!canManage || !query.data?.can_retry || retry.isPending}
            onClick={() => retry.mutate()}
          >
            {retry.isPending
              ? 'Applying saved decision…'
              : query.data?.applying
                ? text('resumeSaved')
                : text('applySaved')}
          </Button>
        </div>
      ) : null}
      {query.data?.previous_failure_message ? (
        <details className="text-xs text-muted-foreground">
          <summary>Preserved failure</summary>
          <p>{query.data.previous_failure_message}</p>
        </details>
      ) : null}
    </section>
  )
}
