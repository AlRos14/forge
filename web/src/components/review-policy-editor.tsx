import { useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { apiFetch } from '@/api/client'
import { qk } from '@/api/query-keys'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { getApiErrorMessage } from '@/lib/api-error'
import type { Project, ReviewPolicyDocument, TaskReviewPolicyResponse } from '@/types/generated'

type PolicyView = {
  policy: ReviewPolicyDocument | null
  version: number | null
  projectVersion: number | null
}
const defaultPolicy: ReviewPolicyDocument = {
  schema_version: 1,
  risk_class: 'r1',
  coverage_required: true,
  trigger_mode: 'auto',
  reviewer_role: 'reviewer',
  required_reviewers: 1,
  require_human: false,
  size_threshold: { changed_lines: 800, changed_files: 25 },
  coordinator_may_request: true,
  max_checkpoints_per_repo: 64,
}

export function ReviewPolicyEditor({
  projectId,
  taskId,
  canManage,
  reviewerRoles,
}: {
  projectId: string
  taskId?: string
  canManage: boolean
  reviewerRoles: string[]
}) {
  const client = useQueryClient()
  const key = ['review-policy-editor', taskId ?? projectId]
  const query = useQuery({
    queryKey: key,
    queryFn: async (): Promise<PolicyView> => {
      if (taskId) {
        const result = await apiFetch<TaskReviewPolicyResponse>(`/tasks/${taskId}/review-policy`)
        return {
          policy: result.policy?.policy ?? null,
          version: result.policy?.revision ?? null,
          projectVersion: null,
        }
      }
      const project = await apiFetch<Project>(`/projects/${projectId}`)
      return {
        policy: project.default_review_policy?.policy ?? null,
        version: project.default_review_policy?.version ?? null,
        projectVersion: project.version,
      }
    },
    refetchOnWindowFocus: false,
  })
  const [draft, setDraft] = useState<ReviewPolicyDocument | null>(null)
  const base = useRef<PolicyView | null>(null)
  const [error, setError] = useState<string | null>(null)
  const current = draft ??
    query.data?.policy ?? { ...defaultPolicy, reviewer_role: reviewerRoles[0] ?? 'reviewer' }
  const change = (patch: Partial<ReviewPolicyDocument>) => {
    if (!base.current) base.current = query.data ?? null
    setDraft({ ...current, ...patch })
  }
  const save = useMutation({
    mutationFn: async (policy: ReviewPolicyDocument | null) => {
      const snapshot = base.current ?? query.data
      if (!snapshot) throw new Error('Review policy must be loaded before editing')
      if (taskId)
        return apiFetch(`/tasks/${taskId}/review-policy`, {
          method: 'PUT',
          body: JSON.stringify({ expected_revision: snapshot.version, policy }),
        })
      return apiFetch(`/projects/${projectId}`, {
        method: 'PATCH',
        body: JSON.stringify({ version: snapshot.projectVersion, default_review_policy: policy }),
      })
    },
    onSuccess: async () => {
      setDraft(null)
      base.current = null
      setError(null)
      await Promise.all([
        client.invalidateQueries({ queryKey: key }),
        client.invalidateQueries({ queryKey: qk.project(projectId) }),
        ...(taskId
          ? [
              client.invalidateQueries({ queryKey: qk.reviewPolicy(taskId) }),
              client.invalidateQueries({ queryKey: qk.taskCoordination(taskId) }),
              client.invalidateQueries({ queryKey: qk.task(taskId) }),
            ]
          : []),
      ])
      toast.success(
        taskId
          ? 'Task review policy saved. Existing reports are preserved.'
          : 'Project review policy saved for future Tasks.',
      )
    },
    onError: (failure) =>
      setError(
        getApiErrorMessage(
          failure,
          'Review policy could not be saved. Reload the current policy if its version changed.',
        ),
      ),
  })
  return (
    <section
      className="space-y-3 rounded-lg border p-4"
      aria-label={taskId ? 'Task review policy editor' : 'Project review policy editor'}
    >
      <h3 className="font-semibold">
        {taskId ? 'Task review policy' : 'Review policy for new Tasks'}
      </h3>
      <p className="text-sm text-muted-foreground">
        {taskId
          ? 'Changes apply to this Task and can require new exact review coverage. Reports and consumed rounds are preserved.'
          : 'New Tasks copy this policy. Existing Tasks keep their policy. Clearing it restores the standard automatic R1 policy for future repository Tasks.'}
      </p>
      {query.isLoading ? (
        <p role="status">Loading policy…</p>
      ) : query.isError ? (
        <p role="alert">
          Review policy could not be loaded.{' '}
          <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
            Retry policy
          </Button>
        </p>
      ) : (
        <>
          {error ? (
            <p role="alert" className="text-sm text-destructive">
              {error}
            </p>
          ) : null}
          {!canManage ? (
            <p className="text-sm">Only a Project owner or administrator can change this policy.</p>
          ) : null}
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="space-y-1 text-sm">
              Risk class
              <select
                aria-label="Review risk class"
                className="block h-10 w-full rounded border bg-background px-2"
                value={current.risk_class}
                disabled={!canManage}
                onChange={(event) =>
                  change({
                    risk_class: event.target.value as ReviewPolicyDocument['risk_class'],
                    coverage_required: event.target.value !== 'r0',
                  })
                }
              >
                <option value="r0">R0 · coverage optional</option>
                <option value="r1">R1 · coverage required</option>
                <option value="r2">R2 · critical work</option>
              </select>
            </label>
            <label className="space-y-1 text-sm">
              Review mode
              <select
                aria-label="Review trigger mode"
                className="block h-10 w-full rounded border bg-background px-2"
                value={current.trigger_mode}
                disabled={!canManage}
                onChange={(event) =>
                  change({
                    trigger_mode: event.target.value as ReviewPolicyDocument['trigger_mode'],
                  })
                }
              >
                <option value="auto">Automatic</option>
                <option value="manual">Explicit checkpoints</option>
              </select>
            </label>
            <label className="space-y-1 text-sm">
              Reviewer role
              <select
                aria-label="Review policy role"
                className="block h-10 w-full rounded border bg-background px-2"
                value={current.reviewer_role}
                disabled={!canManage}
                onChange={(event) => change({ reviewer_role: event.target.value })}
              >
                {[...new Set([current.reviewer_role, ...reviewerRoles])].map((role) => (
                  <option key={role} value={role}>
                    {role}
                    {reviewerRoles.includes(role) ? '' : ' · not configured'}
                  </option>
                ))}
              </select>
            </label>
            <label className="space-y-1 text-sm">
              Maximum checkpoints per repository
              <Input
                type="number"
                min={1}
                max={128}
                value={current.max_checkpoints_per_repo}
                disabled={!canManage}
                onChange={(event) =>
                  change({ max_checkpoints_per_repo: Number(event.target.value) })
                }
              />
            </label>
            <label className="space-y-1 text-sm">
              Changed-line threshold
              <Input
                type="number"
                min={1}
                value={current.size_threshold.changed_lines}
                disabled={!canManage}
                onChange={(event) =>
                  change({
                    size_threshold: {
                      ...current.size_threshold,
                      changed_lines: Number(event.target.value),
                    },
                  })
                }
              />
            </label>
            <label className="space-y-1 text-sm">
              Changed-file threshold
              <Input
                type="number"
                min={1}
                value={current.size_threshold.changed_files}
                disabled={!canManage}
                onChange={(event) =>
                  change({
                    size_threshold: {
                      ...current.size_threshold,
                      changed_files: Number(event.target.value),
                    },
                  })
                }
              />
            </label>
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={current.require_human}
              disabled={!canManage}
              onChange={(event) => change({ require_human: event.target.checked })}
            />
            Require a Human reviewer
          </label>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={current.coordinator_may_request}
              disabled={!canManage}
              onChange={(event) => change({ coordinator_may_request: event.target.checked })}
            />
            Allow the coordinator to request exact range reviews
          </label>
          <p className="text-xs text-muted-foreground">
            One independent reviewer is required by the current policy schema. P0/P1 findings retain
            their blocking rules.
          </p>
          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              disabled={
                !canManage ||
                save.isPending ||
                !reviewerRoles.includes(current.reviewer_role) ||
                !Number.isInteger(current.max_checkpoints_per_repo) ||
                current.max_checkpoints_per_repo < 1 ||
                current.max_checkpoints_per_repo > 128 ||
                !Number.isInteger(current.size_threshold.changed_lines) ||
                current.size_threshold.changed_lines < 1 ||
                !Number.isInteger(current.size_threshold.changed_files) ||
                current.size_threshold.changed_files < 1
              }
              onClick={() => save.mutate(current)}
            >
              Save review policy
            </Button>
            {!taskId && query.data?.policy ? (
              <Button
                size="sm"
                variant="outline"
                disabled={!canManage || save.isPending}
                onClick={() => save.mutate(null)}
              >
                Use standard policy for new Tasks
              </Button>
            ) : null}
            <Button
              size="sm"
              variant="outline"
              onClick={() => {
                setDraft(null)
                base.current = null
                setError(null)
                void query.refetch()
              }}
            >
              Reload current policy
            </Button>
          </div>
        </>
      )}
    </section>
  )
}
