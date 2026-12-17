import { RepositoryIdentity } from '@/components/repository-identity'
import { TaskFailureRetryBudget } from './task-failure-retry-budget'
import { useOperabilityText } from '@/lib/operability-copy'
import { useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { qk } from '@/api/query-keys'
import { apiFetch } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { getApiErrorMessage } from '@/lib/api-error'
import type {
  TaskAutonomyLimits,
  TaskAutonomyUsage,
  RepoReviewCoverageResponse,
  UpdateTaskAutonomyLimitsRequest,
} from '@/types/generated'

const fields = [
  ['max_turns', 'coordinator', 'coordinator_turns_used'],
  ['max_rework_rounds', 'correction', 'rework_rounds_used'],
  ['max_quality_requests', 'quality', 'quality_requests_used'],
  ['max_route_requests', 'route', 'most_used_route_requests'],
] as const

type Resource = { taskId: string; projectId?: never } | { projectId: string; taskId?: never }
type Props = Resource & {
  canManage: boolean
  compact?: boolean
  usedTurns?: number
  reviewLimit?: number
  reviewUsage?: RepoReviewCoverageResponse[]
  onReviewBudget?: () => void
  authorityState?: 'loading' | 'loaded' | 'error'
  onRetryAuthority?: () => void
}

export function TaskAutonomyLimitsPanel({
  taskId,
  projectId,
  canManage,
  compact = false,
  usedTurns,
  reviewLimit,
  reviewUsage,
  onReviewBudget,
  authorityState = 'loaded',
  onRetryAuthority,
}: Props) {
  const text = useOperabilityText()
  const client = useQueryClient()
  const projectDefaults = Boolean(projectId)
  const path = projectDefaults
    ? `/projects/${projectId}/autonomy-defaults`
    : `/tasks/${taskId}/coordination/limits`
  const queryKey = projectDefaults
    ? ['project-autonomy-defaults', projectId]
    : ['task-autonomy-limits', taskId]
  const query = useQuery({ queryKey, queryFn: () => apiFetch<TaskAutonomyLimits>(path) })
  const usage = useQuery({
    queryKey: ['task-autonomy-usage', taskId],
    queryFn: () => apiFetch<TaskAutonomyUsage>(`/tasks/${taskId}/coordination/usage`),
    enabled: Boolean(taskId),
    refetchInterval: 30_000,
  })
  const [draft, setDraft] = useState<TaskAutonomyLimits | null>(null)
  const [reason, setReason] = useState('')
  const intent = useRef<{ signature: string; key: string } | null>(null)
  const update = useMutation({
    mutationFn: (next: TaskAutonomyLimits) => {
      const explanation =
        reason.trim() ||
        (projectDefaults
          ? 'Human changed defaults for future Tasks'
          : 'Human authorized additional autonomy rounds')
      const signature = JSON.stringify([path, next, explanation])
      if (intent.current?.signature !== signature)
        intent.current = { signature, key: crypto.randomUUID() }
      const request: UpdateTaskAutonomyLimitsRequest = {
        expected_version: next.version,
        limits: next,
        reason: explanation,
        idempotency_key: intent.current.key,
      }
      return apiFetch<TaskAutonomyLimits>(path, { method: 'PUT', body: JSON.stringify(request) })
    },
    onSuccess: async (result) => {
      intent.current = null
      setDraft(null)
      client.setQueryData(queryKey, result)
      if (taskId)
        await Promise.all([
          client.invalidateQueries({ queryKey: qk.taskCoordination(taskId) }),
          client.invalidateQueries({ queryKey: qk.taskQualityRequests(taskId) }),
          client.invalidateQueries({ queryKey: ['task-autonomy-usage', taskId] }),
        ])
      toast.success(
        projectDefaults
          ? 'Project defaults saved. Existing Tasks are unchanged.'
          : 'Autonomy limits saved. Consumed rounds are preserved.',
      )
    },
    onError: async (error) => {
      await client.invalidateQueries({ queryKey })
      toast.error(getApiErrorMessage(error, 'Autonomy limits could not be saved'))
    },
  })
  if (query.isLoading) return <p role="status">Loading autonomy limits…</p>
  if (!query.data || query.isError)
    return (
      <div role="alert" className="space-y-2 text-sm text-destructive">
        <p>Autonomy limits are unavailable.</p>
        <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
          Retry autonomy limits
        </Button>
      </div>
    )
  const current = query.data
  const form = draft ?? current
  const staleDraft = draft !== null && draft.version !== current.version
  const canChange = canManage && authorityState === 'loaded'
  const usageKnown = usage.data?.limits_version === current.version && !usage.isError
  const consumed = (key: (typeof fields)[number][2]): number | null => {
    if (usageKnown) return usage.data![key]
    if (key === 'coordinator_turns_used' && usedTurns !== undefined) return usedTurns
    return null
  }
  const add = (key: 'max_turns' | 'max_rework_rounds', count: number) => {
    update.mutate({ ...current, [key]: Math.min(1000, current[key] + count) })
  }
  return (
    <section
      id={projectDefaults ? 'project-autonomy-defaults' : 'task-autonomy-limits'}
      className="min-w-0 space-y-3 rounded-lg border p-4"
      aria-label={projectDefaults ? 'Project autonomy defaults' : text('budget')}
    >
      <h3 className="font-semibold">
        {projectDefaults ? text('projectDefaults') : text('budget')}
      </h3>
      <p className="text-sm text-muted-foreground">
        {projectDefaults
          ? 'New Tasks inherit these values. Existing Task limits, consumption and permissions are preserved.'
          : 'Coordination, correction and quality have separate budgets. Extra rounds preserve consumed work and do not approve reviews, answer decisions or authorize external actions.'}
      </p>
      {!projectDefaults ? (
        <div className="grid gap-2 sm:grid-cols-2">
          {fields.map(([key, label, usageKey]) => {
            const used = consumed(usageKey)
            const ratio = used === null ? 0 : used / current[key]
            return (
              <div
                key={key}
                className={`rounded border p-2 text-sm ${ratio >= 0.95 ? 'border-amber-500 bg-amber-50 text-amber-950 dark:bg-amber-950/30 dark:text-amber-100' : ''}`}
              >
                <p>{text(label)}</p>
                <p className="font-semibold">
                  {used === null ? 'Usage unavailable' : `${used} / ${current[key]}`}
                </p>
                {ratio >= 1 ? (
                  <p>Limit reached. Human authorization is required.</p>
                ) : ratio >= 0.95 ? (
                  <p>95% of the budget has been used.</p>
                ) : ratio >= 0.8 ? (
                  <p>80% of the budget has been used.</p>
                ) : null}
              </div>
            )
          })}
        </div>
      ) : null}
      {!projectDefaults && reviewUsage?.length ? (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h4 className="text-sm font-medium">{text('reviewsPerRepo')}</h4>
            {onReviewBudget ? (
              <Button variant="outline" size="sm" onClick={onReviewBudget}>
                {text('reviewPolicy')}
              </Button>
            ) : null}
          </div>
          <div className="grid gap-2 sm:grid-cols-2">
            {reviewUsage.map((repo) => {
              const used = repo.checkpoints_used
              return (
                <div key={repo.repo_id} className="min-w-0 rounded border p-3 text-sm">
                  <RepositoryIdentity repoId={repo.repo_id} />
                  {used != null && reviewLimit != null ? (
                    <>
                      <div className="mt-1 flex justify-between gap-2">
                        <strong>
                          {used} / {reviewLimit}
                        </strong>
                        <span>
                          {Math.max(0, reviewLimit - used)} {text('reviewsLeft')}
                        </span>
                      </div>
                      <progress
                        aria-label={text('reviewsPerRepo')}
                        max={reviewLimit}
                        value={used}
                        className="h-2 w-full accent-primary"
                      />
                    </>
                  ) : (
                    <p>{text('usagePending')}</p>
                  )}
                </div>
              )
            })}
          </div>
        </div>
      ) : null}
      {!projectDefaults && usage.isError ? (
        <p role="alert" className="text-sm text-destructive">
          Consumed budgets could not be loaded.{' '}
          <Button size="sm" variant="outline" onClick={() => void usage.refetch()}>
            Retry consumption
          </Button>
        </p>
      ) : null}
      {authorityState === 'loading' ? (
        <p role="status">Checking your permission to change limits…</p>
      ) : authorityState === 'error' ? (
        <p role="alert">
          Your project permissions could not be loaded.{' '}
          <Button size="sm" variant="outline" onClick={onRetryAuthority}>
            Retry permission check
          </Button>
        </p>
      ) : !canManage ? (
        <p className="text-sm">A Project owner or administrator can change these limits.</p>
      ) : null}
      {!projectDefaults && canChange ? (
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={update.isPending || current.max_turns >= 1000}
            onClick={() => add('max_turns', 64)}
          >
            Authorize 64 extra coordinator turns
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={update.isPending || current.max_rework_rounds >= 1000}
            onClick={() => add('max_rework_rounds', 16)}
          >
            Authorize 16 extra correction rounds
          </Button>
        </div>
      ) : null}
      <details open={projectDefaults || !compact} className="rounded border p-3">
        <summary className="cursor-pointer font-medium">
          {projectDefaults ? text('editDefaults') : text('editLimits')}
        </summary>
        {staleDraft ? (
          <p role="alert" className="mt-3 text-sm">
            Limits changed while you were editing.{' '}
            <Button size="sm" variant="outline" onClick={() => setDraft(null)}>
              Reload current limits
            </Button>
          </p>
        ) : null}
        <div className="mt-3 grid gap-3 sm:grid-cols-2">
          {fields.map(([key, label]) => (
            <label key={key} className="space-y-1 text-sm">
              <span>{text(label)}</span>
              <Input
                type="number"
                min={1}
                max={1000}
                value={form[key]}
                disabled={!canChange}
                onChange={(event) => setDraft({ ...form, [key]: Number(event.target.value) })}
              />
            </label>
          ))}
        </div>
        <label className="mt-3 block space-y-1 text-sm">
          <span>{text('reason')}</span>
          <Input
            value={reason}
            disabled={!canChange}
            onChange={(event) => setReason(event.target.value)}
            placeholder="Why should Forge continue?"
          />
        </label>
        <Button
          className="mt-3"
          type="button"
          disabled={
            !canChange ||
            staleDraft ||
            update.isPending ||
            fields.some(
              ([key]) => !Number.isInteger(form[key]) || form[key] < 1 || form[key] > 1000,
            )
          }
          onClick={() => update.mutate(form)}
        >
          {update.isPending
            ? 'Saving…'
            : projectDefaults
              ? text('saveDefaults')
              : text('saveLimits')}
        </Button>
      </details>
      {taskId ? <TaskFailureRetryBudget taskId={taskId} /> : null}
    </section>
  )
}
