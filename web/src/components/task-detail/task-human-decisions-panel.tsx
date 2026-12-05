import { useState } from 'react'
import { toast } from 'sonner'
import {
  useAnswerHumanDecision,
  useTaskCoordinationRequestQuery,
  useTaskHumanDecisionsQuery,
} from '@/api/hooks'
import { useAuthStore } from '@/stores/auth'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CopyReferenceButton } from '@/components/ui/copy-reference-button'
import { Textarea } from '@/components/ui/textarea'
import { getApiErrorCode, getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import type {
  HumanDecisionResponse,
  ProjectMemberResponse,
  Task,
  TaskCoordinationRequestResponse,
} from '@/types/generated'
import {
  authorityEffectLabels,
  authorityEffectVariant,
  canAnswerDecisionOption,
  decisionStateLabels,
  isDecisionOpen,
} from './task-verification'
import { conciseBlockerText } from './task-coordination-status'

export type DecisionContinuation = {
  stateLabel: string
  summary: string
  detail: string
  technicalDetail: string | null
  tone: 'wait' | 'blocked' | 'done' | 'info'
}

const continuationToneClass: Record<DecisionContinuation['tone'], string> = {
  wait: 'border-border-subtle bg-muted/20',
  blocked:
    'border-amber-400/60 bg-amber-50 text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100',
  done: 'border-emerald-700/30 bg-emerald-50 text-emerald-950 dark:border-emerald-400/30 dark:bg-emerald-950/20 dark:text-emerald-100',
  info: 'border-border-subtle bg-muted/20',
}

/**
 * Concise, durable continuation state for an answered Human decision. It never
 * infers a correction or replacement plan from the answer alone.
 */
export function describeDecisionContinuation(
  decision: Pick<HumanDecisionResponse, 'resume_request_id'>,
  request: TaskCoordinationRequestResponse | null,
  loading = false,
  error = false,
): DecisionContinuation {
  const preserved = 'Existing plan and WorkUnits are preserved.'
  if (!decision.resume_request_id) {
    return {
      stateLabel: 'Continuation not queued',
      summary: 'The answer is recorded, but no continuation request is bound yet.',
      detail: `Forge binds a continuation only under current authority. No new plan or correction is inferred. ${preserved}`,
      technicalDetail: null,
      tone: 'info',
    }
  }
  if (loading) {
    return {
      stateLabel: 'Loading continuation…',
      summary: 'The answer is recorded; its continuation state is loading.',
      detail: `Forge does not infer that the continuation is queued or running until the exact request is available. ${preserved}`,
      technicalDetail: null,
      tone: 'wait',
    }
  }
  if (error || !request) {
    return {
      stateLabel: 'Continuation unavailable',
      summary: 'The answer is recorded, but its continuation could not be loaded.',
      detail: `Retry the exact continuation state before assuming whether it is queued, running, or complete. ${preserved}`,
      technicalDetail: null,
      tone: 'blocked',
    }
  }

  switch (request.state) {
    case 'requested':
      return {
        stateLabel: 'Continuation queued',
        summary: 'The answer is recorded and the coordinator continuation is queued.',
        detail: request.execution_id
          ? `The request has a provider start reference but has not moved to running. Treat it as queued until the durable state changes. Forge is not preparing a new plan. ${preserved}`
          : `No coordinator Agent Execution is recorded yet. Forge is not preparing a new plan. ${preserved}`,
        technicalDetail: request.execution_id,
        tone: 'wait',
      }
    case 'running':
      return {
        stateLabel: 'Coordinator continuation running',
        summary: 'The coordinator Agent is applying the recorded answer to the existing flow.',
        detail: `This is a running coordinator turn, not merely a queued request. It continues existing work and does not prepare a new WorkUnit plan. ${preserved}`,
        technicalDetail: request.execution_id,
        tone: 'wait',
      }
    case 'failed':
      return {
        stateLabel: 'Continuation failed',
        summary: request.failure_message
          ? conciseBlockerText(request.failure_message)
          : 'The coordinator continuation failed.',
        detail: `Forge will not infer a new plan or correction from the failed turn. ${preserved}`,
        technicalDetail: request.failure_message,
        tone: 'blocked',
      }
    case 'uncertain':
      return {
        stateLabel: 'Continuation outcome uncertain',
        summary: 'The coordinator continuation outcome is uncertain.',
        detail: `Forge will not repeat the external start automatically. Inspect the exact request before another turn is admitted. ${preserved}`,
        technicalDetail: request.failure_message,
        tone: 'blocked',
      }
    case 'cancelled':
      return {
        stateLabel: 'Continuation cancelled',
        summary: 'The coordinator continuation was cancelled.',
        detail: `No new plan or correction is inferred from the cancelled continuation. ${preserved}`,
        technicalDetail: request.failure_message,
        tone: 'info',
      }
    case 'triaged':
    case 'plan_ready':
    case 'awaiting_approval':
    case 'materialized':
      return {
        stateLabel: 'Continuation recorded',
        summary: 'The coordinator continuation from the Human answer is recorded.',
        detail: `Any correction or review work must appear in the current Task WorkUnits and review state; this answer alone does not create it. ${preserved}`,
        technicalDetail: request.execution_id,
        tone: 'done',
      }
    default:
      return {
        stateLabel: 'Continuation status unavailable',
        summary: 'The continuation request has an unexpected state.',
        detail: `Inspect the exact request before assuming that work or a plan exists. ${preserved}`,
        technicalDetail: null,
        tone: 'blocked',
      }
  }
}

function DecisionEvidence({ decision }: { decision: HumanDecisionResponse }) {
  if (!decision.evidence_links.length) return null
  return (
    <details className="text-xs text-muted-foreground">
      <summary className="w-fit cursor-pointer">Evidence and technical references</summary>
      <ul className="mt-2 space-y-1">
        {decision.evidence_links.map((link) => (
          <li key={`${link.kind}:${link.id}`} className="flex min-w-0 flex-wrap items-center gap-1">
            <Badge variant="outline">{link.kind.replaceAll('_', ' ')}</Badge>
            <code className="break-all">{link.id}</code>
            <CopyReferenceButton value={link.id} label={`${link.kind} ID`} />
            {link.digest ? <span className="break-all">sha256 {link.digest}</span> : null}
          </li>
        ))}
      </ul>
    </details>
  )
}

export function TaskHumanDecisionCard({
  task,
  decision,
  canAuthority,
  continuation = null,
  onRetryContinuation,
  continuationRefreshing = false,
}: {
  task: Task
  decision: HumanDecisionResponse
  canAuthority: boolean
  continuation?: DecisionContinuation | null
  onRetryContinuation?: () => void
  continuationRefreshing?: boolean
}) {
  const answer = useAnswerHumanDecision()
  const [optionId, setOptionId] = useState(decision.recommended_option_id ?? '')
  const [note, setNote] = useState('')
  const [message, setMessage] = useState<string | null>(null)
  const open = isDecisionOpen(decision)
  const selected = decision.options.find((option) => option.id === optionId)
  const chosen = decision.options.find((option) => option.id === decision.answered_option_id)
  const canSubmit =
    open && Boolean(selected) && canAnswerDecisionOption(selected!.authority_effect, canAuthority)

  async function submit() {
    if (!selected || !canSubmit) return
    setMessage(null)
    try {
      await answer.mutateAsync({
        taskId: task.id,
        decisionId: decision.id,
        body: {
          expected_version: decision.version,
          option_id: selected.id,
          note: note.trim() || null,
          idempotency_key: crypto.randomUUID(),
        },
      })
      toast.success('Decision recorded')
      setNote('')
    } catch (error) {
      if (isApiStatus(error, 409)) {
        // The mutation's onSettled refetches the list; tell the person what happened.
        const code = getApiErrorCode(error)
        setMessage(
          code === 'human_decision.not_open'
            ? 'This decision was already answered or closed. The latest state is shown.'
            : 'This decision changed while you were reading it. The latest version is shown; review it and answer again.',
        )
        return
      }
      const text = getApiErrorMessage(error, 'Decision could not be recorded')
      setMessage(text)
      toast.error(text)
    }
  }

  const optionsList = (
    <ul className="space-y-2" aria-label="Options">
      {decision.options.map((option) => {
        const recommended = option.id === decision.recommended_option_id
        const isChosen = decision.answered_option_id === option.id
        const blocked = !canAnswerDecisionOption(option.authority_effect, canAuthority)
        return (
          <li
            key={option.id}
            className={`rounded-md border p-2 text-sm ${
              recommended ? 'border-primary/50 bg-primary/5' : ''
            }`}
          >
            <label className="flex min-w-0 items-start gap-2">
              {open ? (
                <input
                  type="radio"
                  name={`decision-${decision.id}`}
                  value={option.id}
                  checked={optionId === option.id}
                  disabled={blocked}
                  onChange={() => setOptionId(option.id)}
                  className="mt-1"
                />
              ) : null}
              <span className="min-w-0 space-y-1">
                <span className="flex flex-wrap items-center gap-2">
                  <span className="font-medium">{option.label}</span>
                  {recommended ? <Badge variant="default">Recommended</Badge> : null}
                  {isChosen && open ? <Badge variant="outline">Chosen</Badge> : null}
                  <Badge variant={authorityEffectVariant(option.authority_effect)}>
                    {authorityEffectLabels[option.authority_effect]}
                  </Badge>
                </span>
                <span className="block break-words text-muted-foreground">
                  {option.description}
                </span>
                <span className="block break-words text-xs text-muted-foreground">
                  Consequence: {option.consequence}
                </span>
                {blocked && open ? (
                  <span className="block text-xs text-destructive">
                    Only a Project owner or admin can choose this option.
                  </span>
                ) : null}
              </span>
            </label>
          </li>
        )
      })}
    </ul>
  )

  return (
    <article
      id={`human-decision-${decision.id}`}
      className="min-w-0 space-y-3 rounded-md border p-3"
      data-testid="human-decision-card"
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <p className="min-w-0 break-words text-sm font-medium">{decision.question}</p>
        <Badge variant={open ? 'secondary' : 'outline'}>
          {decisionStateLabels[decision.state]}
        </Badge>
      </div>

      {open ? (
        <>
          {optionsList}

          {decision.recommendation_rationale ? (
            <p className="break-words text-sm text-muted-foreground">
              <span className="font-medium text-foreground">Why this is recommended:</span>{' '}
              {decision.recommendation_rationale}
            </p>
          ) : null}

          <DecisionEvidence decision={decision} />

          {message ? (
            <div
              role="alert"
              className="rounded-md border border-amber-400/60 bg-amber-50 p-2 text-sm text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
            >
              {message}
            </div>
          ) : null}

          <div className="space-y-2">
            <Textarea
              aria-label="Note (optional)"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              placeholder="Optional note recorded with your answer"
            />
            <Button
              size="sm"
              disabled={!canSubmit || answer.isPending}
              onClick={() => void submit()}
            >
              {answer.isPending ? 'Recording…' : 'Record answer'}
            </Button>
          </div>
        </>
      ) : (
        <div className="space-y-3">
          <div className="rounded-md border bg-muted/20 p-3 text-sm">
            <p className="flex flex-wrap items-center gap-2">
              <Badge variant="outline">Chosen</Badge>
              <span className="font-medium">
                {chosen?.label ?? decision.answered_option_id ?? 'Chosen option is unavailable'}
              </span>
            </p>
            {chosen ? (
              <p className="mt-1 break-words text-xs text-muted-foreground">{chosen.consequence}</p>
            ) : null}
            <p className="mt-1 text-xs text-muted-foreground">
              {decision.state === 'answered'
                ? `Answered${decision.answered_at ? ` at ${decision.answered_at}` : ''}${
                    decision.answer_note ? `: ${decision.answer_note}` : ''
                  }`
                : 'This decision is closed and can no longer be answered.'}
            </p>
          </div>

          {continuation ? (
            <div
              role="status"
              className={`space-y-1 rounded-md border p-3 text-sm ${continuationToneClass[continuation.tone]}`}
            >
              <p className="text-xs font-medium uppercase tracking-wide opacity-80">
                {continuation.stateLabel}
              </p>
              <p className="font-medium">{continuation.summary}</p>
              <p className="text-sm opacity-90">{continuation.detail}</p>
              {continuation.technicalDetail ? (
                <details className="text-xs">
                  <summary className="w-fit cursor-pointer">Technical continuation details</summary>
                  <p className="mt-1 break-all">{continuation.technicalDetail}</p>
                </details>
              ) : null}
              {onRetryContinuation ? (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={continuationRefreshing}
                  onClick={onRetryContinuation}
                >
                  {continuationRefreshing ? 'Refreshing…' : 'Refresh continuation state'}
                </Button>
              ) : null}
            </div>
          ) : null}

          <details className="text-xs text-muted-foreground">
            <summary className="w-fit cursor-pointer">Recorded options and evidence</summary>
            <div className="mt-2 space-y-3">
              {optionsList}
              {decision.recommendation_rationale ? (
                <p className="break-words">
                  <span className="font-medium">Recommendation rationale:</span>{' '}
                  {decision.recommendation_rationale}
                </p>
              ) : null}
              <DecisionEvidence decision={decision} />
            </div>
          </details>
        </div>
      )}
    </article>
  )
}

function TaskHumanDecisionEntry({
  task,
  decision,
  canAuthority,
}: {
  task: Task
  decision: HumanDecisionResponse
  canAuthority: boolean
}) {
  const continuationQuery = useTaskCoordinationRequestQuery(
    task.id,
    decision.state === 'answered' ? decision.resume_request_id : null,
  )
  const continuation =
    decision.state === 'answered'
      ? describeDecisionContinuation(
          decision,
          continuationQuery.data ?? null,
          continuationQuery.isLoading,
          continuationQuery.isError,
        )
      : null
  return (
    <TaskHumanDecisionCard
      task={task}
      decision={decision}
      canAuthority={canAuthority}
      continuation={continuation}
      onRetryContinuation={
        decision.state === 'answered' && continuationQuery.isError
          ? () => void continuationQuery.refetch()
          : undefined
      }
      continuationRefreshing={continuationQuery.isFetching}
    />
  )
}

export function TaskHumanDecisionsPanel({
  task,
  members,
}: {
  task: Task
  members: ProjectMemberResponse[]
}) {
  const user = useAuthStore((state) => state.user)
  const query = useTaskHumanDecisionsQuery(task.id)
  const canAuthority = members.some(
    (member) => member.user_id === user?.id && ['owner', 'admin'].includes(member.role),
  )
  const items = [...(query.data?.items ?? [])].sort(
    (left, right) => Number(right.state === 'open') - Number(left.state === 'open'),
  )
  const openItems = items.filter((decision) => decision.state === 'open')
  const closedItems = items.filter((decision) => decision.state !== 'open')
  const latestClosed = closedItems[0]
  const chosenLabel = latestClosed?.options.find(
    (option) => option.id === latestClosed.answered_option_id,
  )?.label
  const showHeading = openItems.length > 0 || query.isLoading || query.isError
  if (!query.isLoading && !query.isError && items.length === 0) return null
  return (
    <section
      className="min-w-0 space-y-3 rounded-lg border p-4"
      aria-labelledby="human-decisions-title"
    >
      {showHeading ? (
        <h3 id="human-decisions-title" className="font-semibold">
          Decisions for a person
        </h3>
      ) : null}
      {query.isLoading ? <p className="text-sm text-muted-foreground">Loading decisions…</p> : null}
      {query.isError ? (
        <div
          role="alert"
          className="rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          Decisions could not be loaded.{' '}
          <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
            Retry
          </Button>
        </div>
      ) : null}
      {openItems.map((decision) => (
        <TaskHumanDecisionEntry
          key={`${decision.id}:${decision.version}`}
          task={task}
          decision={decision}
          canAuthority={canAuthority}
        />
      ))}
      {closedItems.length ? (
        <details>
          <summary
            id={showHeading ? undefined : 'human-decisions-title'}
            className="cursor-pointer text-sm font-medium"
          >
            {closedItems.length === 1
              ? `Decision recorded${chosenLabel ? ` · ${chosenLabel}` : ''}`
              : `Recorded decisions (${closedItems.length})`}
          </summary>
          <div className="mt-3 space-y-3">
            {closedItems.map((decision) => (
              <TaskHumanDecisionEntry
                key={`${decision.id}:${decision.version}`}
                task={task}
                decision={decision}
                canAuthority={canAuthority}
              />
            ))}
          </div>
        </details>
      ) : null}
    </section>
  )
}
