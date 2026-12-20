import { useState } from 'react'
import { DecisionAttention } from './decision-attention'
import { captureLabel, checkCaptureReadiness } from './capture-readiness'
import { useProgressText } from '@/components/work-progress'
import { toast } from 'sonner'
import {
  useAnswerHumanDecision,
  useTaskCoordinationQuery,
  useTaskCoordinationRequestQuery,
  useTaskHumanDecisionsQuery,
  useTaskReviewFindingsQuery,
} from '@/api/hooks'
import { useAuthStore } from '@/stores/auth'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CopyReferenceButton } from '@/components/ui/copy-reference-button'
import { Textarea } from '@/components/ui/textarea'
import { getApiErrorCode, getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import type {
  CapturePreflightResponse,
  HumanDecisionResponse,
  ProjectMemberResponse,
  Task,
  TaskCoordinationRequestResponse,
  TaskReviewTriageResponse,
} from '@/types/generated'
import {
  authorityEffectLabels,
  authorityEffectVariant,
  canAnswerDecisionOption,
  decisionStateLabels,
  isDecisionOpen,
} from './task-verification'
import { conciseBlockerText } from './task-coordination-status'
import {
  exactReviewTriage,
  ReviewFindingDetails,
  ReviewTriageDetails,
} from './review-finding-details'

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

export { parseReviewFindingQuestion } from './human-decision-summary'
import {
  parseReviewFindingQuestion,
  groupHumanDecisionRequests,
  previousReviewAnswers,
  isPriorRangeQuestion,
  pendingRangeAuthorization,
  humanDecisionSummary,
  type ReviewFindingQuestion,
} from './human-decision-summary'
import { isCorrectionOwnerFailure, SavedTriageRecoveryPanel } from './saved-triage-recovery-panel'

function AnsweredDecisionRecovery({
  taskId,
  decision,
  canManage,
}: {
  taskId: string
  decision: HumanDecisionResponse
  canManage: boolean
}) {
  const continuation = useTaskCoordinationRequestQuery(taskId, decision.resume_request_id)
  if (!isCorrectionOwnerFailure(continuation.data)) return null
  return (
    <SavedTriageRecoveryPanel taskId={taskId} request={continuation.data} canManage={canManage} />
  )
}

function DecisionEvidenceList({ decision }: { decision: HumanDecisionResponse }) {
  if (!decision.evidence_links.length) return null
  return (
    <ul className="min-w-0 space-y-1" aria-label="Evidence links">
      {decision.evidence_links.map((link) => (
        <li key={`${link.kind}:${link.id}`} className="flex min-w-0 flex-wrap items-center gap-1">
          <Badge variant="outline">{link.kind.replaceAll('_', ' ')}</Badge>
          <code className="break-all">{link.id}</code>
          <CopyReferenceButton value={link.id} label={`${link.kind} ID`} />
          {link.digest ? <span className="break-all">sha256 {link.digest}</span> : null}
        </li>
      ))}
    </ul>
  )
}

function DecisionEvidence({ decision }: { decision: HumanDecisionResponse }) {
  if (!decision.evidence_links.length) return null
  return (
    <details className="min-w-0 text-xs text-muted-foreground">
      <summary className="w-fit cursor-pointer">Evidence and technical references</summary>
      <div className="mt-2">
        <DecisionEvidenceList decision={decision} />
      </div>
    </details>
  )
}

function ReviewFindingSummary({
  taskId,
  question,
  triage,
}: {
  taskId: string
  question: ReviewFindingQuestion
  triage: TaskReviewTriageResponse | null
}) {
  const findingQuery = useTaskReviewFindingsQuery(taskId)
  const matched = (findingQuery.data?.items ?? []).filter(
    (finding) => finding.task_id === taskId && question.findingIds.includes(finding.id),
  )
  const missingCount = question.findingIds.length - matched.length

  if (findingQuery.isLoading) {
    return (
      <div className="min-w-0 space-y-2">
        {triage ? (
          <ReviewTriageDetails triage={triage} decisionReportId={question.reportId} />
        ) : null}
        <p role="status" className="text-sm text-muted-foreground">
          Loading finding details…
        </p>
      </div>
    )
  }

  return (
    <div className="min-w-0 space-y-2">
      {triage ? <ReviewTriageDetails triage={triage} decisionReportId={question.reportId} /> : null}
      {matched.length ? (
        <ul className="space-y-2" aria-label="Review findings">
          {matched.map((finding) => (
            <li key={finding.id} className="min-w-0">
              <ReviewFindingDetails finding={finding} decisionReportId={question.reportId} />
            </li>
          ))}
        </ul>
      ) : null}
      {findingQuery.isError ? (
        <p className="text-sm text-muted-foreground">
          Finding details could not be loaded. Exact references remain in technical details.
        </p>
      ) : null}
      {!findingQuery.isError && !matched.length ? (
        <p className="text-sm text-muted-foreground">
          Finding details are not available. Exact references remain in technical details.
        </p>
      ) : null}
      {!findingQuery.isError && missingCount > 0 ? (
        <p className="text-xs text-muted-foreground">
          {missingCount} more finding reference{missingCount === 1 ? '' : 's'} in technical details.
        </p>
      ) : null}
    </div>
  )
}

function DecisionTechnicalDetails({
  decision,
  reviewFindingQuestion,
}: {
  decision: HumanDecisionResponse
  reviewFindingQuestion: ReviewFindingQuestion | null
}) {
  const chosenMissingFromHistory =
    decision.answered_option_id !== null &&
    !decision.options.some((option) => option.id === decision.answered_option_id)

  return (
    <details className="min-w-0 text-xs text-muted-foreground">
      <summary className="w-fit cursor-pointer">Technical details</summary>
      <div className="mt-2 min-w-0 space-y-2">
        <div className="min-w-0">
          <p className="font-medium">Original question</p>
          <p className="break-words">{decision.question}</p>
        </div>
        {reviewFindingQuestion ? (
          <div className="min-w-0 space-y-1">
            <p className="flex min-w-0 flex-wrap items-center gap-1">
              <span className="font-medium">ReviewReport</span>
              <code className="break-all">{reviewFindingQuestion.reportId}</code>
              <CopyReferenceButton value={reviewFindingQuestion.reportId} label="ReviewReport ID" />
            </p>
            <p className="break-words">
              <span className="font-medium">Finding references</span>{' '}
              <code className="break-all">{reviewFindingQuestion.findingIds.join(' ')}</code>
            </p>
          </div>
        ) : null}
        {chosenMissingFromHistory && decision.answered_option_id ? (
          <p className="break-all">
            <span className="font-medium">Recorded answer reference</span>{' '}
            <code>{decision.answered_option_id}</code>
          </p>
        ) : null}
        <DecisionEvidenceList decision={decision} />
      </div>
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
  const progress = useProgressText()
  const answer = useAnswerHumanDecision()
  const [optionId, setOptionId] = useState(decision.recommended_option_id ?? '')
  const [note, setNote] = useState('')
  const [authorizeCapture, setAuthorizeCapture] = useState(false)
  const [preflight, setPreflight] = useState<CapturePreflightResponse>()
  const [checkingCapture, setCheckingCapture] = useState(false)
  const [message, setMessage] = useState<string | null>(null)
  const coordinationQuery = useTaskCoordinationQuery(task.id)
  const prior = isPriorRangeQuestion(decision, coordinationQuery.data?.authorization_version)
  const open =
    isDecisionOpen(decision) &&
    !prior &&
    !pendingRangeAuthorization(decision, coordinationQuery.data?.authorization_version)
  const selected = decision.options.find((option) => option.id === optionId)
  const chosen = decision.options.find((option) => option.id === decision.answered_option_id)
  const reviewFindingQuestion = parseReviewFindingQuestion(decision)
  const reviewSource =
    reviewFindingQuestion &&
    !decision.capture_finding_id &&
    decision.source_kind === 'coordination_request'
      ? reviewFindingQuestion
      : null
  const recordedTriage = exactReviewTriage(
    coordinationQuery.data?.review_triage,
    reviewSource?.reportId,
    decision.raised_by_execution_id,
  )
  // Older decisions may need their source to resolve the coordinator execution.
  const reviewSourceRequest = useTaskCoordinationRequestQuery(
    task.id,
    reviewSource && !recordedTriage ? decision.source_id : null,
  )
  const reviewFindingTriage =
    recordedTriage ??
    (reviewSource &&
    reviewSourceRequest.data?.kind === 'review_findings' &&
    reviewSourceRequest.data.review_report_artifact_id === reviewSource.reportId &&
    reviewSourceRequest.data.id === decision.source_id &&
    (!decision.raised_by_execution_id ||
      decision.raised_by_execution_id === reviewSourceRequest.data.execution_id)
      ? exactReviewTriage(
          coordinationQuery.data?.review_triage,
          reviewSource.reportId,
          reviewSourceRequest.data.execution_id,
        )
      : null)
  const captureAvailable = Boolean(
    open &&
    decision.capture_finding_id &&
    decision.options.some(
      (option) => option.id === 'correct' && option.authority_effect === 'scope',
    ),
  )
  const ready =
    captureAvailable &&
    canAuthority &&
    preflight?.status === 'ready' &&
    Boolean(preflight.scope?.trim()) &&
    Boolean(preflight.preparation_digest?.match(/^[0-9a-f]{64}$/))
  async function checkCapture() {
    if (!canAuthority || !captureAvailable || checkingCapture || answer.isPending) return
    setAuthorizeCapture(false)
    setOptionId('')
    setMessage(null)
    setCheckingCapture(true)
    setPreflight(undefined)
    try {
      const result = await checkCaptureReadiness(task.id, decision.id)
      setPreflight(result)
    } catch {
      setPreflight({ status: 'unavailable', scope: null, preparation_digest: null })
    } finally {
      setCheckingCapture(false)
    }
  }
  const canSubmit =
    open &&
    selected &&
    canAnswerDecisionOption(selected.authority_effect, canAuthority) &&
    !checkingCapture &&
    (!authorizeCapture || (ready && selected.id === 'correct'))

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
          ...(authorizeCapture
            ? {
                capture_finding_id: decision.capture_finding_id,
                development_capture_scope: preflight?.scope ?? undefined,
                capture_preparation_digest: preflight?.preparation_digest ?? undefined,
              }
            : {}),
          note: note.trim() || null,
          idempotency_key: crypto.randomUUID(),
        },
      })
      toast.success('Decision recorded')
      setNote('')
    } catch (error) {
      if (authorizeCapture) {
        setAuthorizeCapture(false)
        setOptionId('')
        setPreflight(undefined)
      }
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
      {ready && preflight ? (
        <li className="space-y-2 rounded-md border p-3 text-sm">
          <div className="space-y-1">
            <p className="font-medium">{progress('captureScope')}</p>
            <p className="whitespace-pre-wrap break-words">{preflight.scope}</p>
          </div>
          <label className="flex items-start gap-2">
            <input
              type="radio"
              name={`decision-${decision.id}`}
              checked={authorizeCapture}
              disabled={!canAuthority}
              className="mt-1"
              onChange={() => {
                setOptionId('correct')
                setAuthorizeCapture(true)
              }}
            />
            <span className="space-y-1">
              <span className="block font-medium">{progress('captureOption')}</span>
              <span className="block text-muted-foreground">{progress('captureGuard')}</span>
            </span>
          </label>
        </li>
      ) : null}
      {decision.options.map((option) => {
        const scopeOption =
          open &&
          reviewFindingQuestion &&
          option.authority_effect === 'scope' &&
          (option.id === 'correct' || option.id === 'keep_open')
            ? option.id
            : null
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
                  checked={!authorizeCapture && optionId === option.id}
                  disabled={blocked}
                  onChange={() => {
                    setAuthorizeCapture(false)
                    setOptionId(option.id)
                  }}
                  className="mt-1"
                />
              ) : null}
              <span className="min-w-0 space-y-1">
                <span className="flex flex-wrap items-center gap-2">
                  <span className="font-medium">
                    {scopeOption && captureAvailable
                      ? progress(scopeOption === 'correct' ? 'captureOrdinary' : 'captureHold')
                      : scopeOption
                        ? progress(scopeOption)
                        : option.label}
                  </span>
                  {recommended ? <Badge variant="default">Recommended</Badge> : null}
                  {isChosen && open ? <Badge variant="outline">Chosen</Badge> : null}
                  <Badge variant={authorityEffectVariant(option.authority_effect)}>
                    {authorityEffectLabels[option.authority_effect]}
                  </Badge>
                </span>
                <span className="block break-words text-muted-foreground">
                  {scopeOption
                    ? progress(scopeOption === 'correct' ? 'scopeCorrect' : 'scopeKeep')
                    : option.description}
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
      data-answerable={
        open &&
        decision.options.some((option) =>
          canAnswerDecisionOption(option.authority_effect, canAuthority),
        )
          ? 'true'
          : undefined
      }
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <p className="break-words text-sm font-medium">
            {captureAvailable
              ? progress('captureQuestion')
              : reviewFindingQuestion
                ? open
                  ? progress('reviewDecision')
                  : 'Review findings'
                : decision.question}
          </p>
          {reviewFindingQuestion ? (
            <>
              <p className="break-words text-sm text-muted-foreground">
                {captureAvailable
                  ? progress('captureExplain')
                  : open
                    ? progress('scopeOnly')
                    : 'The findings referenced by this earlier request.'}
                {open &&
                reviewFindingQuestion.findingIds.length > 1 &&
                decision.options.every(
                  (option) =>
                    option.authority_effect === 'scope' &&
                    ['correct', 'keep_open'].includes(option.id),
                )
                  ? ' ' + progress('sharedScope')
                  : null}
              </p>
              <ReviewFindingSummary
                taskId={task.id}
                question={reviewFindingQuestion}
                triage={decision.capture_finding_id ? null : reviewFindingTriage}
              />
            </>
          ) : null}
        </div>
        <Badge variant={open ? 'secondary' : 'outline'}>
          {prior ? 'Previous authorization' : decisionStateLabels[decision.state]}
        </Badge>
      </div>

      {open ? (
        <>
          {captureAvailable ? (
            <div className="space-y-2 rounded-md bg-muted/40 p-3 text-sm">
              {decision.capture_instructions ? (
                <details>
                  <summary className="cursor-pointer font-medium">
                    {progress('captureProposal')}
                  </summary>
                  <p className="whitespace-pre-wrap break-words">{decision.capture_instructions}</p>
                </details>
              ) : null}
              {canAuthority ? (
                <>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={checkingCapture || answer.isPending}
                    onClick={() => void checkCapture()}
                  >
                    {progress(
                      checkingCapture
                        ? 'captureChecking'
                        : preflight
                          ? 'captureRecheck'
                          : 'captureCheck',
                    )}
                  </Button>
                  {preflight ? (
                    <p role="status" className="break-words font-medium">
                      {progress(
                        captureLabel(
                          !ready && preflight.status === 'ready' ? 'unavailable' : preflight.status,
                        ),
                      )}
                    </p>
                  ) : null}
                  {!ready && preflight ? (
                    <details>
                      <summary className="cursor-pointer underline">
                        {progress('captureSetup')}
                      </summary>
                      <p className="mt-1 break-words">{progress('captureSetupHelp')}</p>
                    </details>
                  ) : null}
                </>
              ) : (
                <p>{progress('captureAdmin')}</p>
              )}
              <p className="text-xs text-muted-foreground">{progress('captureNoSecrets')}</p>
            </div>
          ) : null}
          {decision.recommendation_rationale ? (
            <p className="break-words text-sm text-muted-foreground">
              <span className="font-medium text-foreground">{progress('decisionReason')}</span>{' '}
              {decision.recommendation_rationale}
            </p>
          ) : null}

          {optionsList}

          {reviewFindingQuestion ? (
            <DecisionTechnicalDetails
              decision={decision}
              reviewFindingQuestion={reviewFindingQuestion}
            />
          ) : (
            <DecisionEvidence decision={decision} />
          )}

          {message ? (
            <div
              role="alert"
              className="rounded-md border border-amber-400/60 bg-amber-50 p-2 text-sm text-amber-950 dark:border-amber-800 dark:bg-amber-950/30 dark:text-amber-100"
            >
              {message}
            </div>
          ) : null}

          <div className="space-y-2">
            <details>
              <summary className="w-fit cursor-pointer text-sm text-muted-foreground">
                {progress(note.trim() ? 'noteIncluded' : 'addDecisionNote')}
              </summary>
              <Textarea
                className="mt-2"
                aria-label={progress('addDecisionNote')}
                value={note}
                onChange={(event) => setNote(event.target.value)}
              />
            </details>
            <Button
              size="sm"
              disabled={!canSubmit || answer.isPending}
              onClick={() => void submit()}
            >
              {answer.isPending
                ? progress('recordingDecision')
                : authorizeCapture
                  ? progress('captureSubmit')
                  : progress('recordDecision')}
            </Button>
          </div>
        </>
      ) : (
        <div className="space-y-3">
          <div className="rounded-md border bg-muted/20 p-3 text-sm">
            {chosen ? (
              <>
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant="outline">Chosen</Badge>
                  <span className="min-w-0 break-words font-medium">{chosen.label}</span>
                </div>
                <p className="mt-1 break-words text-xs text-muted-foreground">
                  {chosen.consequence}
                </p>
              </>
            ) : decision.answered_option_id ? (
              <p className="font-medium">A recorded answer exists for this decision.</p>
            ) : (
              <>
                <p className="font-medium">No answer was recorded.</p>
                <p className="mt-1 text-xs text-muted-foreground">
                  {prior
                    ? 'This question belongs to an earlier team authorization. It cannot be applied now. The finding keeps its independent review status.'
                    : decision.state === 'superseded'
                      ? 'A newer request replaced this one.'
                      : 'This request was cancelled.'}
                </p>
              </>
            )}
            {decision.development_capture_scope ? (
              <div className="mt-3 space-y-1 border-t pt-2">
                <p className="font-medium">{progress('captureSaved')}</p>
                <p className="whitespace-pre-wrap break-words">
                  {decision.development_capture_scope}
                </p>
                <p className="text-muted-foreground">
                  {progress(captureLabel(decision.capture_status))}
                </p>
                {decision.capture_execution_id ? (
                  <code className="break-all text-xs">{decision.capture_execution_id}</code>
                ) : null}
              </div>
            ) : null}
            {decision.answered_option_id ? (
              <p className="mt-1 break-words text-xs text-muted-foreground">
                Answered{decision.answered_at ? ` ${decision.answered_at}` : ''}
                {decision.answer_note ? ` · ${decision.answer_note}` : ''}
              </p>
            ) : null}
          </div>

          {continuation ? (
            <details className="min-w-0 rounded-md border text-sm">
              <summary className="cursor-pointer break-words p-3 text-xs font-medium uppercase tracking-wide">
                Continuation after this answer · <span>{continuation.stateLabel}</span>
              </summary>
              <div className={`space-y-1 border-t p-3 ${continuationToneClass[continuation.tone]}`}>
                <p className="text-xs text-muted-foreground">
                  Continuation recorded for this answer. Consult the current task state for what
                  happens next.
                </p>
                <p className="break-words font-medium">{continuation.summary}</p>
                <p className="break-words text-sm opacity-90">{continuation.detail}</p>
                {continuation.technicalDetail ? (
                  <p className="break-all text-xs">
                    Technical reference: {continuation.technicalDetail}
                  </p>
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
            </details>
          ) : null}

          <details className="min-w-0 text-xs text-muted-foreground">
            <summary className="w-fit cursor-pointer">Recorded options</summary>
            <div className="mt-2 space-y-3">
              {optionsList}
              {decision.recommendation_rationale ? (
                <p className="break-words">
                  <span className="font-medium">Recommendation rationale:</span>{' '}
                  {decision.recommendation_rationale}
                </p>
              ) : null}
            </div>
          </details>

          <DecisionTechnicalDetails
            decision={decision}
            reviewFindingQuestion={reviewFindingQuestion}
          />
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

const historyLabels = {
  open: 'historyPrior',
  answered: 'historyAnswered',
  superseded: 'historySuperseded',
  cancelled: 'cancelled',
} as const

// Historical cards subscribe to their own continuation and evidence. Keep only
// the selected one mounted. Failed continuations remain actionable outside history.
function DecisionHistory({
  task,
  items,
  canAuthority,
}: {
  task: Task
  items: HumanDecisionResponse[]
  canAuthority: boolean
}) {
  const progress = useProgressText()
  const [selected, setSelected] = useState<string | null>(null)
  const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
  if (items.length === 1) {
    return (
      <TaskHumanDecisionEntry
        key={items[0].id}
        task={task}
        decision={items[0]}
        canAuthority={canAuthority}
      />
    )
  }
  return (
    <ul className="divide-y rounded-md border">
      {items.map((decision) => {
        const expanded = selected === decision.id
        const review = parseReviewFindingQuestion(decision)
        const title =
          decision.capture_title || (review ? progress('historyReview') : decision.question)
        const answer =
          decision.state === 'answered' &&
          decision.options.find((option) => option.id === decision.answered_option_id)?.label
        const when = decision.answered_at ?? decision.created_at
        const stamp = Date.parse(when)
        return (
          <li key={decision.id}>
            <button
              type="button"
              className="flex w-full flex-wrap items-baseline gap-x-3 gap-y-1 px-3 py-2 text-left text-sm hover:bg-muted/40"
              aria-label={[
                title,
                answer,
                progress(historyLabels[decision.state]),
                Number.isFinite(stamp) && date.format(stamp),
              ]
                .filter(Boolean)
                .join(' · ')}
              aria-expanded={expanded}
              onClick={() => setSelected(expanded ? null : decision.id)}
            >
              <span aria-hidden="true">{expanded ? '▾' : '▸'}</span>
              <span className="min-w-0 flex-1 basis-48 break-words">
                <span className="line-clamp-2">{title}</span>
                {answer && <span className="font-medium">{answer}</span>}
              </span>
              <span className="text-xs text-muted-foreground">
                {progress(historyLabels[decision.state])}
              </span>
              {Number.isFinite(stamp) && (
                <time className="text-xs text-muted-foreground" dateTime={when}>
                  {date.format(stamp)}
                </time>
              )}
            </button>
            {expanded && (
              <div className="p-2">
                <TaskHumanDecisionEntry
                  key={decision.version}
                  task={task}
                  decision={decision}
                  canAuthority={canAuthority}
                />
              </div>
            )}
          </li>
        )
      })}
    </ul>
  )
}

export function TaskHumanDecisionsPanel({
  task,
  members,
}: {
  task: Task
  members: ProjectMemberResponse[]
}) {
  const progress = useProgressText()
  const user = useAuthStore((state) => state.user)
  const query = useTaskHumanDecisionsQuery(task.id)
  const canAuthority = members.some(
    (member) => member.user_id === user?.id && ['owner', 'admin'].includes(member.role),
  )
  const items = [...(query.data?.items ?? [])].sort(
    (left, right) => Number(right.state === 'open') - Number(left.state === 'open'),
  )
  const coordination = useTaskCoordinationQuery(task.id)
  const version = coordination.data?.authorization_version
  const [historyVisible, setHistoryVisible] = useState(false)
  const checking = items.some((decision) => pendingRangeAuthorization(decision, version))
  const openItems = items.filter(
    (decision) =>
      decision.state === 'open' &&
      !pendingRangeAuthorization(decision, version) &&
      !isPriorRangeQuestion(decision, version),
  )
  const summary = humanDecisionSummary(openItems)
  const groups = groupHumanDecisionRequests(openItems)
  const previousAnswer = previousReviewAnswers(items)
  const closedItems = items.filter(
    (decision) => decision.state !== 'open' || isPriorRangeQuestion(decision, version),
  )
  const showHeading = checking || openItems.length > 0 || query.isLoading || query.isError
  if (!query.isLoading && !query.isError && items.length === 0) return null
  return (
    <section
      id="task-human-decisions"
      className="min-w-0 space-y-3 rounded-lg border p-4"
      aria-labelledby="human-decisions-title"
    >
      {showHeading ? (
        <h3 id="human-decisions-title" className="font-semibold">
          {progress('decisions')}
        </h3>
      ) : null}
      {checking &&
        (coordination.isError ? (
          <p role="alert">
            Could not verify the current team authorization.{' '}
            <Button variant="outline" size="sm" onClick={() => void coordination.refetch()}>
              Retry
            </Button>
          </p>
        ) : (
          <p role="status">Checking which review decisions still need your answer…</p>
        ))}
      {query.isLoading ? (
        <p role="status" className="text-sm text-muted-foreground">
          Loading decisions…
        </p>
      ) : null}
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
      {items.length > 0 && !query.isError && (
        <DecisionAttention
          key={JSON.stringify([task.id, user?.id])}
          taskId={task.id}
          userId={user?.id}
          answered={
            new Set(items.filter((item) => item.state === 'answered').map((item) => item.id)).size
          }
        />
      )}
      {closedItems
        .filter(
          (decision) =>
            decision.state === 'answered' &&
            decision.resume_request_id &&
            decision.continuation_failed !== false &&
            decision.resume_request_id !== coordination.data?.latest_request?.id,
        )
        .map((decision) => (
          <AnsweredDecisionRecovery
            key={decision.id}
            taskId={task.id}
            decision={decision}
            canManage={canAuthority}
          />
        ))}
      {openItems.length ? (
        <p className="text-sm text-muted-foreground">
          {progress(summary.requests === 1 ? 'oneDecision' : 'pendingDecisions', {
            total: summary.requests,
          })}
          {summary.findings > 0
            ? ' · ' +
              progress(summary.findings === 1 ? 'oneRelatedFinding' : 'relatedFindings', {
                total: summary.findings,
              })
            : null}
        </p>
      ) : null}
      {groups.map((group) => {
        const previous = previousAnswer(group[0])
        return (
          <div key={group[0].id} className="space-y-2">
            {previous && (
              <p className="break-words rounded-md bg-muted/40 p-2 text-sm">
                {progress('priorDecision', { answer: previous.answer })}
                {previous.authorizationChanged && ' ' + progress('teamChangedSinceAnswer')}
                {previous.reportChanged && ' ' + progress('reportChangedSinceAnswer')}
              </p>
            )}
            <TaskHumanDecisionEntry
              key={`${group[0].id}:${group[0].version}`}
              task={task}
              decision={group[0]}
              canAuthority={canAuthority}
            />
            {group.length > 1 ? (
              <details className="rounded border p-3 text-sm">
                <summary className="cursor-pointer">
                  {progress('relatedRequests', { total: group.length - 1 })}
                </summary>
                <p className="my-2 text-muted-foreground">{progress('separateRequests')}</p>
                {group.slice(1).map((decision) => (
                  <TaskHumanDecisionEntry
                    key={`${decision.id}:${decision.version}`}
                    task={task}
                    decision={decision}
                    canAuthority={canAuthority}
                  />
                ))}
              </details>
            ) : null}
          </div>
        )
      })}
      {closedItems.length ? (
        <details
          className="min-w-0"
          onToggle={(event) => setHistoryVisible(event.currentTarget.open)}
        >
          <summary
            onClick={() => setHistoryVisible(true)}
            id={showHeading ? undefined : 'human-decisions-title'}
            className="cursor-pointer text-sm font-medium"
          >
            {progress('decisionHistory', { total: closedItems.length })}
          </summary>
          <div className="mt-3 space-y-3">
            {historyVisible && (
              <DecisionHistory
                key={task.id}
                task={task}
                items={closedItems}
                canAuthority={canAuthority}
              />
            )}
          </div>
        </details>
      ) : null}
    </section>
  )
}
