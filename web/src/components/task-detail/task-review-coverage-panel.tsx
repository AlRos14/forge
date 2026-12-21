import { ActorIdentity } from '@/features/task-roles/ActorIdentity'
import { coordinationRecoveryBlockers } from './task-coordination-status'
import { Badge } from '@/components/ui/badge'
import { useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { qk } from '@/api/query-keys'
import { Button } from '@/components/ui/button'
import { getApiErrorMessage } from '@/lib/api-error'
import { RepositoryIdentity } from '@/components/repository-identity'
import {
  useTaskReviewCheckpointsQuery,
  useTaskReviewCoverageQuery,
  useTaskReviewPolicyQuery,
} from '@/api/hooks'
import type {
  AgentResponse,
  DaemonResponse,
  ProjectMemberResponse,
  ProjectReviewPolicyResponse,
  TaskCoordinationOverviewResponse,
  WorkUnitResponse,
  ReviewCheckpointResponse,
} from '@/types/generated'

function shortCommit(commit: string | null | undefined): string {
  return commit ? commit.slice(0, 12) : 'not pinned'
}

function policyLabel(policy: NonNullable<ProjectReviewPolicyResponse['policy']>): string {
  return `${policy.risk_class.toUpperCase()} · ${policy.trigger_mode} · ${policy.coverage_required ? 'coverage required' : 'coverage optional'}`
}

export function TaskReviewCoveragePanel({
  taskId,
  projectPolicy,
  canManage = false,
  workUnitsState = 'loaded',
  workUnits = [],
  agents = [],
  members = [],
  daemons = [],
  coordination,
  focusedCheckpointId,
  onOpenWorkUnit,
  onOpenSavedAnswer,
}: {
  taskId: string
  projectPolicy?: ProjectReviewPolicyResponse | null
  canManage?: boolean
  workUnitsState?: 'loading' | 'error' | 'loaded'
  workUnits?: WorkUnitResponse[]
  agents?: AgentResponse[]
  members?: ProjectMemberResponse[]
  daemons?: DaemonResponse[]
  coordination?: TaskCoordinationOverviewResponse
  focusedCheckpointId?: string | null
  onOpenWorkUnit?: (id: string) => void
  onOpenSavedAnswer?: () => void
}) {
  const client = useQueryClient()
  const [retryError, setRetryError] = useState<string | null>(null)
  const retry = useMutation({
    mutationFn: ({ id, version }: { id: string; version: number }) =>
      apiFetch(`/tasks/${taskId}/review-checkpoints/${id}/retry`, {
        method: 'POST',
        body: JSON.stringify({ expected_version: version }),
      }),
    onSuccess: async () => {
      setRetryError(null)
      await Promise.all([
        client.invalidateQueries({ queryKey: qk.reviewCheckpoints(taskId) }),
        client.invalidateQueries({ queryKey: qk.reviewCoverage(taskId) }),
        client.invalidateQueries({ queryKey: qk.taskCoordination(taskId) }),
      ])
    },
    onError: (error) =>
      setRetryError(getApiErrorMessage(error, 'The exact checkpoint could not be retried')),
  })
  const policyQuery = useTaskReviewPolicyQuery(taskId)
  const coverageQuery = useTaskReviewCoverageQuery(taskId)
  const checkpointsQuery = useTaskReviewCheckpointsQuery(taskId)
  const taskPolicy = policyQuery.data?.policy
  const effectivePolicy = taskPolicy?.policy

  const recovery = coordination
    ? coordinationRecoveryBlockers(
        coordination,
        workUnits,
        checkpointsQuery.data?.items,
        coverageQuery.data?.repositories,
      )
    : []
  const renderCheckpoint = (checkpoint: ReviewCheckpointResponse) => {
    const findingsOpen = coverageQuery.data?.repositories.some(
      (repository) =>
        repository.repo_id === checkpoint.repo_id &&
        repository.candidate_commit === checkpoint.head_commit &&
        repository.status === 'findings_open',
    )
    const reviewers = workUnits.filter((unit) => checkpoint.review_work_unit_ids.includes(unit.id))
    const running =
      workUnitsState === 'loaded' && ['pending', 'in_review'].includes(checkpoint.state)
        ? reviewers.filter((unit) => unit.readiness.active_execution_ids.length > 0)
        : []
    const covered =
      recovery.find((item) => item.checkpointId === checkpoint.id)?.coveredResults ?? []
    const stage =
      workUnitsState !== 'loaded' && ['pending', 'in_review'].includes(checkpoint.state)
        ? 'Review activity is not available'
        : running.length
          ? 'Independent review is running'
          : checkpoint.state === 'reviewed'
            ? findingsOpen
              ? 'Independent report recorded; findings remain open'
              : 'Independent report recorded'
            : checkpoint.state === 'blocked'
              ? 'Independent review is blocked'
              : ['queued', 'pending', 'in_review'].includes(checkpoint.state)
                ? 'Independent review is waiting to start'
                : 'Review checkpoint ended'
    return (
      <div
        key={checkpoint.id}
        id={`review-checkpoint-${checkpoint.id}`}
        tabIndex={-1}
        className="space-y-3 rounded border border-primary/40 p-3 focus:ring-2 focus:ring-ring"
      >
        <p className="text-base font-semibold">{stage}</p>
        <p className="text-sm">
          The implementation and its integration are separate from independent acceptance. A
          recorded report can still request corrections; it does not mean delivery has passed.
        </p>
        {covered.length ? (
          <div className="space-y-1 text-sm">
            <p>One checkpoint covers {covered.length} recovered result(s):</p>
            <ul className="list-disc pl-5">
              {covered.map((title, index) => (
                <li key={index}>{title}</li>
              ))}
            </ul>
          </div>
        ) : null}
        {reviewers.map((unit) => (
          <div key={unit.id} className="space-y-2 rounded bg-muted/40 p-3">
            <p className="text-sm font-medium">
              Reviewer ·{' '}
              {unit.readiness.active_execution_ids.length
                ? 'working now'
                : unit.status === 'completed'
                  ? 'attempt completed'
                  : 'no active execution'}
            </p>
            {unit.assigned_actor ? (
              <ActorIdentity
                actor={unit.assigned_actor}
                agents={agents}
                members={members}
                daemons={daemons}
              />
            ) : (
              <p className="text-sm">No exact reviewer is assigned yet.</p>
            )}
            {onOpenWorkUnit ? (
              <Button size="sm" variant="outline" onClick={() => onOpenWorkUnit(unit.id)}>
                Open reviewer work and activity
              </Button>
            ) : null}
          </div>
        ))}
        {!reviewers.length ? (
          <p className="text-sm text-muted-foreground">
            Reviewer work is not loaded or has not been allocated. No active reviewer can be
            confirmed here.
          </p>
        ) : null}
        <p className="text-sm">
          {running.length
            ? 'Next step: Forge waits for this reviewer to submit its independent report.'
            : checkpoint.state === 'reviewed'
              ? 'Next step: inspect the findings below and the recorded correction decisions.'
              : checkpoint.state === 'blocked'
                ? 'Next step: inspect the blocker below before retrying this exact checkpoint.'
                : 'Next step: Forge must admit an eligible reviewer before review can begin.'}
        </p>
        {checkpoint.blocked_code ? (
          <p role="alert" className="text-sm">
            Blocker: {checkpoint.blocked_code}
          </p>
        ) : null}
        {canManage && checkpoint.state === 'blocked' ? (
          <Button
            size="sm"
            variant="outline"
            disabled={retry.isPending}
            onClick={() => retry.mutate({ id: checkpoint.id, version: checkpoint.version })}
          >
            Retry checkpoint {shortCommit(checkpoint.head_commit)}
          </Button>
        ) : null}
        <details className="text-xs text-muted-foreground">
          <summary>Exact review reference</summary>
          <p className="break-all">
            {shortCommit(checkpoint.base_commit)} → {shortCommit(checkpoint.head_commit)} ·{' '}
            {checkpoint.state.replaceAll('_', ' ')} · attempt {checkpoint.attempt}
          </p>
        </details>
      </div>
    )
  }

  return (
    <section className="space-y-3 rounded-lg border p-4" aria-labelledby="review-coverage-title">
      <div>
        <h3 id="review-coverage-title" className="font-semibold">
          Commit-range review coverage
        </h3>
        <p className="mt-1 text-xs text-muted-foreground">
          Coverage follows integrated commits and exact range reports for each writable repository.
        </p>
      </div>
      {retryError ? (
        <p role="alert" className="text-sm text-destructive">
          {retryError}
        </p>
      ) : null}

      {recovery.some((item) => item.target === 'decision') ? (
        <div role="alert" className="space-y-2 rounded-md border border-amber-400/60 p-3 text-sm">
          <p>
            Your answer is recorded, but its continuation failed. This independent review does not
            apply the failed correction request.
          </p>
          {onOpenSavedAnswer ? (
            <Button size="sm" variant="outline" onClick={onOpenSavedAnswer}>
              Recover saved answer
            </Button>
          ) : null}
        </div>
      ) : null}

      <div className="rounded-md border p-3 text-sm">
        <h4 className="font-medium">Review policy</h4>
        {policyQuery.isLoading ? (
          <p className="mt-1 text-xs text-muted-foreground">Loading Task policy…</p>
        ) : policyQuery.isError ? (
          <p role="alert" className="mt-1 text-xs text-destructive">
            Task review policy could not be loaded.
          </p>
        ) : effectivePolicy ? (
          <div className="mt-2 space-y-1 text-xs">
            <p>
              Effective Task policy · revision {taskPolicy?.revision} ·{' '}
              {taskPolicy?.source.replaceAll('_', ' ')}
            </p>
            <p>{policyLabel(effectivePolicy)}</p>
            <p>Reviewer role: {effectivePolicy.reviewer_role}</p>
          </div>
        ) : (
          <p className="mt-1 text-xs text-muted-foreground">
            No review policy is pinned to this Task.
          </p>
        )}
        {projectPolicy?.policy ? (
          <p className="mt-2 text-xs text-muted-foreground">
            Current Project default for new Tasks · version {projectPolicy.version} ·{' '}
            {policyLabel(projectPolicy.policy)}
          </p>
        ) : null}
      </div>

      {coverageQuery.isLoading ? (
        <p className="text-sm text-muted-foreground">Loading repository coverage…</p>
      ) : null}
      {coverageQuery.isError ? (
        <p role="alert" className="text-sm text-destructive">
          Review coverage could not be loaded.
        </p>
      ) : null}
      {(coverageQuery.data?.repositories ?? []).map((repository) => {
        const checkpoints = (checkpointsQuery.data?.items ?? []).filter(
          (checkpoint) => checkpoint.repo_id === repository.repo_id,
        )
        const current = checkpoints
          .filter((checkpoint) => checkpoint.head_commit === repository.candidate_commit)
          .sort((a, b) => b.created_at.localeCompare(a.created_at))[0]
        return (
          <article
            key={repository.repo_id}
            id={`review-repository-${repository.repo_id}`}
            tabIndex={-1}
            className="min-w-0 space-y-2 rounded-md border p-3 focus:ring-2 focus:ring-ring"
          >
            <div className="flex flex-wrap items-center gap-2">
              <h4 className="font-medium">
                <RepositoryIdentity repoId={repository.repo_id} copy />
              </h4>
              <Badge variant="outline">Coverage · {repository.status.replaceAll('_', ' ')}</Badge>
              {repository.checkpoints_used != null && effectivePolicy ? (
                <span className="text-sm font-medium">
                  Review budget · {repository.checkpoints_used} /{' '}
                  {effectivePolicy.max_checkpoints_per_repo}
                </span>
              ) : null}
              <span className="text-xs text-muted-foreground">
                {repository.unreviewed_commits} unreviewed commit(s)
              </span>
            </div>
            <p className="text-sm">
              Current revision · <code>{shortCommit(repository.candidate_commit)}</code>
            </p>
            {repository.waiting_work_unit_ids?.length ? (
              <div className="rounded border border-amber-500 p-3 text-sm">
                <strong>
                  {repository.waiting_work_unit_ids.length} work items need a current passing review
                </strong>
                <p>
                  Coverage includes earlier reports. These dependencies still require a pass under
                  the current policy.
                </p>
                {onOpenWorkUnit ? (
                  <ul>
                    {repository.waiting_work_unit_ids.map((id) => (
                      <li key={id}>
                        <button
                          type="button"
                          className="text-left underline"
                          onClick={() => onOpenWorkUnit(id)}
                        >
                          {workUnits.find((unit) => unit.id === id)?.title ?? id}
                        </button>
                      </li>
                    ))}
                  </ul>
                ) : null}
              </div>
            ) : null}
            {checkpoints
              .filter(
                (item) =>
                  item.id !== current?.id &&
                  (item.id === focusedCheckpointId ||
                    ['pending', 'in_review'].includes(item.state)),
              )
              .map((item) => (
                <div key={item.id} className="text-sm">
                  <p>Earlier review · {shortCommit(item.head_commit)}</p>
                  {renderCheckpoint(item)}
                </div>
              ))}
            {checkpointsQuery.isLoading ? (
              <p role="status">Loading checkpoints…</p>
            ) : checkpointsQuery.isError ? (
              <Button variant="outline" onClick={() => void checkpointsQuery.refetch()}>
                Retry loading review status
              </Button>
            ) : current ? (
              renderCheckpoint(current)
            ) : (
              <p className="text-sm">No checkpoint is pinned to the current integrated head.</p>
            )}
            <details className="space-y-2 text-xs">
              <summary>Coverage evidence and previous checkpoints</summary>
              <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
                <span>Open P0: {repository.open_findings.p0}</span>
                <span>Open P1: {repository.open_findings.p1}</span>
                <span>Base: {shortCommit(repository.base_commit)}</span>
                <span>Frontier: {shortCommit(repository.frontier_commit)}</span>
                <span>Candidate: {shortCommit(repository.candidate_commit)}</span>
              </div>
              {repository.reason_code ? (
                <p className="text-xs text-muted-foreground">
                  Coverage reason: {repository.reason_code}
                </p>
              ) : null}
              <div className="space-y-1 text-xs">
                <p className="font-medium">Reviewed ranges</p>
                {repository.ranges.length === 0 ? (
                  <p className="text-muted-foreground">No reviewed range is recorded.</p>
                ) : (
                  repository.ranges.map((range) => (
                    <p key={range.range_id} className="break-all text-muted-foreground">
                      {shortCommit(range.base_commit)} → {shortCommit(range.head_commit)} ·{' '}
                      {range.valid_edge
                        ? `${range.reports.length} report(s)`
                        : 'no valid coverage edge'}
                    </p>
                  ))
                )}
              </div>
              <div className="space-y-1 text-xs">
                <p className="font-medium">Checkpoints</p>
                {checkpointsQuery.isLoading ? (
                  <p className="text-muted-foreground">Loading checkpoints…</p>
                ) : checkpointsQuery.isError ? (
                  <p role="alert" className="text-destructive">
                    Checkpoints could not be loaded.{' '}
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => void checkpointsQuery.refetch()}
                    >
                      Retry checkpoints
                    </Button>
                  </p>
                ) : checkpoints.length === 0 ? (
                  <p className="text-muted-foreground">No checkpoint is recorded.</p>
                ) : (
                  checkpoints
                    .filter(
                      (checkpoint) =>
                        checkpoint.id !== current?.id &&
                        checkpoint.id !== focusedCheckpointId &&
                        !['pending', 'in_review'].includes(checkpoint.state),
                    )
                    .map(renderCheckpoint)
                )}
              </div>
            </details>
          </article>
        )
      })}
      {!coverageQuery.isLoading &&
      !coverageQuery.isError &&
      coverageQuery.data?.repositories.length === 0 ? (
        <p className="text-sm text-muted-foreground">This Task has no writable repositories.</p>
      ) : null}
    </section>
  )
}
